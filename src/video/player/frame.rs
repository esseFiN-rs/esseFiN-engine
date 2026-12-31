//! Save or copy the picture that shows. mpv makes it again at the video's own size, so neither the
//! controls nor the window's size are in it. An HDR picture stays HDR: a 16-bit PNG that says so.
//!
//! One at a time; [`save`] and [`grab`] run on worker threads. When the program draws for mpv, mpv
//! does not draw the picture again but converts it ([`by_software`]).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use media_rules::frame::{file_name, free_path};
use mpv::{Mpv, Node};

use super::desk::Desk;
use super::lines;
use super::snapshot::{Frame, PlayerEvent, Row, Wants};
use crate::video::manager::NowPlaying;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    File,
    Clipboard,
}

/// What of the picture is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The video and mpv's subtitles.
    Subtitles,
    Video,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Subtitles => "subtitles",
            Mode::Video => "video",
        }
    }
}

/// An SDR picture.
struct Pixels {
    w: u32,
    h: u32,
    rgba: Vec<u8>,
}

/// The folder setting (`video.frame_folder`); empty: a folder of the program among the pictures.
pub const FOLDER: &str = "frame_folder";
/// Presses that wait during a save.
const WAITING: usize = 3;
/// How long mpv may take. (A 4K HDR picture took it about a second.)
const LIMIT: Duration = Duration::from_secs(20);

const HDR: [(&str, &str); 5] = [
    ("screenshot-format", "png"),
    ("screenshot-tag-colorspace", "yes"),
    ("screenshot-high-bit-depth", "yes"),
    ("screenshot-png-compression", "3"),
    ("screenshot-sw", "no"),
];
const SDR: [(&str, &str); 4] = [
    ("screenshot-tag-colorspace", "no"),
    ("screenshot-high-bit-depth", "no"),
    ("screenshot-png-compression", "3"),
    ("screenshot-sw", "no"),
];
const SOFTWARE: (&str, &str) = ("screenshot-sw", "yes");

/// The options are mpv's own: a second picture waits until they are back.
static ONE: Mutex<()> = Mutex::new(());

/// The program draws for mpv. If its thread asks mpv something while mpv waits for it to draw the
/// picture again, both wait for ever.
fn by_software(mpv: &Mpv) -> bool {
    mpv.get_string("current-vo").is_ok_and(|vo| vo == "libmpv")
}

#[derive(Clone, Copy)]
struct Job {
    subtitles: bool,
    target: Target,
}

#[derive(Default)]
pub struct Jobs {
    running: bool,
    waiting: VecDeque<Job>,
}

impl Desk {
    /// Saves or copies what shows now, with or without subtitles.
    pub fn take_frame(self: &Rc<Self>, subtitles: bool, target: Target) {
        let job = Job { subtitles, target };
        if self.pictured().is_none() {
            return;
        }
        {
            let mut jobs = self.jobs.borrow_mut();
            if jobs.running {
                if jobs.waiting.len() < WAITING {
                    jobs.waiting.push_back(job);
                }
                return;
            }
            jobs.running = true;
        }
        let d = self.clone();
        tokio::task::spawn_local(async move {
            let mut next = Some(job);
            while let Some(job) = next {
                d.run_frame(job).await;
                let mut jobs = d.jobs.borrow_mut();
                next = jobs.waiting.pop_front();
                jobs.running = next.is_some();
            }
        });
    }

    /// What plays, when it has a picture.
    fn pictured(&self) -> Option<NowPlaying> {
        let mpv = self.ctx.core.mpv();
        let picture = || mpv.get_bool("vo-configured").unwrap_or(false) && mpv.get_i64("video-params/w").is_ok_and(|w| w > 0);
        self.now().filter(|n| n.is_video() && self.shown(|s| s.cover.is_none()) && picture())
    }

    /// Subtitles are where they are without the controls while a picture with them is made, and all
    /// of them are mpv's. True: it reads them again for that ([`lines::wait_for_line`]).
    fn lower(&self, on: bool) -> bool {
        self.unlifted.set(on);
        self.lift_subtitles();
        self.lend_lines(on)
    }

    async fn run_frame(&self, job: Job) {
        let Some(n) = self.pictured() else { return };
        let mpv = self.ctx.core.mpv().clone();
        let hdr = matches!(mpv.get_string("video-params/gamma").as_deref(), Ok("pq" | "hlg"));
        if hdr && !mpv.get_string("current-vo").is_ok_and(|vo| vo == "gpu-next") {
            // mpv makes HDR pictures only with an output of its own.
            return self.tell(PlayerEvent::Say(self.tr("FrameNeedsNative")));
        }
        let mode = if job.subtitles { Mode::Subtitles } else { Mode::Video };
        let reads = self.lower(job.subtitles);
        if !hdr && job.target == Target::Clipboard {
            let picture = blocking(move || {
                lines::wait_for_line(&mpv, reads);
                grab(&mpv, mode)
            })
            .await;
            self.lower(false);
            return self.tell(match picture {
                Ok(p) => PlayerEvent::FrameCopied {
                    text: self.tr("FrameCopied"),
                    frame: Frame::Pixels { width: p.w, height: p.h, rgba: Arc::new(p.rgba) },
                },
                Err(e) => {
                    log::warn!("copy frame: {e}");
                    PlayerEvent::Say(self.tr("CopyFailed"))
                }
            });
        }
        let secs = mpv.get_f64("time-pos").unwrap_or(n.position) + n.stream.transcoding_offset_ticks as f64 / 1e7;
        let (dir, name) = (self.frames_folder(), file_name(&n.item, secs));
        let saved = blocking(move || {
            lines::wait_for_line(&mpv, reads);
            write_with(&dir, &name, |part| save(&mpv, mode, hdr, part))
        })
        .await;
        self.lower(false);
        match saved {
            Ok(file) if job.target == Target::Clipboard => {
                self.tell(PlayerEvent::FrameCopied { text: self.tr("FrameSavedHdrCopied"), frame: Frame::File(file) });
            }
            Ok(file) => self.tell(PlayerEvent::FrameSaved { text: self.tr(if hdr { "FrameSavedHdr" } else { "FrameSaved" }), file }),
            Err(e) => {
                log::warn!("save frame: {e}");
                self.tell(PlayerEvent::Say(self.tr_args("FrameNotSaved", &[&e])));
            }
        }
    }

    pub(super) fn frame_rows(&self) -> Vec<Row> {
        let row = |id: &str, key: &str| Row::choice("frame", id, self.tr(key), false);
        vec![
            Row::group("frame", self.tr("FrameSaveMenu"), "image", "S".into()),
            row("save", "FrameWith"),
            row("plain", "FrameWithout"),
            row("copy", "Copy"),
            row("folder", "FrameOpenFolder"),
        ]
    }

    pub(super) fn frame_chosen(self: &Rc<Self>, value: &str) {
        match value {
            "save" => self.take_frame(true, Target::File),
            "plain" => self.take_frame(false, Target::File),
            "copy" => self.take_frame(true, Target::Clipboard),
            "folder" => {
                let dir = self.frames_folder();
                match std::fs::create_dir_all(&dir) {
                    Ok(()) => self.tell(PlayerEvent::Wants(Wants::Folder(dir))),
                    Err(e) => self.tell(PlayerEvent::Say(self.tr_args("FrameNotSaved", &[&e.to_string()]))),
                }
            }
            _ => {}
        }
    }
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(f).await.unwrap_or_else(|e| Err(e.to_string()))
}

/// Saves under a name that is free. The final name never holds half a picture.
fn write_with(dir: &Path, name: &str, save: impl FnOnce(&Path) -> Result<(), String>) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let part = dir.join(format!("{}.part.png", name.trim_end_matches(".png")));
    let _ = std::fs::remove_file(&part);
    let done = save(&part).and_then(|()| {
        let path = free_path(dir, name);
        std::fs::rename(&part, &path).map_err(|e| e.to_string()).map(|()| path)
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done
}

/// mpv writes the current picture to `path` (ends in `.png`). Worker thread only.
fn save(mpv: &Mpv, mode: Mode, hdr: bool, path: &Path) -> Result<(), String> {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut set: Vec<_> = if hdr { HDR.to_vec() } else { SDR.to_vec() };
    if by_software(mpv) {
        set.retain(|o| o.0 != SOFTWARE.0);
        set.push(SOFTWARE);
    }
    let options = Options::set(mpv, &set)?;
    let (m, p) = (mpv.clone(), path.to_path_buf());
    let done = within(LIMIT, move |late| {
        let r = m.command(&["screenshot-to-file", &p.to_string_lossy(), mode.name()]).map_err(|e| e.to_string());
        if late() {
            let _ = std::fs::remove_file(&p);
        }
        r
    });
    drop(options);
    done?;
    // (mpv says yes also when the file could not be written.)
    if path.metadata().is_ok_and(|m| m.len() > 0) { Ok(()) } else { Err("the file was not written".into()) }
}

/// The pixels of the current picture, SDR video only. Worker thread only.
fn grab(mpv: &Mpv, mode: Mode) -> Result<Pixels, String> {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let options = if by_software(mpv) { Some(Options::set(mpv, &[SOFTWARE])?) } else { None };
    let m = mpv.clone();
    let node = within(LIMIT, move |_| {
        let args = Node::Array(["screenshot-raw", mode.name(), "bgr0"].into_iter().map(|a| Node::String(a.into())).collect());
        m.command_node(&args).map_err(|e| e.to_string())
    });
    drop(options);
    let node = node?;
    pixels(node).ok_or_else(|| "no picture".into())
}

fn pixels(node: Node) -> Option<Pixels> {
    let Node::Map(mut m) = node else { return None };
    let int = |k: &str| m.get(k).and_then(|v| v.as_i64()).filter(|v| *v > 0).map(|v| v as usize);
    let (w, h, stride) = (int("w")?, int("h")?, int("stride")?);
    if m.get("format").and_then(|f| f.as_str()) != Some("bgr0") {
        return None;
    }
    let Node::Bytes(data) = m.remove("data")? else { return None };
    if stride < w * 4 || data.len() < stride * (h - 1) + w * 4 {
        return None;
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for row in data.chunks(stride).take(h) {
        rgba.extend(row[..w * 4].as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0], 255]));
    }
    Some(Pixels { w: w as u32, h: h as u32, rgba })
}

/// Run `f` on a thread of its own and wait at most `limit`. `f` can ask whether nobody waits any more.
fn within<T: Send + 'static>(limit: Duration, f: impl FnOnce(&dyn Fn() -> bool) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let (tx, rx) = mpsc::sync_channel(1);
    let alive = Arc::new(());
    let waiting = Arc::downgrade(&alive);
    std::thread::Builder::new()
        .name("frame".into())
        .spawn(move || {
            let r = f(&|| waiting.upgrade().is_none());
            let _ = tx.send(r);
        })
        .map_err(|e| e.to_string())?;
    let r = rx.recv_timeout(limit);
    drop(alive);
    r.unwrap_or_else(|_| Err("no answer from the player".into()))
}

/// mpv options for a moment: they may be the user's, so they go back when this is dropped.
struct Options {
    mpv: Mpv,
    old: Vec<(&'static str, String)>,
}

impl Options {
    fn set(mpv: &Mpv, options: &[(&'static str, &str)]) -> Result<Options, String> {
        let mut o = Options { mpv: mpv.clone(), old: Vec::new() };
        for (name, value) in options {
            let old = mpv.get_string(name).map_err(|e| format!("{name}: {e}"))?;
            if old != *value {
                mpv.set_property_string(name, value).map_err(|e| format!("{name}: {e}"))?;
                o.old.push((name, old));
            }
        }
        Ok(o)
    }
}

impl Drop for Options {
    fn drop(&mut self) {
        for (name, old) in self.old.drain(..).rev() {
            if let Err(e) = self.mpv.set_property_string(name, &old) {
                log::warn!("{name} not put back: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("essefin-frame-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir).map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
        v.sort();
        v
    }

    #[test]
    fn a_frame_gets_its_name_when_it_is_whole() {
        let d = dir("names");
        let save = |part: &Path| std::fs::write(part, "x").map_err(|e| e.to_string());
        write_with(&d, "a.png", save).unwrap();
        let second = write_with(&d, "a.png", save).unwrap();
        assert_eq!(second, d.join("a (2).png"));
        // Half a picture, then an error.
        let failed = write_with(&d, "b.png", |part| save(part).and(Err("no".into())));
        assert_eq!(failed, Err("no".to_owned()));
        assert_eq!(files(&d), ["a (2).png", "a.png"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_folder_that_cannot_be_made() {
        let d = dir("file");
        std::fs::write(&d, "a file, not a folder").unwrap();
        assert!(write_with(&d.join("sub"), "a.png", |_| panic!("not asked")).is_err());
        let _ = std::fs::remove_file(&d);
    }

    #[test]
    fn the_wait_has_an_end() {
        let (tx, rx) = mpsc::channel();
        let r: Result<(), _> = within(Duration::from_millis(50), move |late| {
            std::thread::sleep(Duration::from_millis(300));
            let _ = tx.send(late());
            Ok(())
        });
        assert!(r.is_err());
        assert_eq!(rx.recv(), Ok(true), "the late one knows that it cleans up");
        assert_eq!(within(Duration::from_secs(5), |late| Ok(late())), Ok(false));
    }

    #[test]
    fn pixels_of_a_raw_picture() {
        let raw = |w: i64, h: i64, stride: i64, format: &str, data: Vec<u8>| {
            let m = [("w", Node::Int(w)), ("h", Node::Int(h)), ("stride", Node::Int(stride)), ("format", Node::String(format.into())), ("data", Node::Bytes(data))];
            Node::Map(m.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
        };
        // Two rows of one pixel, each with four bytes of padding.
        let data = vec![1, 2, 3, 0, 9, 9, 9, 9, 4, 5, 6, 0];
        let p = pixels(raw(1, 2, 8, "bgr0", data.clone())).unwrap();
        assert_eq!((p.w, p.h, p.rgba), (1, 2, vec![3, 2, 1, 255, 6, 5, 4, 255]));
        assert!(pixels(raw(1, 2, 8, "rgba", data.clone())).is_none());
        assert!(pixels(raw(1, 3, 8, "bgr0", data)).is_none());
    }

    fn player(options: &[(&str, &str)]) -> Option<Mpv> {
        let mpv = Mpv::create().map_err(|e| eprintln!("skipped, there is no libmpv: {e}")).ok()?;
        for (k, v) in [("ao", "null"), ("idle", "yes"), ("keep-open", "yes"), ("pause", "yes"), ("config", "no"), ("hwdec", "no"), ("osc", "no")].iter().chain(options) {
            mpv.set_option(k, v).unwrap_or_else(|e| panic!("{k}: {e}"));
        }
        mpv.initialize().unwrap();
        Some(mpv)
    }

    fn values(mpv: &Mpv) -> Vec<String> {
        HDR.iter().map(|(k, _)| mpv.get_string(k).unwrap()).collect()
    }

    #[test]
    fn the_users_options_come_back() {
        let Some(mpv) = player(&[("vo", "null"), ("screenshot-format", "webp"), ("screenshot-png-compression", "9")]) else { return };
        let before = values(&mpv);
        {
            let _o = Options::set(&mpv, &HDR).unwrap();
            assert_eq!(values(&mpv), ["png", "yes", "yes", "3", "no"]);
        }
        assert_eq!(values(&mpv), before);
        assert_eq!(before[0], "webp");
        // One that does not exist: those before it come back too.
        assert!(Options::set(&mpv, &[("screenshot-format", "png"), ("no-such-option", "1")]).is_err());
        assert_eq!(values(&mpv), before);
        // Nothing plays: an error, no file, and the options as they were.
        let d = dir("nothing");
        assert!(write_with(&d, "a.png", |part| save(&mpv, Mode::Video, true, part)).is_err());
        assert!(files(&d).is_empty());
        assert_eq!(values(&mpv), before);
        assert!(grab(&mpv, Mode::Video).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
