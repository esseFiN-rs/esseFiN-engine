//! The user's mpv folder (`<folder>/mpv/`: `mpv.conf`, `input.conf`, `scripts/`, `script-opts/`,
//! `fonts/`): what mpv starts with, what a change of it does while mpv runs, and keys for the
//! user's bindings ([`forward`]).
//!
//! mpv never reads the folder itself but a copy of it in the cache ([`files::mirror`]), without
//! the options that belong to the program ([`protected`]). What wins, from low to high: mpv's
//! defaults, the program's start options, the settings, the user's `mpv.conf`, "Extra options".

pub mod catalog;
pub mod conf;
pub mod diagnostics;
pub mod files;
pub mod forward;
pub mod inputconf;
pub mod keys;
pub mod protected;
pub mod scriptopts;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::Value;

use super::core::Core;
use super::core::config::{self, Get, Opts};
use conf::{ConfDoc, Kind};
use files::MpvDir;
use inputconf::InputDoc;

/// Settings (section `other`) holding the disabled script names.
pub const SETTINGS_SECTION: &str = "other";
pub const DISABLED_SCRIPTS_KEY: &str = "mpv_disabled_scripts";
/// And which tabs of the configuration page show their file as text.
pub const EDITOR_MODES_KEY: &str = "mpv_editor_modes";

/// Options of a profile that say when it applies, not what it sets.
pub const PROFILE_OPTIONS: &[&str] = &["profile-desc", "profile-cond", "profile-restore"];

/// A user-facing message: an i18n key with positional arguments (`{0}`, `{1}`), optionally
/// wrapping a detail message that is rendered into the last argument.
#[derive(Debug, Clone, PartialEq)]
pub struct Msg {
    pub key: &'static str,
    pub args: Vec<String>,
    pub detail: Option<Box<Msg>>,
}

impl Msg {
    pub fn new(key: &'static str, args: &[&str]) -> Msg {
        Msg { key, args: args.iter().map(|s| s.to_string()).collect(), detail: None }
    }

    /// "`name` <this message>" (value errors of an option).
    pub fn about(self, name: &str) -> Msg {
        Msg { key: "MpvConfValueError", args: vec![name.to_owned()], detail: Some(Box::new(self)) }
    }

    /// Render with a translation function `(key, args) -> text`.
    pub fn render(&self, tr: &dyn Fn(&str, &[&str]) -> String) -> String {
        let mut args: Vec<String> = self.args.clone();
        if let Some(d) = &self.detail {
            args.push(d.render(tr));
        }
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        tr(self.key, &refs)
    }
}

/// The disabled script names stored in the settings.
pub fn disabled_scripts(get: Get) -> Vec<String> {
    match get(SETTINGS_SECTION, DISABLED_SCRIPTS_KEY) {
        Value::Array(a) => a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
        _ => Vec::new(),
    }
}

/// What mpv needs at its start.
#[derive(Debug, Default)]
pub struct Startup {
    /// Options set before initialisation (config dir, scripts, fonts).
    pub options: Opts,
    /// Top-level options of the user's mpv.conf (applied in order by the core).
    pub user_options: Opts,
    /// Fonts folder replacing the bundled one when the user has fonts.
    pub fonts_dir: Option<PathBuf>,
}

/// Normalised top-level options of an mpv.conf (protected ones dropped): `no-x` → `x=no`,
/// a bare flag → `yes`.
pub fn user_options(doc: &ConfDoc) -> Opts {
    doc.options_in(None)
        .into_iter()
        .filter(|(_, o)| !protected::is_protected(&o.name))
        .map(|(_, o)| match (&o.value, o.name.strip_prefix("no-")) {
            (None, Some(base)) => (base.to_owned(), "no".to_owned()),
            (None, None) => (o.name.clone(), "yes".to_owned()),
            (Some(v), _) => (o.name.clone(), v.clone()),
        })
        // `profile=encoding` would set protected options behind the filter's back.
        .filter_map(|(n, v)| {
            if n != "profile" {
                return Some((n, v));
            }
            Some(protected::safe_profiles(&v).0).filter(|r| !r.is_empty()).map(|r| (n, r))
        })
        .collect()
}

pub fn slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// How a change takes effect (worst wins).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Applied {
    Now,
    NextVideo,
    RestartPlayback,
    RestartApp,
}

impl Applied {
    pub fn key(self) -> &'static str {
        match self {
            Applied::Now => "MpvConfStatusNow",
            Applied::NextVideo => "MpvConfStatusNextVideo",
            Applied::RestartPlayback => "MpvConfStatusRestartPlayback",
            Applied::RestartApp => "MpvConfStatusRestartApp",
        }
    }

    /// The same without "Saved." (after a reset).
    pub fn key_short(self) -> &'static str {
        match self {
            Applied::Now => "MpvConfEffectNow",
            Applied::NextVideo => "MpvConfEffectNextVideo",
            Applied::RestartPlayback => "MpvConfEffectRestartPlayback",
            Applied::RestartApp => "MpvConfEffectRestartApp",
        }
    }
}

/// Options that take effect when the next file opens: demuxer, cache, network and stream
/// options, track choice, and options read when a decoder or a subtitle is (re)created.
pub fn applies_on_next_file(name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        // Demuxer, cache, network, streams.
        "demuxer", "cache", "stream-", "network-", "http-", "tls-", "user-agent", "referrer", "cookies", "ytdl", "hls-", "load-",
        "rtsp-", "dvd-", "bluray-", "cdda-", "dvb-", "mf-", "rawaudio-", "rawvideo-", "index", "directory-", "access-references",
        // Track choice and external files.
        "audio-file", "sub-auto", "sub-file", "audio-files", "sub-files", "alang", "slang", "vlang", "aid", "sid", "vid", "start",
        "end", "length", "rebase-start-time", "edition", "ordered-chapters", "chapters-file", "external-file", "cover-art",
        "lavfi-complex", "prefetch", "playlist", "autoload", "track-auto", "subs-", "audio-display", "image-display-duration",
        "audio-demuxer", "sub-demuxer", "video-backward", "audio-backward", "video-reversal", "audio-reversal",
        // Decoders: read when the decoder is created.
        "vd", "ad", "hwdec-codecs", "hwdec-extra-frames", "hwdec-image-format", "hwdec-software-fallback", "vd-", "ad-",
        "video-unscaled", "correct-pts", "fps", "audio-spdif", "audio-samplerate", "audio-format", "audio-swresample-o",
        "dither-depth-convert",
        // Subtitles: read when a subtitle track is loaded.
        "sub-codepage", "sub-fix-timing", "sub-create-cc-track", "sub-forced-events-only", "sub-filter-", "sub-ass-styles",
        "sub-lavc-o", "embeddedfonts", "sub-fonts-dir", "sub-clear-on-seek", "teletext-page", "sub-ass-hinting",
    ];
    PREFIXES.iter().any(|p| name == *p || (p.ends_with('-') || p.len() > 3) && name.starts_with(p))
}

/// The user's mpv folder of a running mpv.
pub struct UserMpv {
    pub dir: MpvDir,
    /// The copy mpv reads.
    copy: PathBuf,
    /// Sections the user's input.conf defined (defined again on save, emptied when gone).
    sections: RefCell<Vec<String>>,
}

impl UserMpv {
    /// Prepares the folder for a new mpv: copies it into `<cache>/mpv-runtime/` and builds the
    /// start options. `disabled`: names of scripts that are not loaded.
    pub fn open(folder: &Path, cache: &Path, disabled: &[String], app_fonts: Option<&Path>) -> (Self, Startup) {
        let dir = MpvDir::new(folder);
        let _ = dir.ensure();
        let copy = cache.join("mpv-runtime");
        let start = match files::mirror(&dir, &copy, disabled, app_fonts) {
            Ok(rt) => {
                let mut options: Opts = vec![
                    ("config".into(), "yes".into()),
                    ("config-dir".into(), slash(&rt.config_dir)),
                    ("load-scripts".into(), "no".into()),
                ];
                // A path list (`;` on Windows, `:` elsewhere); list suffixes such as
                // `scripts-append` are not accepted by mpv_set_option.
                if !rt.scripts.is_empty() {
                    let sep = if cfg!(windows) { ";" } else { ":" };
                    options.push(("scripts".into(), rt.scripts.iter().map(|p| slash(p)).collect::<Vec<_>>().join(sep)));
                }
                let doc = ConfDoc::parse(&files::read(&dir.conf()));
                log::info!("mpv folder {} ({} options, {} scripts)", dir.root.display(), doc.options_in(None).len(), rt.scripts.len());
                Startup { options, user_options: user_options(&doc), fonts_dir: rt.fonts_dir }
            }
            Err(e) => {
                log::warn!("mpv folder: could not prepare {}: {e}", copy.display());
                Startup::default()
            }
        };
        let sections = InputDoc::parse(&files::read(&dir.input())).sections().into_iter().map(|(s, _)| s).collect();
        (Self { dir, copy, sections: RefCell::new(sections) }, start)
    }

    /// What this mpv knows. It is asked once and then kept in the cache.
    pub fn catalog(&self, core: &Core) -> catalog::Catalog {
        catalog::Catalog::cached(core.mpv(), &self.copy.with_file_name("mpv-catalog.json"))
    }

    /// How many options the user's `mpv.conf` sets outside of profiles.
    pub fn option_count(&self) -> usize {
        user_options(&ConfDoc::parse(&files::read(&self.dir.conf()))).len()
    }

    fn copy_again(&self) {
        if let Err(e) = files::refresh_mirror(&self.dir, &self.copy) {
            log::warn!("mpv runtime folder: {e}");
        }
    }

    /// The files of the folder changed, by whatever hand: mpv takes them over.
    pub fn read_again(&self, core: &Core, get: Get) -> Applied {
        let conf = ConfDoc::parse(&files::read(&self.dir.conf()));
        let input = InputDoc::parse(&files::read(&self.dir.input()));
        self.apply_conf(core, get, &conf).max(self.apply_input(core, &input))
    }

    /// A saved `mpv.conf`: top-level options through the core's diff (so unchanged options are not
    /// sent again), profiles via `load-config-file`.
    pub fn apply_conf(&self, core: &Core, get: Get, doc: &ConfDoc) -> Applied {
        self.copy_again();
        let new = user_options(doc);
        let mut worst = Applied::Now;
        for (k, ok) in &core.set_user_options(get, new.clone()) {
            // `k` is an option name; list modifier lines (`glsl-shaders-append`) report their list.
            let user = new.iter().any(|(n, _)| n == k || config::list_change(n).is_some_and(|(b, _)| b == k));
            let a = if !ok {
                Applied::RestartApp
            } else if user && applies_on_next_file(k) {
                Applied::NextVideo
            } else {
                Applied::Now
            };
            worst = worst.max(a);
        }
        // Profiles: (re)define them from the profile blocks.
        if !doc.profiles().is_empty() {
            let (filtered, _) = protected::filter(doc);
            let only_profiles: String = ConfDoc::parse(&filtered)
                .lines
                .iter()
                .map(|l| {
                    let keep = l.profile.is_some() || matches!(l.kind, Kind::Profile(_));
                    format!("{}{}", if keep { l.raw.as_str() } else { "" }, if l.eol.is_empty() { "\n" } else { &l.eol })
                })
                .collect();
            let path = self.copy.join("profiles-live.conf");
            if std::fs::write(&path, only_profiles).is_ok()
                && let Err(e) = core.mpv().command(&["load-config-file", &slash(&path)])
            {
                log::warn!("load-config-file: {e}");
                worst = worst.max(Applied::RestartApp);
            }
        }
        worst
    }

    /// "Apply now" of a profile: its definition in `doc` (saved or not) is applied to the running
    /// mpv once, through a fresh one-off profile.
    pub fn apply_profile(&self, core: &Core, doc: &ConfDoc, name: &str) -> Result<(), String> {
        static SERIAL: AtomicU32 = AtomicU32::new(0);
        let tmp = format!("essefin-apply-{}", SERIAL.fetch_add(1, Ordering::Relaxed));
        let path = self.copy.join("profile-apply.conf");
        std::fs::write(&path, profile_copy(doc, name, &tmp)).map_err(|e| e.to_string())?;
        core.mpv().command(&["load-config-file", &slash(&path)]).map_err(|e| e.to_string())?;
        core.mpv().command(&["apply-profile", &tmp]).map_err(|e| e.to_string())
    }

    /// A saved `input.conf`: every section of the file is defined again with
    /// `define-section … force` (which replaces the section's user bindings), and sections no
    /// longer in the file are emptied.
    pub fn apply_input(&self, core: &Core, doc: &InputDoc) -> Applied {
        self.copy_again();
        let safe = doc.app_safe();
        let mut sections = safe.as_ref().unwrap_or(doc).sections();
        if !sections.iter().any(|(s, _)| s == "default") {
            sections.insert(0, ("default".into(), String::new()));
        }
        let mpv = core.mpv();
        let mut ok = true;
        for (name, contents) in &sections {
            ok &= mpv.command(&["define-section", name, contents, "force"]).is_ok();
        }
        let old = self.sections.replace(sections.iter().map(|(s, _)| s.clone()).collect());
        for gone in old.iter().filter(|o| !sections.iter().any(|(s, _)| s == *o)) {
            ok &= mpv.command(&["define-section", gone, "", "force"]).is_ok();
        }
        if ok { Applied::Now } else { Applied::RestartPlayback }
    }

    /// Script options changed: they are set in mpv's `script-opts` so scripts that watch their
    /// options update now; the file is read again when the script next starts.
    pub fn apply_script_opts(&self, core: &Core, script: &str, pairs: &[(String, String)]) -> Applied {
        self.copy_again();
        for (k, v) in pairs {
            let _ = core.mpv().command(&["change-list", "script-opts", "append", &format!("{script}-{k}={v}")]);
        }
        Applied::Now
    }

    /// An enabled script is loaded now (scripts cannot be unloaded; disabling needs a restart).
    pub fn load_script(&self, core: &Core, path: &Path) -> Applied {
        match core.mpv().command(&["load-script", &slash(path)]) {
            Ok(()) => Applied::Now,
            Err(e) => {
                log::warn!("load-script {}: {e}", path.display());
                Applied::RestartApp
            }
        }
    }
}

/// The text of a one-off profile `[tmp]` holding the options of profile `name` as `doc` defines
/// them (protected options dropped; `profile-desc`, `profile-cond` and `profile-restore` left
/// out so the copy never becomes an automatic profile).
fn profile_copy(doc: &ConfDoc, name: &str, tmp: &str) -> String {
    let (filtered, _) = protected::filter(doc);
    let mut text = format!("[{tmp}]\n");
    for l in ConfDoc::parse(&filtered).lines.iter().filter(|l| l.profile.as_deref() == Some(name)) {
        if let Kind::Option(o) = &l.kind
            && !PROFILE_OPTIONS.contains(&o.name.as_str())
        {
            text.push_str(l.raw.trim());
            text.push('\n');
        }
    }
    text
}

#[cfg(test)]
pub mod tests {
    use std::rc::Rc;
    use std::sync::Arc;

    use mpv::Node;

    use super::forward::{Forward, Key};
    use super::keys::KeyMods;
    use super::*;
    use crate::video::core::{LoadOptions, Start};
    use crate::video::stage::{silent, tell, until};

    /// A message in English.
    pub fn en(m: &Msg) -> String {
        let texts = crate::text::Texts::with_os_locale(Some("en-us"), Some("en-US"));
        m.render(&|k, a| texts.tr_args(k, a))
    }

    #[test]
    fn messages_render_with_details() {
        assert_eq!(en(&Msg::new("MpvConfErrRange", &["0", "1000"]).about("volume")), "“volume” must be 0–1000");
        assert_eq!(en(&Msg::new("MpvConfLine", &["12", "x"])), "Line 12: x");
    }

    #[test]
    fn user_options_are_normalised_and_filtered() {
        let doc = ConfDoc::parse("vo=gpu\nno-osc\nfullscreen\nvolume=80\nscripts=x.lua\nprofile=encoding\nprofile=libmpv,fast\n[p]\nmute=yes\n");
        let o = |k: &str, v: &str| (k.to_owned(), v.to_owned());
        assert_eq!(user_options(&doc), [o("osc", "no"), o("fullscreen", "yes"), o("volume", "80"), o("profile", "fast")]);
    }

    #[test]
    fn applied_profile_is_the_edited_definition() {
        let doc = ConfDoc::parse("volume=10\n[hq]\nprofile-desc=x\nprofile-cond=width>1\nscale=ewa_lanczos\n  vo=gpu\nprofile=encoding\n[other]\nmute=yes\n[hq]\nsub-scale=2\n");
        assert_eq!(profile_copy(&doc, "hq", "t1"), "[t1]\nscale=ewa_lanczos\nsub-scale=2\n");
        assert_eq!(profile_copy(&doc, "new", "t2"), "[t2]\n");
    }

    #[test]
    fn next_file_options() {
        for name in ["demuxer-max-bytes", "slang", "vd-lavc-threads", "ad-lavc-downmix", "vd", "hwdec-codecs", "sub-codepage"] {
            assert!(applies_on_next_file(name), "{name}");
        }
        for name in ["volume", "sub-scale", "video-sync", "hwdec", "vf", "aspect"] {
            assert!(!applies_on_next_file(name), "{name}");
        }
        assert!(Applied::RestartApp > Applied::NextVideo && Applied::NextVideo > Applied::Now);
    }

    /// An mpv with a folder of the user, in a place of its own.
    struct Stage {
        root: PathBuf,
        core: Core,
        own: UserMpv,
        keys: Arc<Forward>,
    }

    impl Stage {
        fn new(name: &str, files: &[(&str, &str)]) -> Rc<Self> {
            let root = std::env::temp_dir().join(format!("essefin-own-mpv-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            for (file, text) in files {
                let path = root.join("data/mpv").join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
            let (own, start) = UserMpv::open(&root.join("data"), &root.join("cache"), &["off".into()], None);
            // (The silent outputs last: nothing of a test's folder may win over them.)
            let options = start.options.into_iter().chain(silent()).collect();
            let core = Core::new("test", Start { options, user_options: start.user_options, heard: None }).unwrap();
            core.apply_settings(&none, None);
            assert_eq!(core.mpv().get_string("ao").unwrap(), "null");
            let keys = Arc::new(Forward::new(core.mpv().clone()));
            Rc::new(Self { root, core, own, keys })
        }

        fn write(&self, file: &str, text: &str) {
            std::fs::write(self.own.dir.root.join(file), text).unwrap();
        }

        /// What mpv has: a text as it is, a number as short as it goes.
        fn text(&self, name: &str) -> String {
            match self.core.mpv().get_property(name) {
                Ok(Node::String(s)) => s,
                Ok(Node::Double(n)) => n.to_string(),
                Ok(Node::Int(n)) => n.to_string(),
                _ => String::new(),
            }
        }

        fn learn(&self) {
            self.keys.learn(&self.core.mpv().get_property("input-bindings").unwrap());
        }

        fn press(&self, name: &str) -> bool {
            self.learn();
            let key = Key { name, mods: KeyMods::default(), repeat: false, control_focused: false };
            let took = self.keys.pressed(key);
            self.keys.released(name, KeyMods::default());
            took
        }
    }

    impl Drop for Stage {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn none(_: &str, _: &str) -> Value {
        Value::Null
    }

    #[test]
    fn mpv_starts_with_the_users_folder_and_takes_changes_over() {
        tell(async || {
            let s = Stage::new("folder", &[("mpv.conf", "vo=gpu\ncontrast=7\nsub-scale=1.5\n[loud]\nbrightness=9\n")]);
            // (The option that belongs to the program is not taken.)
            assert_eq!((s.text("contrast"), s.core.mpv().get_string("vo").unwrap()), ("7".into(), "null".into()));
            s.write("mpv.conf", "gamma=3\nslang=ja\n[loud]\nbrightness=11\n");
            assert_eq!(s.own.read_again(&s.core, &none), Applied::NextVideo, "a language is asked for when a file opens");
            assert_eq!((s.text("contrast"), s.text("gamma")), ("0".into(), "3".into()));
            let doc = ConfDoc::parse(&files::read(&s.own.dir.conf()));
            s.own.apply_profile(&s.core, &doc, "loud").unwrap();
            assert_eq!(s.text("brightness"), "11");
        });
    }

    #[test]
    fn keys_reach_the_users_bindings_and_only_those() {
        tell(async || {
            let s = Stage::new("keys", &[("input.conf", "x set contrast 5\ng-a set gamma 2\nWHEEL_UP add brightness 1\nq quit\n")]);
            assert!(!s.press("y"), "the app's own key");
            assert!(s.press("x"));
            until("the binding", || s.text("contrast") == "5").await;
            // A sequence takes its second key only right after the first.
            assert!(!s.press("a"));
            assert!(s.press("g") && s.press("a"));
            until("the sequence", || s.text("gamma") == "2").await;
            // `quit` would end the player: it is a stop here.
            assert!(s.press("q"));
            assert!(s.keys.wheel(0.0, 30.0, KeyMods::default()), "the direction is taken from its first pixel on");
            s.keys.wheel(0.0, 30.0, KeyMods::default());
            until("one step", || s.text("brightness") == "1").await;
            assert!(!s.keys.wheel(0.0, -60.0, KeyMods::default()));
            // Bound anew without a restart.
            s.write("input.conf", "y set contrast 8\n");
            assert_eq!(s.own.read_again(&s.core, &none), Applied::Now);
            assert!(!s.press("x"));
            assert!(s.press("y"));
            until("the new binding", || s.text("contrast") == "8").await;
        });
    }

    #[test]
    fn mpv_tells_what_it_knows_and_how_it_reads_lists() {
        tell(async || {
            let s = Stage::new("knows", &[]);
            let cat = s.own.catalog(&s.core);
            assert!(cat.options.len() > 500 && cat.commands.len() > 80 && cat.properties.len() > 200 && cat.is_key_name("PGUP"));
            // (From its place in the cache, it is the same.)
            let again = s.own.catalog(&s.core);
            assert!(again.options == cat.options && again.is_key_name("PGUP"));
            // (The largest number there is, is not a limit that anybody wants to read.)
            assert_eq!((cat.options["cache-pause-wait"].min, cat.options["cache-pause-wait"].max), (Some(0.0), None));
            let [files, words] = ["glsl-shaders", "alang"].map(|n| cat.options[n].separator());
            assert_eq!((files, words), (if cfg!(windows) { ';' } else { ':' }, ','));
            // Every list is read back as it was written with the separator of its kind.
            let mut checked = Vec::new();
            for o in cat.options.values().filter(|o| o.control() == catalog::Control::List && !protected::is_protected(&o.name)) {
                let sep = o.separator().to_string();
                if s.core.mpv().set_property(&o.name, Node::String(["a.x", "b.x"].join(&sep))).is_err() {
                    continue;
                }
                let read = s.core.mpv().get_property(&o.name).unwrap();
                let read: Vec<_> = read.as_array().into_iter().flatten().filter_map(Node::as_str).collect();
                assert_eq!(read, ["a.x", "b.x"], "{}", o.name);
                checked.push(o.name.as_str());
            }
            assert!(checked.contains(&"glsl-shaders") && checked.contains(&"alang") && checked.contains(&"sub-file-paths"), "{checked:?}");
        });
    }

    #[test]
    fn scripts_run_unless_they_are_switched_off() {
        tell(async || {
            let hello = "mp.set_property('user-data/hello', mp.get_script_name())\nmp.add_key_binding('h', 'hi', function() mp.set_property('user-data/key', 'yes') end)\n";
            let s = Stage::new("scripts", &[("scripts/on.lua", hello), ("scripts/off.lua", "mp.set_property('user-data/off', 'yes')")]);
            let film = fake_server::film::Film::new(1);
            s.core.load(&film.url, LoadOptions::default()).unwrap();
            until("the script", || s.text("user-data/hello") == "on").await;
            until("its key", || s.press("h")).await;
            until("what its key does", || s.text("user-data/key") == "yes").await;
            assert_eq!(s.text("user-data/off"), "");
        });
    }
}
