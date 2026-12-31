//! Hears a video for the match of its subtitles: a second libmpv handle, a new one for each piece,
//! decodes its sound into a raw file as fast as the source gives it, and `subtitle_files::voice`
//! finds where somebody speaks. The handle that plays is never touched, and nothing is heard.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use jellyfin_api::Client;
use subtitle_files::align::Heard;
use subtitle_files::voice::{SAMPLES, voice};

use crate::video::core::config::Opts;

/// The last part of the device id: the server keeps these requests apart from the player's.
const DEVICE: &str = "-timing";
/// Longer than any film; more is no video of a server.
const MOST_SECS: u64 = 8 * 3600;

#[derive(Clone)]
pub enum Source {
    /// `tls`: how mpv reaches it.
    Server { client: Client, item: String, source: Option<String>, tls: Opts },
    File(PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HearError {
    Stopped,
    /// The server refuses, the file is gone, there is no sound.
    NoAudio,
}

/// What another thread sees and says while [`hear`] runs.
#[derive(Debug, Default)]
pub struct Progress {
    pub stop: AtomicBool,
    /// Milliseconds of the video that were decoded.
    pub heard: AtomicU64,
}

/// The folder of the raw files. What an ended run left there goes away.
pub fn clean(dir: &Path) {
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if f.path().extension().is_some_and(|e| e == "pcm") {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

/// The address of the sound from `from` on. The server names what it makes after `session` and
/// not after the start, and ends by it: each piece has its own.
fn address(client: &Client, item: &str, source: Option<&str>, session: &str, from: f64) -> String {
    let mut query = vec![
        ("deviceId", client.device().device_id + DEVICE),
        ("playSessionId", session.to_owned()),
        ("audioCodec", "opus".to_owned()),
        ("audioChannels", "1".to_owned()),
        ("audioBitRate", "32000".to_owned()),
        ("allowAudioStreamCopy", "false".to_owned()),
        ("startTimeTicks", ((from * 1e7).round() as i64).to_string()),
    ];
    if let Some(s) = source {
        query.push(("mediaSourceId", s.to_owned()));
    }
    client.url(&format!("/Audio/{item}/stream.ogg"), &query)
}

/// The server stops making it.
fn end_on_server(client: &Client, session: &str) {
    let device = client.device().device_id + DEVICE;
    let url = client.url("/Videos/ActiveEncodings", &[("deviceId", device), ("playSessionId", session.to_owned())]);
    let request = client.http().delete(url).header("Authorization", client.auth_header());
    crate::runtime::handle().spawn(async move {
        if let Err(e) = request.send().await {
            log::debug!("timing: end of a piece: {e}");
        }
    });
}

/// Decodes the sound from `from` seconds on, `len` seconds of it or all, and finds the voices.
/// Takes a while: on a thread of its own. `dir` is the folder of [`clean`].
pub fn hear(src: &Source, from: f64, len: Option<f64>, dir: &Path, progress: &Progress) -> Result<Heard, HearError> {
    slow_down();
    progress.heard.store(0, Ordering::Relaxed);
    if progress.stop.load(Ordering::Relaxed) {
        return Err(HearError::Stopped);
    }
    let file = dir.join(format!("{}.pcm", uuid::Uuid::new_v4().simple()));
    let done = std::fs::create_dir_all(dir).map_err(|e| e.to_string()).and_then(|()| {
        match src {
            Source::File(path) => decode(&path.to_string_lossy(), None, &[], Some(from), len, &file, progress),
            Source::Server { client, item, source, tls } => {
                let session = uuid::Uuid::new_v4().simple().to_string();
                let url = address(client, item, source.as_deref(), &session, from);
                let done = decode(&url, client.token(), tls, None, len, &file, progress);
                end_on_server(client, &session);
                done
            }
        }
        .map_err(|e| e.to_string())
    });
    let data = std::fs::read(&file).unwrap_or_default();
    let _ = std::fs::remove_file(&file);
    if progress.stop.load(Ordering::Relaxed) {
        return Err(HearError::Stopped);
    }
    if let Err(e) = done {
        log::info!("timing: the sound of the video: {e}");
        return Err(HearError::NoAudio);
    }
    // (Less than a second of sound is none.)
    if data.len() < SAMPLES * 2 {
        return Err(HearError::NoAudio);
    }
    let samples: Vec<i16> = data.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect();
    Ok(Heard { from, voice: voice(&samples) })
}

/// mpv writes the samples of `what` into `file`.
fn decode(what: &str, token: Option<String>, tls: &[(String, String)], start: Option<f64>, len: Option<f64>, file: &Path, progress: &Progress) -> Result<(), String> {
    let e = |e: mpv::Error| e.to_string();
    let m = mpv::Mpv::create().map_err(e)?;
    for (k, v) in [
        ("config", "no"),
        ("vid", "no"),
        ("sid", "no"),
        ("sub-auto", "no"),
        ("audio-file-auto", "no"),
        ("audio-display", "no"),
        ("ytdl", "no"),
        ("load-scripts", "no"),
        ("terminal", "no"),
        ("input-default-bindings", "no"),
        ("idle", "yes"),
        ("cache", "no"),
        ("ad-lavc-threads", "1"),
        ("audio-samplerate", "8000"),
        ("audio-channels", "mono"),
        ("audio-format", "s16"),
        // Written as fast as it is decoded: this output has no clock.
        ("ao", "pcm"),
        ("ao-pcm-waveheader", "no"),
        ("network-timeout", "30"),
    ] {
        m.set_option(k, v).map_err(e)?;
    }
    for (k, v) in tls {
        m.set_option(k, v).map_err(e)?;
    }
    m.set_option("ao-pcm-file", &file.to_string_lossy()).map_err(e)?;
    if let Some(t) = token {
        // (mpv takes the list apart at commas: the whole header would not arrive.)
        m.set_option("http-header-fields", &format!("Authorization: MediaBrowser Token=\"{t}\"")).map_err(e)?;
    }
    if let Some(s) = start {
        m.set_option("start", &format!("{s:.3}")).map_err(e)?;
        m.set_option("hr-seek", "yes").map_err(e)?;
    }
    m.set_option("length", &format!("{:.3}", len.unwrap_or(MOST_SECS as f64))).map_err(e)?;
    m.initialize().map_err(e)?;
    m.command(&["loadfile", what, "replace"]).map_err(e)?;
    loop {
        match m.wait_event(0.1) {
            Some(mpv::Event::EndFile { reason: mpv::EndFileReason::Eof, .. }) => return Ok(()),
            Some(mpv::Event::EndFile { reason: mpv::EndFileReason::Error(n), .. }) => return Err(format!("mpv says {n}")),
            Some(mpv::Event::EndFile { .. } | mpv::Event::Shutdown) => return Err("ended".into()),
            _ => {}
        }
        if progress.stop.load(Ordering::Relaxed) {
            return Err("stopped".into());
        }
        let bytes = std::fs::metadata(file).map_or(0, |m| m.len());
        progress.heard.store(bytes * 1000 / (SAMPLES as u64 * 2), Ordering::Relaxed);
    }
    // The handle goes here: mpv ends and closes the file.
}

/// This thread gives way to everything else.
fn slow_down() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
        // SAFETY: the pseudo handle of this thread is always good.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
    }
}

#[cfg(test)]
mod tests {
    use subtitle_files::align::{Outcome, Span, by_all, by_pieces, pieces};

    use super::*;

    const RATE: usize = 48_000;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("essefin-listen-{name}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn client(at: std::net::SocketAddr) -> Client {
        let c = Client::new(jellyfin_api::DeviceInfo { client: "esseFiN".into(), device: "PC, one".into(), device_id: "dev".into(), version: "1".into() }).unwrap();
        c.set_base_url(format!("http://{at}").parse().unwrap());
        c.set_token(Some(fake_server::TOKEN.into()));
        c
    }

    /// Stereo at 48 kHz: silence with a click at each of these times.
    fn wav(secs: f64, clicks: &[f64]) -> Vec<u8> {
        let mut samples = vec![0i16; (secs * RATE as f64) as usize * 2];
        for c in clicks {
            let at = (c * RATE as f64) as usize * 2;
            for (i, s) in samples[at..at + RATE / 50].iter_mut().enumerate() {
                *s = if i / 48 % 2 == 0 { 20_000 } else { -20_000 };
            }
        }
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut out = b"RIFF".to_vec();
        out.extend((36 + data.len() as u32).to_le_bytes());
        out.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
        out.extend((RATE as u32).to_le_bytes());
        out.extend((RATE as u32 * 4).to_le_bytes());
        out.extend(b"\x04\0\x10\0data");
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }

    #[test]
    fn every_piece_is_a_session_of_its_own() {
        let c = client(([127, 0, 0, 1], 8096).into());
        let url = address(&c, "abc", Some("src"), "one", 12.5);
        assert!(url.starts_with("http://127.0.0.1:8096/Audio/abc/stream.ogg?"), "{url}");
        for part in ["deviceId=dev-timing", "playSessionId=one", "startTimeTicks=125000000", "mediaSourceId=src", "allowAudioStreamCopy=false"] {
            assert!(url.contains(part), "{part} in {url}");
        }
        assert!(!url.contains(fake_server::TOKEN), "the token stays out of the address");
        assert!(!address(&c, "abc", None, "one", 0.0).contains("mediaSourceId"));
    }

    #[test]
    fn what_was_left_behind_goes_away() {
        let dir = folder("clean");
        std::fs::write(dir.join("a.pcm"), b"x").unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        clean(&dir);
        clean(&dir.join("not there"));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn no_mpv() -> bool {
        mpv::Mpv::create().inspect_err(|e| eprintln!("skipped, there is no libmpv: {e}")).is_err()
    }

    #[test]
    fn a_click_is_heard_at_its_time() {
        if no_mpv() {
            return;
        }
        let dir = folder("click");
        let clip = dir.join("clip.wav");
        std::fs::write(&clip, wav(90.0, &[2.0, 50.0, 70.0])).unwrap();
        // The raw samples: `voice` works in steps of 20 ms.
        let first = |start: f64, len: Option<f64>| {
            let out = dir.join("out.pcm");
            decode(&clip.to_string_lossy(), None, &[], Some(start), len, &out, &Progress::default()).unwrap();
            let data = std::fs::read(&out).unwrap();
            let loud = data.as_chunks::<2>().0.iter().position(|b| i16::from_le_bytes(*b).abs() > 5_000).unwrap();
            (start + loud as f64 / SAMPLES as f64, data.len() as f64 / 2.0 / SAMPLES as f64)
        };
        for (start, len, click, secs) in [(0.0, None, 2.0, 90.0), (40.0, Some(20.0), 50.0, 20.0), (60.5, None, 70.0, 29.5)] {
            let (at, long) = first(start, len);
            assert!((at - click).abs() < 0.02, "from {start}: {at}");
            assert!((long - secs).abs() < 0.1, "from {start}: {long} s");
        }
        let heard = hear(&Source::File(clip.clone()), 0.0, Some(30.0), &dir, &Progress::default()).unwrap();
        assert!((heard.voice.len() as i64 - 1500).abs() <= 5, "{}", heard.voice.len());
        assert_eq!(hear(&Source::File(dir.join("none.mkv")), 0.0, None, &dir, &Progress::default()), Err(HearError::NoAudio));
        let stopped = Progress::default();
        stopped.stop.store(true, Ordering::Relaxed);
        assert_eq!(hear(&Source::File(clip), 0.0, None, &dir, &stopped), Err(HearError::Stopped));
        assert!(!std::fs::read_dir(&dir).unwrap().flatten().any(|f| f.path().extension().is_some_and(|e| e == "pcm") && f.file_name() != "out.pcm"), "raw files are left");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Made-up speech over the network, from the request to the answer.
    #[test]
    fn subtitles_find_their_place_in_the_sound_of_a_server() {
        if no_mpv() {
            return;
        }
        let fake = crate::runtime::handle().block_on(fake_server::start(0));
        let item = &format!("{:032x}", 100);
        let speech = fake.speech(item);
        let length = speech.last().unwrap().1 + 4.0;
        let dir = folder("server");
        let src = Source::Server { client: client(fake.addr), item: item.clone(), source: None, tls: Vec::new() };
        let moved = |by: f64| speech.iter().filter(|l| l.0 + by > 0.0).map(|l| Span { start: l.0 + by, end: l.1 + by }).collect::<Vec<_>>();
        let heard: Vec<Heard> = pieces(length).into_iter().map(|from| hear(&src, from, Some(60.0), &dir, &Progress::default()).unwrap()).collect();
        assert_eq!(heard.len(), 8);
        let Outcome::Fit(f) = by_pieces(&moved(-2.4), &heard, 6) else { panic!("{:?}", by_pieces(&moved(-2.4), &heard, 6)) };
        assert!((f.single().unwrap() - 2.4).abs() < 0.12, "{f:?}");
        assert_eq!(by_pieces(&moved(0.0), &heard, 6), Outcome::InTime);
        // Two cuts need all of it.
        let all = hear(&src, 0.0, None, &dir, &Progress::default()).unwrap();
        let (a, b) = (length / 3.0, length * 2.0 / 3.0);
        let cut: Vec<Span> = speech.iter().map(|l| if l.0 < a { 0.0 } else if l.0 < b { 12.0 } else { 27.5 }).zip(&speech).map(|(by, l)| Span { start: l.0 + by, end: l.1 + by }).collect();
        let Outcome::Fit(f) = by_all(&cut, &all, 0.65) else { panic!("{:?}", by_all(&cut, &all, 0.65)) };
        assert_eq!(f.parts.len(), 3);
        for (part, by) in f.parts.iter().zip([0.0, -12.0, -27.5]) {
            assert!((part.1 - by).abs() < 0.15, "{part:?}");
        }
        // Another episode: nothing is moved.
        let other: Vec<Span> = fake.speech(&format!("{:032x}", 101)).iter().map(|l| Span { start: l.0, end: l.1 }).collect();
        assert_eq!(by_all(&other, &all, 0.65), Outcome::Unsure);
        // Each piece had its session, the header arrived whole, and each was ended.
        let seen = fake.seen();
        let of = |path: &str| seen.iter().filter(|r| r.path.contains(path)).collect::<Vec<_>>();
        let sessions: std::collections::HashSet<_> = of("stream.ogg").iter().filter_map(|r| r.query.split('&').find(|p| p.starts_with("playSessionId=")).map(str::to_owned)).collect();
        assert_eq!(sessions.len(), 9);
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert_eq!(fake.seen().iter().filter(|r| r.method == "DELETE" && r.path.contains("ActiveEncodings")).count(), 9);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
