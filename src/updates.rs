//! Newer versions of the program, from its releases on GitHub.
//!
//! The program is one file that needs nothing beside it, so an update is another copy of that file.
//! A release has one for each system, and `SHA256SUMS` with their checksums. The newest is looked
//! up, fetched beside everything else, checked and tried, and then it waits. It takes the place of
//! the program at the next start, or when somebody asks for that: a program that runs is never
//! ended for it.
//!
//! Nothing about the user is sent: only the question for the public list, and the download.

use std::cmp::Ordering;
use std::fmt::Write as _;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, bail, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::runtime;

const SUMS: &str = "SHA256SUMS";
/// How often a download tells how far it is.
const TELL: Duration = Duration::from_millis(250);
/// So long GitHub may say nothing.
const PATIENCE: Duration = Duration::from_secs(30);
/// So long the new program may take to say its version.
const TRIAL: Duration = Duration::from_secs(20);
/// A download that nothing was added to for so long has ended.
const LEFT: Duration = Duration::from_secs(3600);

/// Which program, and where its releases are.
#[derive(Clone, Debug)]
pub struct Program {
    /// The address of their list, see [`on_github`].
    pub releases: String,
    pub name: String,
    pub version: String,
    /// What the program is called in a release for this system. None: there is none for it.
    pub file: Option<&'static str>,
    /// Where a fetched one waits. Nothing else is in there.
    pub folder: PathBuf,
}

/// The list of the releases of `owner/name`.
pub fn on_github(repository: &str) -> String {
    format!("https://api.github.com/repos/{repository}/releases?per_page=20")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Nobody has looked yet.
    Unknown,
    Looking,
    Newest,
    /// So many bytes of it are here. `size` 0: nobody said how large it is.
    Fetching { version: String, got: u64, size: u64 },
    /// It goes in at the next start, or when somebody asks for that.
    Ready(String),
    /// There is a newer one, but this copy cannot be replaced from here.
    Elsewhere(String),
    /// And why.
    Failed(String),
}

impl State {
    /// How much of a download is here.
    pub fn percent(&self) -> Option<u8> {
        match self {
            State::Fetching { got, size, .. } => Some((got * 100 / (*size).max(1)).min(100) as u8),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct Updates(Arc<Inner>);

struct Inner {
    program: Program,
    /// The file of this copy, if it may be replaced.
    exe: Option<PathBuf>,
    state: watch::Sender<State>,
}

impl Updates {
    pub fn new(program: Program, exe: Option<PathBuf>) -> Self {
        Self(Arc::new(Inner { program, exe, state: watch::Sender::new(State::Unknown) }))
    }

    pub fn program(&self) -> &Program {
        &self.0.program
    }

    pub fn watch(&self) -> watch::Receiver<State> {
        self.0.state.subscribe()
    }

    pub fn state(&self) -> State {
        self.0.state.borrow().clone()
    }

    /// Looks for a newer version, and fetches it when it can go in. Not twice at a time.
    pub fn look(&self) {
        let begins = self.0.state.send_if_modified(|state| {
            let idle = !matches!(state, State::Looking | State::Fetching { .. });
            if idle {
                *state = State::Looking;
            }
            idle
        });
        if !begins {
            return;
        }
        let me = self.clone();
        runtime::handle().spawn(async move {
            let state = me.find().await.unwrap_or_else(|e| {
                log::warn!("update: {e:#}");
                State::Failed(format!("{e:#}"))
            });
            me.0.state.send_replace(state);
        });
    }

    async fn find(&self) -> anyhow::Result<State> {
        let program = &self.0.program;
        let http = client(program)?;
        let list = text(&http, &program.releases).await.context("asking GitHub for releases")?;
        let Some(offer) = newest(&list, &program.version, program.file)? else { return Ok(State::Newest) };
        let version = offer.version;
        let (Some(file), Some(_)) = (offer.file, &self.0.exe) else { return Ok(State::Elsewhere(version)) };
        if self.waiting().is_some_and(|w| w.version == version) {
            return Ok(State::Ready(version));
        }
        self.tidy();
        self.fetch(&http, &version, &file).await?;
        Ok(State::Ready(version))
    }

    async fn fetch(&self, http: &reqwest::Client, version: &str, file: &File) -> anyhow::Result<()> {
        let program = &self.0.program;
        let sums = text(http, &file.sums).await.context("reading the checksums")?;
        let sum = listed(&sums, &file.name).context("the list of checksums does not have this file")?;
        std::fs::create_dir_all(&program.folder).with_context(|| format!("creating {}", program.folder.display()))?;
        // (Of its own: this program may be open twice.)
        let part = Part(program.folder.join(format!("{}.part", uuid::Uuid::new_v4().simple())));
        let tell = |got: u64| {
            self.0.state.send_replace(State::Fetching { version: version.to_owned(), got, size: file.size });
        };
        tell(0);
        let what = "downloading the update";
        let mut answer = http.get(&file.address).send().await.and_then(reqwest::Response::error_for_status).context(what)?;
        let mut to = std::fs::File::create(&part.0).with_context(|| format!("creating {}", part.0.display()))?;
        let (mut hasher, mut got, mut told) = (Sha256::new(), 0, 0);
        let mut clock = tokio::time::interval(TELL);
        loop {
            tokio::select! {
                bytes = answer.chunk() => {
                    let Some(bytes) = bytes.context(what)? else { break };
                    hasher.update(&bytes);
                    to.write_all(&bytes).context(what)?;
                    got += bytes.len() as u64;
                }
                // (Also what came last before the connection hangs.)
                _ = clock.tick() => if told != got {
                    tell(got);
                    told = got;
                }
            }
        }
        ensure!(hex(hasher) == sum, "the download does not match its checksum, so it was thrown away");
        let (folder, version) = (program.folder.clone(), version.to_owned());
        tokio::task::spawn_blocking(move || {
            to.sync_all()?;
            drop(to);
            runs(&part.0).with_context(|| format!("version {version} does not run on this computer"))?;
            // (The note last: without it nothing waits.)
            std::fs::rename(&part.0, folder.join(PROGRAM))?;
            Ok(std::fs::write(folder.join(NOTE), format!("{version}\n{sum}\n"))?)
        })
        .await?
    }

    /// Removes what older versions and runs that were cut short have left. (Not what is new: the
    /// program may be open twice, and the other one fetches too.)
    fn tidy(&self) {
        for file in std::fs::read_dir(&self.0.program.folder).into_iter().flatten().flatten() {
            let age = file.metadata().and_then(|m| m.modified()).ok().and_then(|at| at.elapsed().ok());
            if age.is_some_and(|age| age > LEFT) {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }

    /// What was fetched and is newer than this copy.
    fn waiting(&self) -> Option<Waiting> {
        let folder = &self.0.program.folder;
        let note = std::fs::read_to_string(folder.join(NOTE)).ok()?;
        let (version, sum) = note.trim().split_once('\n')?;
        let file = folder.join(PROGRAM);
        let newer = Version::parse(version)? > Version::parse(&self.0.program.version)?;
        (newer && file.is_file()).then(|| Waiting { version: version.to_owned(), sum: sum.to_owned(), file })
    }

    /// Puts the version that waits in the place of the program. What runs goes on as it is; the next
    /// start is the new one. False: none waits.
    pub fn put_in(&self) -> anyhow::Result<bool> {
        let folder = &self.0.program.folder;
        let (Some(new), Some(exe)) = (self.waiting(), &self.0.exe) else { return Ok(false) };
        let whole = sum_of(&new.file).is_ok_and(|sum| sum == new.sum);
        let done = if whole { swap(exe, &new.file) } else { Err(anyhow::anyhow!("the downloaded update was changed, so it was thrown away")) };
        if done.is_ok() || !whole {
            // (It must not be put in again at every start.)
            std::fs::remove_dir_all(folder).with_context(|| format!("removing {}", folder.display()))?;
        }
        done.map(|()| true)
    }

    /// The file of this copy, for starting it again.
    pub fn exe(&self) -> Option<&Path> {
        self.0.exe.as_deref()
    }
}

/// The names in the folder: the program that waits, and its version and checksum.
const PROGRAM: &str = "program";
const NOTE: &str = "version";

struct Waiting {
    version: String,
    sum: String,
    file: PathBuf,
}

/// A download that is not whole goes away.
struct Part(PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// (Not the client for the user's own servers: that one may be told to take any certificate.)
fn client(program: &Program) -> anyhow::Result<reqwest::Client> {
    let name = format!("{}/{}", program.name, program.version);
    Ok(reqwest::Client::builder().user_agent(name).connect_timeout(PATIENCE).read_timeout(PATIENCE).build()?)
}

async fn text(http: &reqwest::Client, address: &str) -> reqwest::Result<String> {
    http.get(address).header("Accept", "application/vnd.github+json, */*;q=0.5").send().await?.error_for_status()?.text().await
}

fn hex(hasher: Sha256) -> String {
    hasher.finalize().iter().fold(String::new(), |mut all, byte| {
        let _ = write!(all, "{byte:02x}");
        all
    })
}

/// The checksum of these bytes, as `SHA256SUMS` has it.
pub fn sum(bytes: &[u8]) -> String {
    hex(Sha256::new_with_prefix(bytes))
}

fn sum_of(file: &Path) -> std::io::Result<String> {
    let (mut file, mut hasher, mut bytes) = (std::fs::File::open(file)?, Sha256::new(), vec![0; 1 << 16]);
    loop {
        match file.read(&mut bytes)? {
            0 => return Ok(hex(hasher)),
            n => hasher.update(&bytes[..n]),
        }
    }
}

/// The checksum that a `SHA256SUMS` has for a file.
fn listed(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (sum, file) = line.split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name && sum.len() == 64).then(|| sum.to_lowercase())
    })
}

/// Whether the system can start it: it is asked for its version.
fn runs(file: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    std::fs::set_permissions(file, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    let end = Instant::now() + TRIAL;
    let mut child = loop {
        match Command::new(file).arg("--version").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            Ok(child) => break child,
            // Another program was started while this file was written, and has it open still.
            Err(e) if e.kind() == ErrorKind::ExecutableFileBusy && Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            // Nothing may be started from this folder. That says nothing about the program.
            Err(e) if e.kind() == ErrorKind::PermissionDenied => return Ok(()),
            Err(e) => return Err(e.into()),
        }
    };
    loop {
        match child.try_wait()? {
            Some(ended) if ended.success() => return Ok(()),
            Some(ended) => bail!("{ended}"),
            None if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                bail!("it does not answer");
            }
        }
    }
}

/// The running program's file, if it may be replaced: it was not only just built, and the user can
/// write to its folder. What the packages of a system brought is left to those.
pub fn own_file() -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe().context("finding the running program")?;
    let exe = exe.canonicalize().unwrap_or(exe);
    replaceable(&exe)?;
    Ok(exe)
}

fn replaceable(exe: &Path) -> anyhow::Result<()> {
    let folder = exe.parent().context("the program has no folder")?;
    ensure!(![".cargo-lock", "deps"].iter().any(|built| folder.join(built).exists()), "it was built here");
    let probe = folder.join(format!(".essefin-{}", std::process::id()));
    std::fs::write(&probe, b"").with_context(|| format!("{} is not writable", folder.display()))?;
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

fn beside(exe: &Path, end: &str) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_owned();
    name.push(end);
    exe.with_file_name(name)
}

fn swap(exe: &Path, new: &Path) -> anyhow::Result<()> {
    let coming = Part(beside(exe, ".new"));
    // Beside the program first, so that the last step is only another name.
    std::fs::copy(new, &coming.0).with_context(|| format!("copying the update to {}", coming.0.display()))?;
    #[cfg(unix)]
    std::fs::set_permissions(&coming.0, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    std::fs::File::open(&coming.0).and_then(|file| file.sync_all()).ok();
    // Windows writes over no program that runs, but gives it another name.
    let old = beside(exe, ".old");
    if cfg!(windows) {
        let _ = std::fs::remove_file(&old);
        std::fs::rename(exe, &old).context("moving the program aside")?;
    }
    std::fs::rename(&coming.0, exe).context("putting the update in place").inspect_err(|_| {
        if cfg!(windows) {
            let _ = std::fs::rename(&old, exe);
        }
    })
}

/// After an update the program before it lies beside this one, until this has started once.
pub fn clean_up(exe: &Path) {
    if cfg!(windows) {
        let _ = std::fs::remove_file(beside(exe, ".old"));
    }
}

/// Starts the program anew, with what this one was started with. This one has to end by itself.
pub fn start(exe: &Path) -> std::io::Result<()> {
    Command::new(exe).args(std::env::args_os().skip(1)).spawn().map(drop)
}

// ------------------------------------------------------------------------------ the list of releases

/// `1.2.3` or `1.2.3-beta.2`. One with a hyphen comes before the one without.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Version {
    numbers: [u64; 3],
    pre: Option<String>,
}

impl Version {
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim().trim_start_matches('v');
        let (numbers, pre) = match text.split_once('-') {
            Some((_, "")) => return None,
            Some((numbers, pre)) => (numbers, Some(pre.to_owned())),
            None => (text, None),
        };
        let numbers: Vec<u64> = numbers.split('.').map(|n| n.parse().ok()).collect::<Option<_>>()?;
        Some(Self { numbers: numbers.try_into().ok()?, pre })
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.numbers.cmp(&other.numbers).then_with(|| match (&self.pre, &other.pre) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(a), Some(b)) => parts(a).cmp(parts(b)),
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// `beta.2` comes before `beta.10`; numbers come before words.
fn parts(pre: &str) -> impl Iterator<Item = (bool, u64, &str)> {
    pre.split('.').map(|part| match part.parse() {
        Ok(number) => (false, number, ""),
        Err(_) => (true, 0, part),
    })
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    #[serde(default)]
    size: u64,
    browser_download_url: String,
}

struct Offer {
    version: String,
    file: Option<File>,
}

#[derive(Debug, PartialEq)]
struct File {
    name: String,
    address: String,
    size: u64,
    /// The address of the checksums.
    sums: String,
}

/// The newest release after `version`. Those with a hyphen are only for who has one already.
///
/// One whose files are not there is none yet: they are built only after its tag, and the checksums
/// come last. Without a `file` (nothing is built for this system) it is told of all the same.
fn newest(list: &str, version: &str, file: Option<&str>) -> anyhow::Result<Option<Offer>> {
    let all: Vec<Release> = serde_json::from_str(list).context("reading the list of releases")?;
    let here = Version::parse(version).context("this copy has no readable version")?;
    let newer = all.into_iter().filter(|r| !r.draft).filter_map(|r| Some((Version::parse(&r.tag_name)?, r)));
    let newer = newer.filter(|(v, _)| *v > here && (here.pre.is_some() || v.pre.is_none()));
    let offers = newer.filter_map(|(v, release)| {
        let find = |name: &str| release.assets.iter().find(|a| a.name == name);
        let sums = find(SUMS)?;
        let file = match file {
            Some(name) => {
                let file = find(name)?;
                Some(File { name: name.to_owned(), address: file.browser_download_url.clone(), size: file.size, sums: sums.browser_download_url.clone() })
            }
            None => None,
        };
        Some((v, Offer { version: release.tag_name.trim_start_matches('v').to_owned(), file }))
    });
    Ok(offers.max_by(|a, b| a.0.cmp(&b.0)).map(|(_, offer)| offer))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_ordered_as_releases_are() {
        let v = |text: &str| Version::parse(text).unwrap();
        let ordered = ["0.0.1-beta", "0.0.1-beta.1", "0.0.1-beta.2", "0.0.1-beta.10", "0.0.1", "0.0.2-beta", "0.0.9", "0.1.0", "v1.0.0"];
        assert!(ordered.windows(2).all(|two| v(two[0]) < v(two[1])));
        assert_eq!(v("0.0.1-beta"), v("v0.0.1-beta"));
        for none in ["", "latest", "1.2", "1.2.3.4", "one.two.three", "1.2.3-"] {
            assert!(Version::parse(none).is_none(), "{none}");
        }
    }

    const LIST: &str = r#"[
        { "tag_name": "v0.0.3-beta", "prerelease": true, "assets": [
            { "name": "essefin-linux-x86_64", "size": 71, "browser_download_url": "https://example.test/beta" },
            { "name": "SHA256SUMS", "browser_download_url": "https://example.test/beta-sums" }
        ] },
        { "tag_name": "v0.0.2", "assets": [
            { "name": "essefin-linux-x86_64", "size": 70, "browser_download_url": "https://example.test/linux" },
            { "name": "SHA256SUMS", "browser_download_url": "https://example.test/sums" }
        ] },
        { "tag_name": "v9.9.9", "draft": true, "assets": [] },
        { "tag_name": "latest", "prerelease": true, "assets": [
            { "name": "essefin-linux-x86_64", "browser_download_url": "https://example.test/latest" },
            { "name": "SHA256SUMS", "browser_download_url": "https://example.test/latest-sums" }
        ] },
        { "tag_name": "v0.0.1", "assets": [] }
    ]"#;

    #[test]
    fn the_newest_that_fits_is_offered() {
        let linux = Some("essefin-linux-x86_64");
        let offer = newest(LIST, "0.0.1", linux).unwrap().unwrap();
        assert_eq!(offer.version, "0.0.2");
        let file = File { name: "essefin-linux-x86_64".into(), address: "https://example.test/linux".into(), size: 70, sums: "https://example.test/sums".into() };
        assert_eq!(offer.file, Some(file));
        // Who has a beta gets the next one too.
        assert_eq!(newest(LIST, "0.0.1-beta", linux).unwrap().unwrap().version, "0.0.3-beta");
        assert!(newest(LIST, "0.0.2", linux).unwrap().is_none());
        assert!(newest(LIST, "0.0.3-beta", linux).unwrap().is_none());
        // Nothing is ever built for this system: whoever built it is told of all the same.
        let offer = newest(LIST, "0.0.1", None).unwrap().unwrap();
        assert_eq!((offer.version.as_str(), offer.file), ("0.0.2", None));
        assert!(newest("no list", "0.0.1", None).is_err());
    }

    /// A release is there as soon as its tag is, and its files come a quarter of an hour later, the
    /// checksums last.
    #[test]
    fn a_release_that_is_still_being_built_is_not_there_yet() {
        let file = r#"{ "name": "essefin-linux-x86_64", "browser_download_url": "https://example.test/linux" }"#;
        let sums = r#"{ "name": "SHA256SUMS", "browser_download_url": "https://example.test/sums" }"#;
        let found = |assets: &[&str], name| {
            let old = format!(r#"{{ "tag_name": "v0.0.2-beta", "assets": [{file}, {sums}] }}"#);
            let list = format!(r#"[{{ "tag_name": "v0.0.3-beta", "assets": [{}] }}, {old}]"#, assets.join(","));
            newest(&list, "0.0.1-beta", name).unwrap().map(|o| (o.version, o.file.is_some()))
        };
        let linux = Some("essefin-linux-x86_64");
        let (new, old) = ("0.0.3-beta".to_owned(), "0.0.2-beta".to_owned());
        assert_eq!(found(&[], linux), Some((old.clone(), true)));
        assert_eq!(found(&[file], linux), Some((old.clone(), true)));
        assert_eq!(found(&[], None), Some((old, false)));
        assert_eq!(found(&[file, sums], linux), Some((new.clone(), true)));
        assert_eq!(found(&[file, sums], None), Some((new, false)));
        // It did not build for this system.
        assert_eq!(found(&[file, sums], Some("essefin-macos-arm64")), None);
    }

    #[test]
    fn a_checksum_is_found_in_the_list() {
        let sum = "a".repeat(64);
        let list = format!("{}  another\n{sum} *essefin\nshort  essefin-macos\n", "b".repeat(64));
        assert_eq!([listed(&list, "essefin"), listed(&list, "essefin-macos"), listed(&list, "none")], [Some(sum), None, None]);
    }

    /// Tests are started from such a folder themselves.
    #[test]
    fn what_was_just_built_is_not_replaced() {
        let folder = std::env::temp_dir().join(format!("essefin-built-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert!(replaceable(&folder.join("essefin")).is_ok());
        std::fs::write(folder.join(".cargo-lock"), "").unwrap();
        assert!(replaceable(&folder.join("essefin")).is_err());
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(replaceable(&folder.join("essefin")).is_err(), "there is no such folder");
    }
}
