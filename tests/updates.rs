//! Fetching a newer version of the program, from releases that are only pretended.
#![cfg(unix)]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use essefin_engine::runtime;
use essefin_engine::updates::{Program, State, Updates, sum};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, watch};

const FILE: &str = "essefin-test";
const OLD: &str = "#!/bin/sh\necho old\n";

fn run(test: impl Future<Output = ()>) {
    runtime::handle().block_on(test);
}

/// A program of 100 000 bytes that ends like this when it is started.
fn program(ends: &str) -> Vec<u8> {
    let mut text = format!("#!/bin/sh\n{ends}\n#").into_bytes();
    text.resize(100_000, b'.');
    text
}

/// The pretended GitHub. It sends the program in ten parts, each when it is let.
struct Releases {
    address: String,
    asked: Arc<Mutex<Vec<String>>>,
    parts: Arc<Semaphore>,
}

impl Releases {
    async fn with(tag: &str, file: Vec<u8>, sum: String) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let here = format!("http://{}", listener.local_addr().unwrap());
        let asset = |name: &str, size: usize| json!({ "name": name, "size": size, "browser_download_url": format!("{here}/{name}") });
        let list = json!([{ "tag_name": tag, "assets": [asset(FILE, file.len()), asset("SHA256SUMS", 0)] }]).to_string();
        let (asked, parts) = (Arc::<Mutex<Vec<String>>>::default(), Arc::new(Semaphore::new(0)));
        let (heard, let_go) = (asked.clone(), parts.clone());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(stream.read_u8().await.unwrap());
                }
                let path = String::from_utf8(head).unwrap().split(' ').nth(1).unwrap().trim_start_matches('/').to_owned();
                heard.lock().unwrap().push(path.clone());
                let body = match path.as_str() {
                    "list" => list.clone().into_bytes(),
                    "SHA256SUMS" => format!("{}  another\n{sum}  {FILE}\n", "0".repeat(64)).into_bytes(),
                    _ => file.clone(),
                };
                _ = stream.write_all(format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len()).as_bytes()).await;
                let step = if path == FILE { body.len() / 10 } else { body.len() };
                for part in body.chunks(step) {
                    if path == FILE {
                        let_go.acquire().await.unwrap().forget();
                    }
                    _ = stream.write_all(part).await;
                }
            }
        });
        Self { address: format!("{here}/list"), asked, parts }
    }
    async fn new(tag: &str, file: Vec<u8>) -> Self {
        let sums = sum(&file);
        let releases = Self::with(tag, file, sums).await;
        releases.parts.add_permits(1000);
        releases
    }
    fn asked(&self, what: &str) -> usize {
        self.asked.lock().unwrap().iter().filter(|a| *a == what).count()
    }
}

/// A computer with the program on it.
struct Computer(PathBuf);

impl Computer {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!("essefin-updates-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("essefin"), OLD).unwrap();
        Self(root)
    }
    fn exe(&self) -> PathBuf {
        self.0.join("essefin")
    }
    fn folder(&self) -> PathBuf {
        self.0.join("update")
    }
    /// The program is started, by somebody who may replace it or not.
    fn start(&self, releases: &Releases, version: &str, may: bool) -> Updates {
        let program = Program { releases: releases.address.clone(), name: "esseFiN".into(), version: version.into(), file: Some(FILE), folder: self.folder() };
        Updates::new(program, may.then(|| self.exe()))
    }
    fn waits(&self) -> bool {
        std::fs::read_dir(self.folder()).is_ok_and(|mut files| files.next().is_some())
    }
}

impl Drop for Computer {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn until(watch: &mut watch::Receiver<State>, what: &str, fits: impl Fn(&State) -> bool) -> State {
    match tokio::time::timeout(Duration::from_secs(5), watch.wait_for(|s| fits(s))).await {
        Ok(s) => s.unwrap().clone(),
        Err(_) => panic!("waited for {what}"),
    }
}

fn text(file: &Path) -> Vec<u8> {
    std::fs::read(file).unwrap()
}

#[test]
fn a_newer_version_is_fetched_and_waits() {
    run(async {
        let new = program("exit 0");
        let releases = Releases::with("v0.2.0", new.clone(), sum(&new)).await;
        let computer = Computer::new();
        let updates = computer.start(&releases, "0.1.0", true);
        let mut watch = updates.watch();
        assert_eq!(*watch.borrow(), State::Unknown);
        updates.look();
        updates.look();
        // It says how much is there.
        let shown = until(&mut watch, "the download", |s| matches!(s, State::Fetching { .. })).await;
        assert_eq!(shown, State::Fetching { version: "0.2.0".into(), got: 0, size: 100_000 });
        for part in [3, 4] {
            releases.parts.add_permits(part);
            let so_far = 100_000 / 10 * (10 - (if part == 3 { 7 } else { 3 }));
            let s = until(&mut watch, "a part", |s| matches!(s, State::Fetching { got, .. } if *got >= so_far)).await;
            assert_eq!(s.percent(), Some((so_far / 1000) as u8));
        }
        releases.parts.add_permits(3);
        assert_eq!(until(&mut watch, "the end", |s| s.percent().is_none()).await, State::Ready("0.2.0".into()));
        assert_eq!(releases.asked("list"), 1, "one look at a time");
        // Nothing happens to the program that runs, until somebody says so.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(text(&computer.exe()), OLD.as_bytes());
        assert!(updates.put_in().unwrap());
        assert_eq!(text(&computer.exe()), new);
        assert!(!computer.waits());
        assert!(!updates.put_in().unwrap(), "once");
        let left: Vec<_> = std::fs::read_dir(&computer.0).unwrap().map(|f| f.unwrap().file_name()).collect();
        assert!(!left.iter().any(|f| f.to_string_lossy().ends_with(".new")), "{left:?}");
    });
}

#[test]
fn it_goes_in_at_the_next_start() {
    run(async {
        let new = program("exit 0");
        let releases = Releases::new("v0.2.0", new.clone()).await;
        let computer = Computer::new();
        let updates = computer.start(&releases, "0.1.0", true);
        updates.look();
        until(&mut updates.watch(), "the download", |s| matches!(s, State::Ready(_))).await;
        drop(updates);
        // Somebody starts it and has switched this off: it is not fetched twice.
        let updates = computer.start(&releases, "0.1.0", true);
        updates.look();
        until(&mut updates.watch(), "the look", |s| matches!(s, State::Ready(_))).await;
        assert_eq!(releases.asked(FILE), 1);
        let updates = computer.start(&releases, "0.1.0", true);
        assert!(updates.put_in().unwrap());
        assert_eq!(text(&computer.exe()), new);
        // And then it is the newest.
        let updates = computer.start(&releases, "0.2.0", true);
        assert!(!updates.put_in().unwrap());
        updates.look();
        until(&mut updates.watch(), "the look", |s| *s == State::Newest).await;
    });
}

#[test]
fn what_is_not_as_it_was_released_is_thrown_away() {
    run(async {
        let releases = Releases::with("v0.2.0", program("exit 0"), sum(b"something else")).await;
        releases.parts.add_permits(10);
        let computer = Computer::new();
        let updates = computer.start(&releases, "0.1.0", true);
        updates.look();
        let State::Failed(why) = until(&mut updates.watch(), "the end", |s| matches!(s, State::Failed(_))).await else { unreachable!() };
        assert!(why.contains("checksum"), "{why}");
        assert!(!computer.waits() && !updates.put_in().unwrap());
        assert_eq!(text(&computer.exe()), OLD.as_bytes());
    });
}

/// It may need a newer system than this one.
#[test]
fn what_does_not_run_here_does_not_go_in() {
    run(async {
        let releases = Releases::new("v0.2.0", program("exit 1")).await;
        let computer = Computer::new();
        let updates = computer.start(&releases, "0.1.0", true);
        updates.look();
        let State::Failed(why) = until(&mut updates.watch(), "the end", |s| matches!(s, State::Failed(_))).await else { unreachable!() };
        assert!(why.contains("0.2.0") && why.contains("run"), "{why}");
        assert!(!computer.waits() && !updates.put_in().unwrap());
    });
}

#[test]
fn a_file_that_was_changed_while_it_waited_does_not_go_in() {
    run(async {
        let releases = Releases::new("v0.2.0", program("exit 0")).await;
        let computer = Computer::new();
        let updates = computer.start(&releases, "0.1.0", true);
        updates.look();
        until(&mut updates.watch(), "the download", |s| matches!(s, State::Ready(_))).await;
        let waiting = std::fs::read_dir(computer.folder()).unwrap().map(|f| f.unwrap().path()).max_by_key(|f| std::fs::metadata(f).unwrap().len()).unwrap();
        std::fs::OpenOptions::new().append(true).open(waiting).unwrap().write_all(b"more").unwrap();
        assert!(updates.put_in().is_err());
        assert_eq!(text(&computer.exe()), OLD.as_bytes());
        assert!(!computer.waits());
    });
}

/// It came with the packages of the system, or was only just built.
#[test]
fn a_copy_that_cannot_be_replaced_only_says_so() {
    run(async {
        let releases = Releases::new("v0.2.0", program("exit 0")).await;
        let computer = Computer::new();
        let updates = computer.start(&releases, "0.1.0", false);
        updates.look();
        until(&mut updates.watch(), "the look", |s| *s == State::Elsewhere("0.2.0".into())).await;
        assert_eq!(releases.asked(FILE), 0);
        assert!(!updates.put_in().unwrap());
    });
}

#[test]
fn no_answer_is_said_and_asked_for_again() {
    run(async {
        let releases = Releases::new("v0.1.0", program("exit 0")).await;
        let computer = Computer::new();
        let nowhere = Program { releases: "http://127.0.0.1:9/list".into(), name: "esseFiN".into(), version: "0.1.0".into(), file: Some(FILE), folder: computer.folder() };
        let updates = Updates::new(nowhere, Some(computer.exe()));
        updates.look();
        let mut watch = updates.watch();
        until(&mut watch, "the failure", |s| matches!(s, State::Failed(_))).await;
        updates.look();
        until(&mut watch, "another look", |s| *s == State::Looking).await;
        let updates = computer.start(&releases, "0.1.0", true);
        updates.look();
        until(&mut updates.watch(), "the look", |s| *s == State::Newest).await;
    });
}
