use std::cell::RefCell;
use std::collections::HashSet;

use super::super::panel::tests::{Demo, demo};
use super::super::schedule::{FORWARDED, OPEN_SET, ScheduleInput, TIMING_SET, batch_names};
use super::super::watch::WATCHED;
use super::super::graph::{Path, Step, TickKind};
use super::*;
use media_rules::health::Health;
use serde_json::json;

fn en(k: &str) -> String {
    crate::text::english(k)
}

fn value(rows: &[Fact], key: &str) -> String {
    rows.iter().find(|r| r.label == en(key)).map(|r| r.value.clone()).unwrap_or_default()
}

#[test]
fn ids_of_the_old_pages_open_the_tab_that_took_their_values() {
    for t in Tab::ALL {
        assert_eq!(Tab::from_id(t.id()), t);
    }
    let old = [
        ("overview", Tab::Summary),
        ("video", Tab::Picture),
        ("audio", Tab::Sound),
        ("graphics", Tab::Picture),
        ("timing", Tab::Picture),
        ("network", Tab::Connection),
        ("jellyfin", Tab::Connection),
        ("mpv", Tab::All),
        ("system", Tab::All),
        ("", Tab::Summary),
    ];
    for (id, tab) in old {
        assert_eq!(Tab::from_id(id), tab, "{id}");
    }
}

#[test]
fn stepping_skips_the_picture_of_a_song() {
    let tabs = Tab::visible(true);
    assert_eq!(tabs, [Tab::Summary, Tab::Sound, Tab::Connection, Tab::All]);
    assert_eq!(Tab::Summary.step_in(&tabs, 1), Tab::Sound);
    assert_eq!(Tab::Summary.step_in(&tabs, -1), Tab::All);
    assert_eq!(Tab::All.step_in(&Tab::visible(false), 1), Tab::Summary);
}

#[test]
fn speeds_and_sizes_read_well() {
    for (bps, text) in [(0.0, "0 Mbps"), (9_000.0, "0.1 Mbps"), (640_000.0, "0.6 Mbps"), (999_800.0, "1.0 Mbps"), (7_100_000.0, "7.1 Mbps"), (9_970_000.0, "10 Mbps"), (24_300_000.0, "24 Mbps")] {
        assert_eq!(speed_text(bps), text);
    }
    for (w, h, text) in [(3840, 2160, "4K"), (3840, 1600, "4K"), (1920, 1080, "1080p"), (1920, 804, "1080p"), (1280, 720, "720p"), (640, 480, "480p")] {
        assert_eq!(size_name(w, h), text, "{w}×{h}");
    }
    assert_eq!(size_name(1100, 400), "1100×400");
    for (secs, text) in [(0.2, "0 s"), (73.0, "73 s"), (120.0, "120 s"), (599.0, "599 s"), (900.0, "15 min")] {
        assert_eq!(buffer_secs(secs), text);
    }
    assert_eq!((fps_text(24.0), fps_text(23.976_f32 as f64)), ("24 fps".to_owned(), "23.976 fps".to_owned()));
}

#[test]
fn sound_formats_have_the_names_people_know() {
    let n = |c: &str, p: Option<&str>| sound_name(Some(c), p, &en).unwrap();
    assert_eq!(n("eac3", None), "Dolby Digital Plus");
    assert_eq!(n("eac3", Some("Dolby Digital Plus + Dolby Atmos")), "Dolby Digital Plus Atmos");
    assert_eq!(n("truehd", Some("Dolby TrueHD + Dolby Atmos")), "Dolby TrueHD Atmos");
    assert_eq!(n("dts", Some("DTS-HD MA")), "DTS-HD Master Audio");
    assert_eq!(n("pcm_s24le", None), "Uncompressed");
    assert_eq!(sound_name(None, None, &en), None);
}

#[test]
fn the_card_in_plain_words() {
    let mut d = demo(false);
    let now = Now { states: vec![State::Smooth(None)], speed: Some(21e6), dropped: Some(0), sound_lost: false };
    let rows = d.with_snapshot(|s| card(s, &now, &en));
    assert_eq!(rows.len(), 5);
    assert_eq!(value(&rows, "StatsTabPicture"), "1080p HDR10, 23.976 fps, shown in HDR");
    assert_eq!(value(&rows, "StatsTabSound"), "Dolby Digital Plus 5.1");
    assert_eq!(value(&rows, "StatsBuffer"), "40 s ahead");
    assert_eq!(value(&rows, "StatsFactDropped"), "none");
    assert_eq!(value(&rows, "StatsTabConnection"), "21 Mbps");
    // The headphones have two channels; frames were dropped.
    d.panel.replies.set("audio-out-params", Node::from_json(&json!({"format": "float", "samplerate": 48000, "hr-channels": "stereo"})));
    let rows = d.with_snapshot(|s| card(s, &Now { dropped: Some(38), ..now.clone() }, &en));
    assert_eq!(value(&rows, "StatsTabSound"), "Dolby Digital Plus 5.1, played as stereo");
    assert_eq!(value(&rows, "StatsFactDropped"), "38 frames");
    // What is so now, not what the headline still says.
    let silent = |sound_lost, states| Now { sound_lost, states, ..now.clone() };
    let rows = d.with_snapshot(|s| [silent(true, vec![]), silent(false, vec![State::NoSound])].map(|n| value(&card(s, &n, &en), "StatsTabSound")));
    assert_eq!(rows, ["Dolby Digital Plus 5.1, no output", "Dolby Digital Plus 5.1, played as stereo"]);
    // A receiver decodes the sound: mpv calls what it sends stereo.
    receiver(&mut d);
    let rows = d.with_snapshot(|s| card(s, &now, &en));
    assert_eq!(value(&rows, "StatsTabSound"), "Dolby Digital Plus 5.1, sent to the receiver as it is");
}

/// Dolby Digital Plus 5.1 as it is, packed as mpv does that.
fn receiver(d: &mut Demo) {
    let packed = Node::from_json(&json!({"format": "spdif-eac3", "samplerate": 192000, "hr-channels": "stereo"}));
    d.panel.replies.set("audio-out-params", packed.clone());
    d.panel.replies.set("audio-params", packed);
    let track = json!({"codec": "eac3", "codec-profile": "", "demux-channels": "5.1(side)", "demux-samplerate": 48000});
    d.panel.replies.set("current-tracks/audio", Node::from_json(&track));
}

/// The rate and the channels of the sound, not those of the packing.
#[test]
fn sound_for_a_receiver_has_its_own_rate() {
    let mut d = demo(false);
    receiver(&mut d);
    for known in [true, false] {
        if !known {
            d.app.play.as_mut().unwrap().source.media_streams = None;
        }
        let v = d.with_snapshot(|s| sections(Tab::Sound, s, &|_| false, &en));
        let pair = |key: &str| v[0].pairs.iter().find(|p| p.label == en(key)).map(|p| (p.left.clone(), p.right.clone())).unwrap();
        assert_eq!(pair("StatsSampleRate"), ("48 kHz".into(), "48 kHz".into()));
        assert_eq!(pair("StatsChannels"), ("5.1".into(), "5.1".into()));
    }
}

/// The rows stay when nothing is known: the card does not jump.
#[test]
fn the_rows_stay_while_nothing_is_known() {
    let mut d = demo(false);
    d.panel.replies = Default::default();
    let rows = d.with_snapshot(|s| card(s, &Now::default(), &en));
    assert_eq!(rows.len(), 5);
    assert!(rows.iter().all(|r| r.value == "–"), "{rows:?}");
}

#[test]
fn a_file_of_this_computer_needs_no_connection() {
    let mut d = demo(false);
    d.app.play.as_mut().unwrap().stream.url = "D:/Downloads/film.mkv".into();
    let (rows, how, f) = d.with_snapshot(|s| (card(s, &Now::default(), &en), connection(s, &en), facts(s, Some(21e6), None)));
    assert_eq!(value(&rows, "StatsTabConnection"), en("StatsConnectionLocal"));
    assert_eq!(how[0].rows[0].value, en("StatsArrivesLocal"));
    // The buffer is in the title of its graph.
    assert_eq!((how[0].rows.len(), &how[1].graphs[..]), (1, &[GraphId::Buffer][..]));
    assert_eq!((f.arrival, f.needed, f.measured), (Some(Arrival::Local), None, None));
}

/// What the server says about this playback.
fn session(d: &mut Demo, info: Option<serde_json::Value>) {
    d.app.play.as_mut().unwrap().stream.play_method = PlayMethod::Transcode;
    let mut x = json!({"NowPlayingItem": {"Id": "a"}, "PlayState": {"PlayMethod": "Transcode"}});
    if let Some(i) = info {
        x["TranscodingInfo"] = i;
    }
    d.app.session = Some(serde_json::from_value(x).unwrap());
}

/// An address for a conversion is not one yet: the server may only repackage the file.
#[test]
fn converted_only_when_the_server_says_so() {
    let mut d = demo(false);
    let at = |d: &mut Demo| d.with_snapshot(|s| (arrival(s), needed(s)));
    d.app.play.as_mut().unwrap().stream.play_method = PlayMethod::Transcode;
    d.app.session = None;
    assert_eq!(at(&mut d), (None, None));
    session(&mut d, None);
    assert_eq!(at(&mut d), (None, None));
    let info = |video, audio| json!({"VideoCodec": "h264", "IsVideoDirect": video, "IsAudioDirect": audio, "Bitrate": 8000000});
    session(&mut d, Some(info(true, true)));
    assert_eq!(at(&mut d).0, Some(Arrival::Repackaged));
    for (video, audio) in [(true, false), (false, true), (false, false)] {
        session(&mut d, Some(info(video, audio)));
        assert_eq!(at(&mut d), (Some(Arrival::Converted), Some(8e6)));
    }
}

/// The speed of the conversion is one for the speed of playing.
#[test]
fn conversion_speed_counts_the_speed_of_playing() {
    let mut d = demo(false);
    let speeds = |d: &mut Demo| d.with_snapshot(|s| (now_convert(s), convert_speed(s)));
    let info = |fps: f64, done: f64| Some(json!({"VideoCodec": "h264", "Framerate": fps, "CompletionPercentage": done}));
    let fps = d.with_snapshot(|s| pages::jf_stream(s, MediaStreamType::Video).unwrap().real_frame_rate.unwrap()) as f64;
    session(&mut d, info(fps * 1.5, 40.0));
    for (playing, needed) in [(1.0, 1.5), (2.0, 0.75), (0.5, 3.0)] {
        d.panel.replies.set("speed", Node::Double(playing));
        let (raw, told) = speeds(&mut d);
        assert!((raw.unwrap() - 1.5).abs() < 0.01 && (told.unwrap() - needed).abs() < 0.01, "{playing}: {raw:?} {told:?}");
    }
    // Just begun, or done.
    for (f, done) in [(0.0, 0.0), (3.0, 99.5)] {
        session(&mut d, info(f, done));
        assert_eq!(speeds(&mut d), (None, None));
    }
}

#[test]
fn the_facts_for_the_rules() {
    let mut d = demo(false);
    let f = d.with_snapshot(|s| facts(s, Some(21e6), Some(3.0)));
    assert_eq!(f.arrival, Some(Arrival::Original));
    assert_eq!((f.needed, f.measured), (Some(7_100_000.0), Some(21e6)));
    // (Nothing is converted.)
    assert_eq!((f.convert_speed, f.reason.clone()), (None, None));
    assert_eq!(f.buffer, Some(40.0));
    assert!(f.reading);
    assert_eq!(f.hdr_as_sdr, None);
    assert!((f.gpu_ms.unwrap() - 3.3).abs() < 1e-6);
    // Twice the speed needs twice the data.
    d.panel.replies.set("speed", Node::Double(2.0));
    assert_eq!(d.with_snapshot(|s| facts(s, None, None)).needed, Some(14_200_000.0));
    // The Embedded output cannot show HDR.
    let f = demo(true).with_snapshot(|s| facts(s, None, None));
    assert_eq!(f.hdr_as_sdr, Some(Some(SdrReason::Output)));
    // The first moment: nothing is claimed.
    d.panel.replies = Default::default();
    let f = d.with_snapshot(|s| facts(s, None, None));
    assert_eq!((f.buffer, f.apart_ms.is_some(), f.hdr_as_sdr), (None, true, None));
}

#[test]
fn every_state_has_words() {
    let states = [
        State::NoSound,
        State::Waiting(None),
        State::Waiting(Some((24e6, 11e6))),
        State::ConvertsSlowly { speed: 0.7 },
        State::Dropping { frames: 38, cause: None },
        State::Dropping { frames: 38, cause: Some(DropCause::Decoding { on_processor: true }) },
        State::Dropping { frames: 38, cause: Some(DropCause::Decoding { on_processor: false }) },
        State::Dropping { frames: 38, cause: Some(DropCause::Graphics { needs: 21.0, has: 16.7 }) },
        State::Apart { ms: -84.0 },
        State::BarelyEnough { needed: 24e6, measured: 25e6 },
        State::Starting,
        State::Paused,
        State::Converted { reason: Some("VideoCodecNotSupported".into()) },
        State::Converted { reason: None },
        State::HdrAsSdr(Some(SdrReason::SystemOff)),
        State::OnProcessor,
        State::Smooth(Some(Arrival::Original)),
    ];
    for s in &states {
        let t = state_text(s, Some(Arrival::Original), (true, true), &en);
        assert!(!t.title.is_empty() && !t.title.starts_with("Stats"), "{s:?}: {t:?}");
        assert_eq!(t.text.is_empty(), *s == State::Starting, "{s:?}: {t:?}");
        assert!(!t.text.contains('{') && !t.text.starts_with("Stats"), "{s:?}: {t:?}");
        assert!(t.remedy.as_ref().is_none_or(|(_, button)| !button.is_empty()));
    }
    let t = |i: usize| state_text(&states[i], None, (true, true), &en).text;
    assert_eq!(t(2), "The video needs 24 Mbps, the connection gives 11 Mbps.");
    assert_eq!(t(7), "The graphics card needs 21 ms per frame and has 16.7 ms.");
    assert_eq!(t(8), "The difference is 84 ms.");
    assert_eq!(t(12), "The video format does not suit this device.");
    // The words of the server are for "All data".
    for reason in ["ContainerBitrateExceedsLimit", "AudioCodecNotSupported", "SubtitleCodecNotSupported", "VideoRangeTypeNotSupported", "DirectPlayError", "ContainerNotSupported", "VideoResolutionNotSupported", "SecondaryAudioNotSupported"] {
        let text = reason_text(reason, &en).unwrap();
        assert!(text.ends_with('.') && text != en(reason), "{reason}: {text}");
        for word in ["codec", "bitrate", "container", "stream", "limit"] {
            assert!(!text.to_lowercase().contains(word), "{reason}: {text}");
        }
    }
    // A reason without words is not shown as a code.
    assert_eq!(state_text(&State::Converted { reason: Some("SomethingNew".into()) }, None, (true, true), &en).text, en("StatsStateConvertedText"));
    // No button for what cannot be done.
    let helps = |s: State, may| state_text(&s, None, may, &en).remedy.map(|r| r.0);
    assert_eq!(helps(State::NoSound, (true, false)), Some(Remedy::ResetPlayer));
    assert_eq!(helps(State::NoSound, (false, true)), None);
    assert_eq!(helps(State::Waiting(None), (true, true)), Some(Remedy::LowerQuality));
    assert_eq!(helps(State::Waiting(None), (true, false)), None);
}

#[test]
fn every_entry_has_words() {
    let mut h = Health::default();
    let all = [
        (Happened::SoundLost { back: None }, "Sound output lost"),
        (Happened::SoundLost { back: Some(3.2) }, "Sound output lost, back after 3 s"),
        (Happened::SoundDevice("Headset".into()), "Sound moved to Headset"),
        (Happened::SoundDevice(String::new()), "Sound moved to the standard device"),
        (Happened::Waited { secs: 240.0 }, "Waited 4 min for data"),
        (Happened::Dropped { frames: 14 }, "14 frames dropped"),
        (Happened::TriedAgain, "Tried again after an error"),
        (Happened::PlayerReset, "Player reset"),
        (Happened::OutputFellBack, "Switched to the Embedded video output"),
        (Happened::DecodingFellBack, "The processor took over decoding"),
    ];
    for (what, text) in all {
        h.note(754.0, what);
        assert_eq!(happened_text(h.history().entries().next().unwrap(), &en), ("12:34".to_owned(), text.to_owned()));
    }
}

#[test]
fn the_card_says_what_happened_last() {
    let mut h = Health::default();
    let line = |h: &Health, states: &[State]| card_line(states, h.history().entries().next(), &en);
    assert_eq!(line(&h, &[State::Smooth(None)]), "");
    h.note(10.0, Happened::Dropped { frames: 14 });
    h.note(751.0, Happened::SoundLost { back: Some(3.0) });
    assert_eq!(line(&h, &[State::Smooth(None)]), "12:31  Sound output lost, back after 3 s");
    // What is so now comes first.
    assert_eq!(line(&h, &[State::NoSound, State::OnProcessor]), "and 1 more");
    assert_eq!(line(&h, &[State::NoSound]), "");
}

/// Words of the trade belong to "All data".
#[test]
fn the_first_four_tabs_have_no_trade_words() {
    let now = Now { states: vec![State::Smooth(None)], speed: Some(21e6), dropped: Some(0), sound_lost: false };
    for (embedded, converted) in [(false, false), (true, false), (false, true)] {
        let mut d = demo(embedded);
        if converted {
            let reasons = ["VideoCodecNotSupported", "ContainerBitrateExceedsLimit", "AudioCodecNotSupported"];
            session(&mut d, Some(json!({"VideoCodec": "h264", "Framerate": 30.0, "TranscodeReasons": reasons})));
            d.panel.replies.set("hwdec-current", Node::from("no"));
        }
        let text = d.with_snapshot(|s| {
            let mut v: Vec<String> = card(s, &now, &en).into_iter().flat_map(|r| [r.label, r.value]).collect();
            for tab in [Tab::Summary, Tab::Picture, Tab::Sound, Tab::Connection] {
                for sec in sections(tab, s, &|_| false, &en) {
                    v.extend([sec.name, sec.left_title, sec.right_title, sec.note, sec.empty]);
                    v.extend(sec.pairs.into_iter().flat_map(|p| [p.label, p.left, p.right]));
                    v.extend(sec.rows.into_iter().flat_map(|r| [r.label, r.value]));
                }
            }
            v.join("\n").to_lowercase()
        });
        for word in ["hwdec", "d3d11", "gpu-next", "wasapi", "p010", "bt.", "demux", "vsync", "pq", "libmpv", "swapchain", "gamma", "dxgi", "a–v", "transcod", "direct play", "pcm", "codec", "bitrate", "kbps"] {
            assert!(!text.contains(word), "{word} in\n{text}");
        }
    }
}

#[test]
fn the_picture_side_by_side() {
    let mut d = demo(false);
    let v = d.with_snapshot(|s| sections(Tab::Picture, s, &|_| false, &en));
    let pairs = &v[0].pairs;
    let pair = |key: &str| pairs.iter().find(|p| p.label == en(key)).cloned().unwrap_or_else(|| panic!("{key}: {pairs:?}"));
    assert_eq!((pair("StatsSize").left.as_str(), pair("StatsSize").right.as_str()), ("1920×1080", "1280×720"));
    assert_eq!((pair("StatsFrameRate").left.as_str(), pair("StatsFrameRate").right.as_str()), ("23.976 fps", "display at 60 Hz"));
    assert!(pair("StatsOptHdr").same);
    assert_eq!(pair("StatsColours").left, "10 bits");
    assert!(pair("StatsVideoFormat").same);
    assert_eq!(v[1].rows.iter().map(|r| r.value.as_str()).collect::<Vec<_>>(), ["Graphics card"]);
    // The processor is worth a word: that is where dropped frames come from.
    d.panel.replies.set("hwdec-current", Node::from("no"));
    let by = d.with_snapshot(|s| sections(Tab::Picture, s, &|_| false, &en)[1].rows[0].value.clone());
    assert_eq!(by, "Processor. Large videos may drop frames and use more power.");
    d.panel.replies.set("hwdec-current", Node::from("d3d11va"));
    let v = d.with_snapshot(|s| sections(Tab::Picture, s, &|_| false, &en));
    assert_eq!(v[2].graphs, [GraphId::Gpu]);
    // The Embedded output does not tell the time of a frame.
    let v = demo(true).with_snapshot(|s| sections(Tab::Picture, s, &|_| false, &en));
    assert!(v.iter().all(|s| s.graphs.is_empty()));
}

/// What arrives from a server that converts is not what is in the file.
#[test]
fn a_converted_picture_is_not_taken_for_the_file() {
    let mut d = demo(false);
    let play = d.app.play.as_mut().unwrap();
    play.stream.play_method = PlayMethod::Transcode;
    play.source.media_streams = None;
    d.panel.replies.set("current-tracks/video", Node::from_json(&json!({"codec": "h264"})));
    let (v, a) = d.with_snapshot(|s| (sections(Tab::Picture, s, &|_| false, &en), sections(Tab::Sound, s, &|_| false, &en)));
    for p in v[0].pairs.iter().chain(&a[0].pairs) {
        assert_eq!(p.left, "–", "{p:?}");
    }
    assert_eq!(v[0].pairs[0].right, "H.264");
}

/// The line of what the video needs is named by the value, never by a label over the graph.
#[test]
fn a_plain_graph_has_no_words_in_the_plot() {
    let mut d = demo(false);
    let mut g = Graph { title: "Network input".into(), ..Graph::default() };
    g.refs.push((0.3, "7.1 Mbps".into()));
    g.ticks.push((0.5, TickKind::Late));
    g.stats = "min 1".into();
    (g.y_top, g.y_bottom) = ("50.0 Mbps".into(), "0 Kbps".into());
    let (told, idle) = d.with_snapshot(|s| {
        let of = |speed| plain_graph(GraphId::Network, g.clone(), s, &Now { speed, ..Now::default() }, &en);
        (of(Some(21e6)), of(None))
    });
    assert_eq!((told.title.as_str(), told.value.as_str()), ("Connection", "21 Mbps, needs 7.1 Mbps"));
    assert_eq!((told.y_top.as_str(), told.y_bottom.as_str()), ("50 Mbps", "0"));
    assert_eq!(told.refs, [(0.3, String::new())]);
    assert!(told.stats.is_empty() && told.ticks.is_empty());
    assert!(!idle.value.contains("needs"), "{}", idle.value);
    assert!(idle.refs.is_empty());
}

/// No frame lost: a title and "none", no empty plot.
#[test]
fn no_dropped_frames_need_no_graph() {
    let mut d = demo(false);
    let g = Graph { line: Path(vec![Step::Move(0.0, 0.0)]), y_top: "5/s".into(), hist: vec![0.0], ..Graph::default() };
    let of = |d: &mut Demo, dropped| d.with_snapshot(|s| plain_graph(GraphId::Frames, g.clone(), s, &Now { dropped, ..Now::default() }, &en));
    let none = of(&mut d, Some(0));
    assert_eq!((none.kind, none.value.as_str(), none.y_top.as_str()), (GraphKind::None, "none", ""));
    assert!(none.desc.contains("none"));
    assert_ne!(of(&mut d, Some(3)).kind, GraphKind::None);
    // The first moment looks the same: no plot that goes away.
    assert_eq!(of(&mut d, None).kind, GraphKind::None);
    // The same on the small card.
    let of = |dropped| small_graph(GraphId::Frames, g.clone(), &Now { dropped, ..Now::default() });
    for none in [of(Some(0)), of(None)] {
        assert!(none.kind == GraphKind::None && none.line.is_empty() && none.hist.is_empty());
    }
    assert_eq!(of(Some(3)).line, g.line);
}

#[test]
fn axis_labels_are_short() {
    for (long, short) in [("50.0 s", "50 s"), ("0.0 s", "0"), ("0 Kbps", "0"), ("500 Kbps", "0.5 Mbps"), ("1000 Kbps", "1 Mbps"), ("1:40", "100 s"), ("3:20", "200 s"), ("16:40", "17 min"), ("100.00 ms", "100 ms"), ("2.5 Mbps", "2.5 Mbps"), ("+5.0 ms", "+5 ms"), ("20/s", "20/s"), ("0", "0")] {
        assert_eq!(axis_text(long), short);
    }
}

/// Nothing got lost: every section of the pages there were before is in "All data".
#[test]
fn every_section_of_before_is_in_all_data() {
    for embedded in [false, true] {
        for audio_only in [false, true] {
            let mut d = demo(embedded);
            if audio_only {
                let p = d.app.play.as_mut().unwrap();
                (p.is_video, p.is_audio) = (false, true);
            }
            d.with_snapshot(|s| {
                let open = sections(Tab::All, s, &|_| true, &en);
                for page in Page::visible(audio_only) {
                    for sec in pages::build(page, s, &en) {
                        let there = open.iter().find(|o| o.key == sec.key).unwrap_or_else(|| panic!("{} of {page:?}", sec.key));
                        assert_eq!((&there.rows, &there.table, &there.graphs), (&sec.rows, &sec.table, &sec.graphs), "{}", sec.key);
                    }
                }
                let closed = sections(Tab::All, s, &|_| false, &en);
                assert_eq!(closed.len(), groups(audio_only).len());
                assert!(closed.iter().all(|c| c.heading && c.collapsed && c.rows.is_empty() && c.graphs.is_empty()));
                assert!(pages::page_graphs(&closed).is_empty());
            });
        }
    }
}

/// Values that remember who asked for them.
struct Asked<'a> {
    src: &'a dyn PropSource,
    names: RefCell<HashSet<String>>,
}

impl PropSource for Asked<'_> {
    fn node(&self, name: &str) -> Option<&Node> {
        self.names.borrow_mut().insert(name.to_owned());
        self.src.node(name)
    }
    fn has(&self, name: &str) -> bool {
        self.src.has(name)
    }
}

/// Every value a view shows is one it reads (or that is observed): a new row cannot stay empty.
#[test]
fn every_view_reads_what_it_shows() {
    let mut views: Vec<View> = vec![View::default()];
    views.extend(Tab::ALL.map(|tab| View { expanded: true, tab, groups: Vec::new() }));
    views.extend(groups(false).into_iter().map(|g| View { expanded: true, tab: Tab::All, groups: vec![g] }));
    let mut unread = Vec::new();
    for embedded in [false, true] {
        let mut d = demo(embedded);
        for view in &views {
            let input = ScheduleInput {
                view: view.clone(),
                first: true,
                has_list: true,
                perf_open: true,
                bindings_due: true,
                option_defaults_due: view.shows(Page::Mpv),
                ao_volume_ok: true,
                ..Default::default()
            };
            let mut read: HashSet<String> = batch_names(&input).into_iter().collect();
            read.extend(FORWARDED.iter().chain(OPEN_SET).chain(&WATCHED).map(|s| s.to_string()));
            if view.shows(Page::Timing) {
                read.extend(TIMING_SET.iter().map(|s| s.to_string()));
            }
            let missing = d.with_snapshot(|s| {
                let asked = Asked { src: s.props, names: RefCell::default() };
                let seen = Snapshot { props: &asked, ..*s };
                let now = Now::default();
                facts(&seen, None, None);
                card(&seen, &now, &en);
                if view.expanded {
                    sections(view.tab, &seen, &|g| view.groups.contains(&g), &en);
                }
                let mut v: Vec<String> = asked.names.into_inner().into_iter().filter(|n| !read.contains(n) && !n.starts_with("panel/")).collect();
                v.sort();
                v
            });
            if !missing.is_empty() {
                unread.push(format!("{view:?}: {missing:?}"));
            }
        }
    }
    assert!(unread.is_empty(), "shown but not read:\n{}", unread.join("\n"));
}
