//! What comes out of a real mpv, as numbers: the sound goes into a file instead of a device.

use std::cell::RefCell;
use std::f64::consts::TAU;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use mpv::Node;
use serde_json::{Value, json};

use super::sound_filters::{LABEL, NoFilter};
use super::*;
use crate::video::stage::{core, tell, until};

const RATE: usize = 48_000;

/// A folder that goes with the test.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("essefin-sound-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    /// A file with sound: `at` says what a channel has at a time.
    fn wav(&self, name: &str, secs: f64, channels: u16, at: impl Fn(u16, f64) -> f64) -> String {
        let frames = (secs * RATE as f64) as usize;
        let mut data = Vec::with_capacity(frames * channels as usize * 2);
        for frame in 0..frames {
            for channel in 0..channels {
                data.extend(((at(channel, frame as f64 / RATE as f64) * 32767.0) as i16).to_le_bytes());
            }
        }
        // Six channels are front left, front right, centre, bass, back left, back right.
        let mask: u32 = if channels == 6 { 0x3f } else { (1 << channels) - 1 };
        let mut file = Vec::new();
        file.extend(b"RIFF");
        file.extend((60 + data.len() as u32).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend(40u32.to_le_bytes());
        file.extend(0xfffeu16.to_le_bytes());
        file.extend(channels.to_le_bytes());
        file.extend((RATE as u32).to_le_bytes());
        file.extend((RATE as u32 * u32::from(channels) * 2).to_le_bytes());
        file.extend((channels * 2).to_le_bytes());
        file.extend([16u16, 22, 16].map(u16::to_le_bytes).concat());
        file.extend(mask.to_le_bytes());
        file.extend([1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]);
        file.extend(b"data");
        file.extend((data.len() as u32).to_le_bytes());
        file.extend(data);
        let path = self.0.join(name);
        std::fs::write(&path, file).unwrap();
        path.to_string_lossy().into_owned()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn db(level: f64) -> f64 {
    10f64.powf(level / 20.0)
}

fn tone(hz: f64, level: f64, at: f64) -> f64 {
    db(level) * (TAU * hz * at).sin()
}

/// The settings of the section "audio"; all others are as nobody set them.
fn settings(list: &[(&'static str, Value)]) -> impl Fn(&str, &str) -> Value + use<> {
    let list = list.to_vec();
    move |section, key| list.iter().find(|(k, _)| section == "audio" && *k == key).map(|(_, v)| v.clone()).unwrap_or_default()
}

/// Plays a file to its end, into another one.
async fn played(folder: &Folder, file: &str, more: (&str, &str), list: &[(&'static str, Value)]) -> PathBuf {
    let out = folder.0.join("out.raw");
    let options = [("vo", "null"), ("ao", "pcm"), ("ao-pcm-waveheader", "no"), ("ao-pcm-file", out.to_str().unwrap()), more];
    let options = options.map(|(k, v)| (k.to_owned(), v.to_owned())).to_vec();
    let core = Core::new("test", Start { options, ..Default::default() }).unwrap();
    let mut all = list.to_vec();
    all.push(("channels", json!("auto")));
    core.apply_settings(&settings(&all), None);
    let over = Rc::new(RefCell::new(false));
    let o = over.clone();
    core.subscribe(move |ev| *o.borrow_mut() |= matches!(ev, CoreEvent::Ended(_)));
    core.load(file, LoadOptions { autoplay: true, ..Default::default() }).unwrap();
    until("the end", || *over.borrow()).await;
    core.quit().await;
    out
}

/// What came out, channel by channel.
async fn heard(folder: &Folder, file: &str, channels: usize, list: &[(&'static str, Value)]) -> Vec<Vec<f64>> {
    read(&played(folder, file, ("audio-format", "float"), list).await, channels)
}

/// The same sound as AC3, taken out of what mpv's encoder makes for a receiver: packets of one
/// length, with the number of bits after three other words, and every two bytes the other way round.
async fn ac3(folder: &Folder, file: &str) -> String {
    let sent = std::fs::read(played(folder, file, ("af", "lavcac3enc"), &[]).await).unwrap();
    let mut all = Vec::new();
    for packet in sent.as_chunks::<6144>().0 {
        let bytes = usize::from(u16::from_le_bytes([packet[6], packet[7]])) / 8;
        all.extend(packet[8..8 + bytes].as_chunks::<2>().0.iter().flat_map(|b| [b[1], b[0]]));
    }
    let path = folder.0.join("film.ac3");
    std::fs::write(&path, all).unwrap();
    path.to_string_lossy().into_owned()
}

fn read(file: &Path, channels: usize) -> Vec<Vec<f64>> {
    let bytes = std::fs::read(file).unwrap();
    let all: Vec<f64> = bytes.as_chunks::<4>().0.iter().map(|b| f64::from(f32::from_le_bytes(*b))).collect();
    (0..channels).map(|c| all.iter().skip(c).step_by(channels).copied().collect()).collect()
}

/// How loud a part is, in dB, as a tone of this height: 0 reaches full scale.
fn level(sound: &[f64], from: f64, to: f64) -> f64 {
    let part = &sound[(from * RATE as f64) as usize..(to * RATE as f64) as usize];
    10.0 * (part.iter().map(|s| s * s).sum::<f64>() / part.len() as f64 * 2.0).log10()
}

fn labels(core: &Core) -> Vec<String> {
    let list = core.mpv().get_property("af").unwrap();
    list.as_array().unwrap().iter().map(|f| f.get("label").and_then(Node::as_str).unwrap_or("-").to_owned()).collect()
}

fn graph_of(core: &Core) -> String {
    let list = core.mpv().get_property("af").unwrap();
    let ours = list.as_array().unwrap().iter().find(|f| f.get("label").and_then(Node::as_str) == Some(LABEL)).cloned();
    ours.and_then(|f| f.get("params")?.get("graph")?.as_str().map(str::to_owned)).unwrap_or_default()
}

#[test]
fn voices_stand_out_by_what_the_rest_goes_down() {
    tell(async || {
        let folder = Folder::new("voices");
        let six = folder.wav("six.wav", 1.5, 6, |channel, at| tone(300.0 + 100.0 * f64::from(channel), -6.0, at));
        for (voices, rest) in [("mixed", 0.0), ("clear", -3.0), ("clearer", -6.0)] {
            let out = heard(&folder, &six, 6, &[("voices", json!(voices))]).await;
            for (channel, sound) in out.iter().enumerate() {
                let (is, wanted) = (level(sound, 0.5, 1.4), if channel == 2 { -6.0 } else { -6.0 + rest });
                assert!((is - wanted).abs() < 0.1, "{voices}, channel {channel}: {is} dB");
            }
        }
        // In stereo only what is between 1 and 4 kHz stays as loud as it was.
        for (hz, least, most) in [(150.0, -10.1, -9.7), (2000.0, -6.1, -5.9)] {
            let two = folder.wav("two.wav", 1.5, 2, |_, at| tone(hz, -6.0, at));
            let out = heard(&folder, &two, 2, &[("voices", json!("clearer"))]).await;
            let is = level(&out[0], 0.5, 1.4);
            assert!((least..most).contains(&is), "{hz} Hz: {is} dB");
        }
    });
}

#[test]
fn at_night_loud_and_quiet_are_closer_together() {
    tell(async || {
        let folder = Folder::new("night");
        // Somebody whispers, and then something explodes.
        let file = folder.wav("film.wav", 4.0, 2, |_, at| tone(400.0, if at < 2.0 { -40.0 } else { -1.0 }, at));
        let mut before = 40.0;
        for (night, apart) in [("off", 39.0), ("light", 24.0), ("strong", 15.0)] {
            let out = heard(&folder, &file, 2, &[("night", json!(night))]).await;
            let (quiet, loud) = (level(&out[0], 1.0, 1.9), level(&out[0], 3.0, 3.9));
            assert!((loud - quiet - apart).abs() < 2.5, "{night}: {quiet} and {loud} dB");
            assert!(loud - quiet < before);
            before = loud - quiet;
            if night == "off" {
                continue;
            }
            assert!(quiet > -37.0 && loud < -8.0, "{night}: {quiet} and {loud} dB");
            // The explosion begins before the compressor knows of it.
            let most = out.iter().flatten().fold(0f64, |most, s| most.max(s.abs()));
            assert!(most <= db(-1.0) + 1e-3, "{night}: {most}");
        }
    });
}

#[test]
fn there_is_one_filter_of_the_program_and_the_users_stay() {
    tell(async || {
        let folder = Folder::new("list");
        let (two, six) = (folder.wav("two.wav", 15.0, 2, |_, _| 0.0), folder.wav("six.wav", 15.0, 6, |_, _| 0.0));
        let core = core();
        let set = |night: &str, voices: &str| core.apply_settings(&settings(&[("night", json!(night)), ("voices", json!(voices))]), None);
        let none = settings(&[]);
        core.set_user_options(&none, vec![("af-append".into(), "@mine:lavfi=[volume=1]".into())]);
        assert_eq!(labels(&core), ["mine"]);
        core.load(&two, LoadOptions { autoplay: true, ..Default::default() }).unwrap();
        until("the sound", || core.has_restarted()).await;
        assert_eq!(core.inner.borrow().audio_layout, "stereo");
        assert_eq!(labels(&core), ["mine"], "nobody chose anything");

        set("light", "mixed");
        set("strong", "mixed");
        assert_eq!(labels(&core), [LABEL, "mine"]);
        let strong = graph_of(&core);
        set("off", "mixed");
        assert_eq!(labels(&core), ["mine"]);
        set("strong", "mixed");
        assert_eq!((labels(&core), graph_of(&core)), (vec![LABEL.to_owned(), "mine".into()], strong));

        // The next file has a channel for the voices.
        set("off", "clear");
        assert!(graph_of(&core).starts_with("volume="), "{}", graph_of(&core));
        core.load(&six, LoadOptions { autoplay: true, ..Default::default() }).unwrap();
        until("the other layout", || graph_of(&core).starts_with("pan=5.1|")).await;
        assert_eq!(labels(&core), [LABEL, "mine"]);

        // The player is reset, and the user writes another mpv.conf.
        let clear = settings(&[("voices", json!("clear"))]);
        core.rebuild_sound(&clear);
        assert_eq!(labels(&core), [LABEL, "mine"]);
        core.set_user_options(&clear, vec![("af".into(), "@other:lavfi=[volume=1]".into())]);
        assert_eq!(labels(&core), [LABEL, "other"]);
        core.set_user_options(&clear, Vec::new());
        assert_eq!(labels(&core), [LABEL]);
        core.set_user_options(&clear, vec![("af-clr".into(), "yes".into())]);
        assert_eq!(labels(&core), [LABEL]);

        // A song sounds as it was made.
        core.load(&two, LoadOptions { autoplay: true, is_music: true, ..Default::default() }).unwrap();
        until("a song without", || labels(&core).is_empty()).await;
        core.load(&two, LoadOptions { autoplay: true, ..Default::default() }).unwrap();
        until("a video with it", || labels(&core) == [LABEL]).await;
        assert_eq!(core.no_sound_filter(), None);
    });
}

#[test]
fn a_filter_is_there_from_the_first_moment_of_a_file() {
    tell(async || {
        let folder = Folder::new("first");
        let file = folder.wav("film.wav", 15.0, 2, |_, _| 0.0);
        let core = core();
        core.apply_settings(&settings(&[("night", json!("light"))]), None);
        assert_eq!(labels(&core), [LABEL], "before anything plays");
        let seen: Rc<RefCell<Vec<usize>>> = Rc::default();
        let (s, mpv) = (seen.clone(), core.mpv().clone());
        core.subscribe(move |ev| {
            if matches!(ev, CoreEvent::FileLoaded) {
                s.borrow_mut().push(mpv.get_property("af").unwrap().as_array().unwrap().len());
            }
        });
        core.load(&file, LoadOptions { autoplay: true, ..Default::default() }).unwrap();
        until("the file", || !seen.borrow().is_empty()).await;
        assert_eq!(*seen.borrow(), [1]);
    });
}

#[test]
fn sound_that_is_passed_through_has_no_filter() {
    tell(async || {
        let passed = Inner {
            sound_wanted: sound_filters::Wanted { night: sound_filters::Night::Light, eq: [3.0; 10], mono: true, balance: 0.5, ..Default::default() },
            audio_format: "spdif-ac3".into(),
            audio_layout: "5.1".into(),
            ..Default::default()
        };
        assert_eq!((passed.no_sound_filter(), passed.sound_filter_now()), (Some(NoFilter::PassedThrough), String::new()));
        let decoded = Inner { audio_format: "floatp".into(), ..passed };
        assert_ne!(decoded.sound_filter_now(), "");
        let refused = Inner { sound_refused: "x".into(), ..decoded };
        assert_eq!((refused.no_sound_filter(), refused.sound_filter_now()), (Some(NoFilter::Missing), String::new()));
    });
}

#[test]
fn passed_through_sound_never_meets_the_filter() {
    tell(async || {
        let folder = Folder::new("passed");
        let film = ac3(&folder, &folder.wav("six.wav", 15.0, 6, |_, _| 0.0)).await;
        let core = core();
        let set = |passed: bool| {
            core.apply_settings(&settings(&[("night", json!("light")), ("devicetype", json!("hdmi")), ("passthrough.ac3", json!(passed))]), None);
        };
        set(true);
        let seen: Rc<RefCell<Vec<usize>>> = Rc::default();
        let (s, mpv) = (seen.clone(), core.mpv().clone());
        core.subscribe(move |ev| {
            if matches!(ev, CoreEvent::FileLoaded) {
                s.borrow_mut().push(mpv.get_property("af").unwrap().as_array().unwrap().len());
            }
        });
        core.load(&film, LoadOptions { autoplay: true, ..Default::default() }).unwrap();
        until("the film", || core.has_restarted()).await;
        assert_eq!(*seen.borrow(), [0], "it would fail, and the first sound with it");
        assert_eq!(core.no_sound_filter(), Some(NoFilter::PassedThrough));
        // The setting is changed while it plays, and nobody seeks.
        set(false);
        until("the filter", || labels(&core) == [LABEL]).await;
        assert_eq!(core.no_sound_filter(), None);
        set(true);
        until("none again", || labels(&core).is_empty()).await;
        assert_eq!(core.no_sound_filter(), Some(NoFilter::PassedThrough));
    });
}

/// The sound output stays as it is: mpv tells nothing of the other layout by itself.
#[test]
fn another_track_of_the_film_gets_its_own_filter() {
    tell(async || {
        let folder = Folder::new("tracks");
        let (two, six) = (folder.wav("two.wav", 15.0, 2, |_, _| 0.0), folder.wav("six.wav", 15.0, 6, |_, _| 0.0));
        let core = core();
        core.apply_settings(&settings(&[("voices", json!("clear"))]), None);
        // Two files that play as one, with a track of each.
        let both = format!("edl://!no_clip;{two};!new_stream;{six}");
        core.load(&both, LoadOptions { autoplay: true, ..Default::default() }).unwrap();
        until("the film", || core.has_restarted()).await;
        assert!(graph_of(&core).starts_with("volume="), "{}", graph_of(&core));
        core.select(TrackKind::Audio, &StreamSelection::Track(2));
        assert!(graph_of(&core).starts_with("pan=5.1|"), "{}", graph_of(&core));
        core.select(TrackKind::Audio, &StreamSelection::Track(1));
        assert!(graph_of(&core).starts_with("volume="), "{}", graph_of(&core));
        // And what the file says wrongly is put right once it plays.
        core.inner.borrow_mut().audio_layout = "7.1".into();
        core.seek(5.0);
        until("the layout", || core.inner.borrow().audio_layout == "stereo").await;
    });
}

/// Each setting does to real sound what it says, and mpv takes all of them together.
#[test]
fn the_equaliser_raises_what_it_says() {
    tell(async || {
        let folder = Folder::new("eq");
        let mut curve = [0.0; 10];
        (curve[0], curve[5]) = (6.0, -6.0);
        let eq = [("eq_on", json!(true)), ("eq", json!(curve))];
        for channels in [2, 6] {
            let low = |channel| channel == 0;
            let file = folder.wav("film.wav", 1.5, channels, |channel, at| tone(if low(channel) { 31.0 } else { 1000.0 }, -12.0, at));
            let out = heard(&folder, &file, channels.into(), &eq).await;
            for (channel, sound) in out.iter().enumerate() {
                let (is, wanted) = (level(sound, 0.5, 1.4), if low(channel as u16) { -6.0 } else { -18.0 });
                assert!((is - wanted).abs() < 0.2, "{channels} channels, {channel}: {is} dB");
            }
        }
        // What would go beyond full scale is held.
        let loud = folder.wav("loud.wav", 1.5, 2, |_, at| tone(31.0, -1.0, at));
        let out = heard(&folder, &loud, 2, &eq).await;
        let most = out.iter().flatten().fold(0f64, |most, s| most.max(s.abs()));
        assert!(most <= db(-1.0) + 1e-3 && level(&out[0], 0.5, 1.4) > -2.0, "{most}");
        // Held and not cut off: a tone has 1.41 here, and one without its tops less than 1.25.
        let crest = most / (out[0][24_000..67_200].iter().map(|s| s * s).sum::<f64>() / 43_200.0).sqrt();
        assert!(crest > 1.3, "{crest}");
    });
}

#[test]
fn mono_and_balance_are_as_loud_as_they_should_be() {
    tell(async || {
        let folder = Folder::new("sides");
        let mono = ("mono", json!(true));
        // Another tone in each channel: the levels add up as the powers do.
        let two = folder.wav("two.wav", 1.5, 2, |channel, at| tone(300.0 + 100.0 * f64::from(channel), -6.0, at));
        let out = heard(&folder, &two, 2, std::slice::from_ref(&mono)).await;
        assert!(out[0].iter().zip(&out[1]).all(|(l, r)| (l - r).abs() < 1e-6), "both sides are the same");
        assert!((level(&out[0], 0.5, 1.4) + 9.0).abs() < 0.1, "{} dB", level(&out[0], 0.5, 1.4));
        for (balance, left, right) in [(0.5, -12.0, -6.0), (-0.5, -6.0, -12.0), (-1.0, -6.0, f64::NEG_INFINITY)] {
            let out = heard(&folder, &two, 2, &[("balance", json!(balance))]).await;
            let is = [level(&out[0], 0.5, 1.4), level(&out[1], 0.5, 1.4)];
            assert!((is[0] - left).abs() < 0.1 && (is[1] == right || (is[1] - right).abs() < 0.1), "{balance}: {is:?} dB");
        }
        // Surround and mono sound for two speakers: the side that stays is as loud as without it.
        let stereo = ("channels", json!("2.0"));
        for (name, channels) in [("one.wav", 1), ("six.wav", 6)] {
            for normalize in [true, false] {
                let file = folder.wav(name, 1.5, channels, |channel, at| tone(300.0 + 100.0 * f64::from(channel), -18.0, at));
                let set = [stereo.clone(), ("normalize", json!(normalize))];
                let plain = heard(&folder, &file, 2, &set).await;
                let [a, b] = &set;
                let out = heard(&folder, &file, 2, &[a.clone(), b.clone(), ("balance", json!(-0.5))]).await;
                let of = |sound: &[Vec<f64>], side: usize| level(&sound[side], 0.5, 1.4);
                assert!((of(&out, 0) - of(&plain, 0)).abs() < 0.1 && (of(&out, 1) - of(&plain, 1) + 6.0).abs() < 0.1, "{name}: {} and {}, {} and {}", of(&plain, 0), of(&plain, 1), of(&out, 0), of(&out, 1));
            }
        }
        // All of them at once, also for sound that is too slow for the highest band.
        let all = [mono, ("balance", json!(0.5)), ("night", json!("strong")), ("voices", json!("clearer")), ("eq_on", json!(true)), ("eq", json!([12, 12, 12, 12, 12, 12, 12, 12, 12, 12]))];
        for (rate, file) in [(48_000, "six.wav"), (44_100, "music.wav"), (22_050, "slow.wav")] {
            let path = folder.0.join(file);
            if rate != 48_000 {
                // (The same bytes, played slower.)
                let mut bytes = std::fs::read(folder.0.join("two.wav")).unwrap();
                bytes[24..28].copy_from_slice(&(rate as u32).to_le_bytes());
                bytes[28..32].copy_from_slice(&(rate as u32 * 4).to_le_bytes());
                std::fs::write(&path, bytes).unwrap();
            }
            let out = heard(&folder, path.to_str().unwrap(), 2, &all).await;
            let most = |side: usize| out[side].iter().fold(0f64, |most, s| most.max(s.abs()));
            assert!(most(1) > 0.1 && most(1) <= db(-1.0) + 1e-3, "{file}: {}", most(1));
            assert!((most(0) / most(1) - 0.5).abs() < 0.01, "{file}: {} and {}", most(0), most(1));
        }
    });
}

#[test]
fn a_slider_that_moves_gives_one_new_filter_when_it_rests() {
    tell(async || {
        let folder = Folder::new("slides");
        let file = folder.wav("film.wav", 15.0, 2, |_, _| 0.0);
        let core = core();
        let set = |gain: f64| core.apply_settings(&settings(&[("eq_on", json!(true)), ("eq", json!([gain, 0, 0, 0, 0, 0, 0, 0, 0, 0]))]), None);
        core.load(&file, LoadOptions { autoplay: true, ..Default::default() }).unwrap();
        until("the sound", || core.has_restarted()).await;
        set(1.0);
        let first = graph_of(&core);
        assert!(first.contains(":g=1.0"), "the first step is there at once: {first}");
        for step in 2..=9 {
            set(f64::from(step));
        }
        assert_eq!(graph_of(&core), first);
        until("the last one", || graph_of(&core).contains(":g=9.0")).await;
        // Another choice does not wait for it.
        set(5.0);
        core.apply_settings(&settings(&[("night", json!("light"))]), None);
        assert!(graph_of(&core).starts_with("acompressor="), "{}", graph_of(&core));
        tokio::time::sleep(2 * SLIDER_RESTS).await;
        assert!(graph_of(&core).starts_with("acompressor="), "{}", graph_of(&core));
    });
}

#[test]
fn the_pitch_is_kept_unless_somebody_wants_otherwise() {
    tell(async || {
        let core = core();
        let kept = || core.mpv().get_bool("audio-pitch-correction").unwrap();
        core.apply_settings(&settings(&[]), None);
        assert!(kept());
        let off = settings(&[("keep_pitch", json!(false))]);
        core.apply_settings(&off, None);
        assert!(!kept());
        // The user's own line comes first.
        core.set_user_options(&off, vec![("audio-pitch-correction".into(), "yes".into())]);
        assert!(kept());
        core.set_user_options(&off, Vec::new());
        assert!(!kept());
    });
}
