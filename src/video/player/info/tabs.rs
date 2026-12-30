//! What the small card and the five tabs show: the plain facts for the rules in
//! `media_rules::health`, their words, and the sections of each tab. The last tab holds the
//! sections of [`super::pages`] under group titles that open and close.

use jellyfin_api::models::{MediaStreamType, PlayMethod};
use media_rules::health::{Arrival, DropCause, Entry, Facts, Happened, Remedy, SdrReason, State, Weight};
use mpv::Node;

use super::format;
use super::graph::{Graph, GraphId, GraphKind};
use super::official::DisplayPlayMethod;
use super::pages::{self, Page, Pair, Row, Section, Tr, tr_args};
use super::renderer;
use super::snapshot::Snapshot;
use super::source::PropSource;
use super::output::HdrVerdict;

/// The tabs of the large panel, in their order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Summary,
    Picture,
    Sound,
    Connection,
    All,
}

impl Tab {
    pub const ALL: [Tab; 5] = [Tab::Summary, Tab::Picture, Tab::Sound, Tab::Connection, Tab::All];

    /// For the settings.
    pub fn id(self) -> &'static str {
        match self {
            Tab::Summary => "summary",
            Tab::Picture => "picture",
            Tab::Sound => "sound",
            Tab::Connection => "connection",
            Tab::All => "all",
        }
    }
    /// Also the ids of the nine pages there were before.
    pub fn from_id(s: &str) -> Tab {
        match s {
            "picture" | "video" | "graphics" | "timing" => Tab::Picture,
            "sound" | "audio" => Tab::Sound,
            "connection" | "network" | "jellyfin" => Tab::Connection,
            "all" | "mpv" | "system" => Tab::All,
            _ => Tab::Summary,
        }
    }
    pub fn title_key(self) -> &'static str {
        match self {
            Tab::Summary => "StatsTabSummary",
            Tab::Picture => "StatsTabPicture",
            Tab::Sound => "StatsTabSound",
            Tab::Connection => "StatsTabConnection",
            Tab::All => "StatsTabAll",
        }
    }
    /// The tabs of an item: without a video there is no picture.
    pub fn visible(audio_only: bool) -> Vec<Tab> {
        Tab::ALL.into_iter().filter(|t| !audio_only || *t != Tab::Picture).collect()
    }
    /// The tab `d` steps away among `tabs` (wrapping).
    pub fn step_in(self, tabs: &[Tab], d: i32) -> Tab {
        let i = tabs.iter().position(|t| *t == self).unwrap_or(0) as i32;
        tabs.get((i + d).rem_euclid(tabs.len().max(1) as i32) as usize).copied().unwrap_or(self)
    }
}

/// The key of a group in "All data".
pub fn group_key(page: Page) -> &'static str {
    match page {
        Page::Overview | Page::Video => "group-video",
        Page::Audio => "group-audio",
        Page::Graphics => "group-graphics",
        Page::Timing => "group-timing",
        Page::Network => "group-network",
        Page::Jellyfin => "group-jellyfin",
        Page::Mpv => "group-mpv",
        Page::System => "group-system",
    }
}

/// The groups of an item, each one of the pages there were before.
pub fn groups(audio_only: bool) -> Vec<Page> {
    Page::visible(audio_only).into_iter().filter(|p| *p != Page::Overview).collect()
}

// ------------------------------------------------------------------------------------ Words

/// "24 Mbps", "7.1 Mbps", "0.6 Mbps": always the same unit, two speeds stand side by side.
pub fn speed_text(bps: f64) -> String {
    if bps <= 0.0 {
        "0 Mbps".into()
    } else if bps < 9.95e6 {
        format!("{:.1} Mbps", (bps / 1e6).max(0.1))
    } else {
        format!("{} Mbps", (bps / 1e6).round() as i64)
    }
}

/// "2 s", "3 min".
fn time_text(secs: f64) -> String {
    if secs < 99.5 { format!("{} s", secs.round().max(1.0) as i64) } else { format!("{} min", (secs / 60.0).round() as i64) }
}

/// Seconds of the buffer: the value and the axis of its graph say it in the same way.
fn buffer_secs(secs: f64) -> String {
    if secs < 599.5 { format!("{} s", secs.round().max(0.0) as i64) } else { format!("{} min", (secs / 60.0).round() as i64) }
}

/// "3" or "3.4" ms.
fn ms_text(ms: f64) -> String {
    if ms < 9.95 { format::fixed(ms, 1) } else { format!("{}", ms.round() as i64) }
}

/// "60 Hz", "59.94 Hz".
fn hz_text(f: f64) -> String {
    if (f - f.round()).abs() < 0.005 { format!("{} Hz", f.round() as i64) } else { format::hz(f) }
}

/// "4K", "1080p", else width × height.
fn size_name(w: i64, h: i64) -> String {
    // A film in a wide format has fewer lines than its class.
    let lines = h.max(w * 9 / 16);
    match lines {
        4200..=4400 => "8K".into(),
        2100..=2400 => "4K".into(),
        1400..=1480 => "1440p".into(),
        1060..=1100 => "1080p".into(),
        700..=730 => "720p".into(),
        570..=580 => "576p".into(),
        475..=485 => "480p".into(),
        _ => format::resolution(w, h),
    }
}

/// The name on the box of a sound format.
fn sound_name(codec: Option<&str>, profile: Option<&str>, tr: Tr) -> Option<String> {
    let profile = profile.unwrap_or("");
    let name = match codec? {
        "ac3" => "Dolby Digital".to_owned(),
        "eac3" => "Dolby Digital Plus".to_owned(),
        "truehd" => "Dolby TrueHD".to_owned(),
        "dts" if profile.contains("MA") => "DTS-HD Master Audio".to_owned(),
        "dts" if profile.contains("HRA") => "DTS-HD".to_owned(),
        "dts" if profile.contains("DTS:X") => "DTS:X".to_owned(),
        c if c.starts_with("pcm_") => tr("StatsSoundPcm"),
        c => pages::codec_name(Some(c), None)?,
    };
    Some(if profile.contains("Atmos") { format!("{name} Atmos") } else { name })
}

/// "5.1", "stereo" (mpv's `hr-channels`).
fn channels_text(hr: &str, tr: Tr) -> String {
    match hr.split('(').next().unwrap_or(hr) {
        "stereo" | "2.0" => tr("StatsSoundStereo"),
        "mono" | "1.0" => tr("StatsSoundMono"),
        other => other.to_owned(),
    }
}

/// With a capital first letter, for the start of a cell.
fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

fn or_dash(v: Option<String>) -> String {
    v.filter(|v| !v.is_empty()).unwrap_or_else(|| "–".into())
}

// ------------------------------------------------------------------------------------ Facts

/// How the video comes here: what the server says, else what was asked for. A conversion counts
/// only when the server says that it converts: an address for one may bring the file unchanged in
/// another container.
pub fn arrival(s: &Snapshot) -> Option<Arrival> {
    let play = s.app.play.as_ref()?;
    let url = &play.stream.url;
    if !url.is_empty() && !url.starts_with("http://") && !url.starts_with("https://") {
        return Some(Arrival::Local);
    }
    let told = s.app.session.as_ref().is_some_and(|x| x.transcoding_info.is_some());
    Some(match s.app.session.as_ref().and_then(super::official::display_play_method) {
        Some(DisplayPlayMethod::DirectPlay) => Arrival::Original,
        Some(DisplayPlayMethod::Remux) => Arrival::Repackaged,
        // The picture is copied, the sound is not.
        Some(DisplayPlayMethod::DirectStream | DisplayPlayMethod::Transcode) if told => Arrival::Converted,
        _ => match play.stream.play_method {
            PlayMethod::DirectPlay => Arrival::Original,
            PlayMethod::DirectStream => Arrival::Repackaged,
            _ => return None,
        },
    })
}

/// What arrives is what is in the file: nothing is converted, and it is known.
fn as_it_is(s: &Snapshot) -> bool {
    match arrival(s) {
        Some(a) => a != Arrival::Converted,
        None => s.app.play.as_ref().is_none_or(|p| p.stream.play_method != PlayMethod::Transcode),
    }
}

/// Why the server converts, as it names it.
fn reasons(s: &Snapshot) -> Vec<String> {
    let told: Vec<String> = s
        .app
        .session
        .as_ref()
        .and_then(|x| x.transcoding_info.as_ref()?.transcode_reasons.as_ref())
        .map(|r| r.iter().map(pages::enum_str).collect())
        .unwrap_or_default();
    if !told.is_empty() {
        return told;
    }
    let url = s.app.play.as_ref().map(|p| p.stream.url.as_str()).unwrap_or_default();
    crate::video::stream::query_param(url, "TranscodeReasons").map(|r| r.split(',').filter(|r| !r.is_empty()).map(str::to_owned).collect()).unwrap_or_default()
}

/// A reason in plain words; nothing for one without words. (The server's own words are in "All
/// data".)
fn reason_text(reason: &str, tr: Tr) -> Option<String> {
    Some(tr(match reason {
        "ContainerNotSupported" | "StreamCountExceedsLimit" => "StatsReasonFile",
        "VideoCodecNotSupported"
        | "VideoCodecTagNotSupported"
        | "VideoProfileNotSupported"
        | "VideoLevelNotSupported"
        | "VideoBitDepthNotSupported"
        | "VideoRangeTypeNotSupported"
        | "VideoRotationNotSupported"
        | "RefFramesNotSupported"
        | "AnamorphicVideoNotSupported"
        | "InterlacedVideoNotSupported"
        | "UnknownVideoStreamInfo" => "StatsReasonVideo",
        "VideoResolutionNotSupported" | "VideoFramerateNotSupported" => "StatsReasonSize",
        "AudioCodecNotSupported"
        | "AudioProfileNotSupported"
        | "AudioChannelsNotSupported"
        | "AudioSampleRateNotSupported"
        | "AudioBitDepthNotSupported"
        | "UnknownAudioStreamInfo" => "StatsReasonSound",
        "AudioIsExternal" | "SecondaryAudioNotSupported" => "StatsReasonOtherSound",
        "SubtitleCodecNotSupported" => "StatsReasonSubtitles",
        "ContainerBitrateExceedsLimit" | "VideoBitrateNotSupported" | "AudioBitrateNotSupported" => "StatsReasonQuality",
        "DirectPlayError" => "StatsReasonError",
        _ => return None,
    }))
}

/// The speed the video needs from the connection.
fn needed(s: &Snapshot) -> Option<f64> {
    let play = s.app.play.as_ref()?;
    let bits = match arrival(s)? {
        Arrival::Local => return None,
        Arrival::Converted => s.app.session.as_ref().and_then(|x| x.transcoding_info.as_ref()?.bitrate).map(f64::from),
        _ => play.source.bitrate.map(f64::from),
    };
    let rate = s.props.f64("speed").filter(|r| *r > 0.0).unwrap_or(1.0);
    bits.filter(|b| *b > 0.0).map(|b| b * rate)
}

/// HDR on the screen: the kind, `Some(None)` for a normal picture, `None` while it is not known.
fn shown_hdr(s: &Snapshot) -> Option<Option<&'static str>> {
    let quiet = |_: &str| String::new();
    let v = renderer::hdr_verdict(s.props, s.renderer, &quiet)?;
    if !s.embedded() && s.props.at_str("video-target-params", "gamma").is_none() {
        return None;
    }
    Some(match v.chip {
        "SDR" => None,
        "scRGB" => Some("HDR"),
        kind => Some(kind),
    })
}

fn sdr_reason(s: &Snapshot) -> Option<SdrReason> {
    if s.embedded() {
        return Some(SdrReason::Output);
    }
    match s.app.output.hdr?.verdict(s.renderer.effective) {
        HdrVerdict::SystemOff => Some(SdrReason::SystemOff),
        HdrVerdict::SettingOff => Some(SdrReason::Setting),
        HdrVerdict::Embedded => Some(SdrReason::Output),
        _ => None,
    }
}

/// What was measured, for the rules. The caller adds what the events say (paused, waiting, the
/// drop counters…). `speed`: what the connection gave while data was read; `convert_speed`: see
/// [`convert_speed`].
pub fn facts(s: &Snapshot, speed: Option<f64>, convert_speed: Option<f64>) -> Facts {
    let p = s.props;
    let cache = s.cache();
    let arrival = arrival(s);
    let converted = arrival == Some(Arrival::Converted);
    Facts {
        needed: needed(s),
        measured: speed.filter(|_| arrival != Some(Arrival::Local)),
        reading: cache.is_some_and(|c| !c.idle && !c.eof),
        buffer: cache.and_then(|c| c.readahead()),
        arrival,
        reason: reasons(s).into_iter().next().filter(|_| converted),
        convert_speed: convert_speed.filter(|_| converted),
        convert_ahead: pages::transcode_ahead(s).filter(|_| converted),
        frame_rate: p.f64("container-fps").or_else(|| p.f64("estimated-vf-fps")).filter(|f| *f > 0.0),
        gpu_ms: gpu_ms(s),
        gpu_limit_ms: pages::gpu_budget(s).map(|b| b.0),
        apart_ms: s.derived.avsync.map(|a| a.mean),
        passthrough: pages::passthrough(p),
        hdr_as_sdr: (renderer::source_hdr(p).is_some() && shown_hdr(s) == Some(None)).then(|| sdr_reason(s)),
        processor_instead: p.str("hwdec-current") == Some("no") && p.option("hwdec").is_some_and(|o| !o.is_empty() && o != "no"),
        ..Facts::default()
    }
}

/// The time of a frame on the graphics card (ms).
fn gpu_ms(s: &Snapshot) -> Option<f64> {
    s.derived.passes.as_ref().filter(|p| !p.fresh.is_empty()).map(|p| p.totals().1 / 1e6)
}

// ------------------------------------------------------------------------------------ States

/// A state in words.
#[derive(Debug, Clone, PartialEq)]
pub struct StateText {
    pub icon: &'static str,
    pub problem: bool,
    pub title: String,
    pub text: String,
    /// A button with this text does what can help: a reset of the player
    /// ([`Player::reset`](crate::video::player::Player::reset)), or the menu with the qualities.
    pub remedy: Option<(Remedy, String)>,
}

fn arrival_text(a: Option<Arrival>, tr: Tr) -> String {
    match a {
        Some(Arrival::Original) => tr("StatsArrivesOriginal"),
        Some(Arrival::Repackaged) => tr("StatsArrivesRepackaged"),
        Some(Arrival::Converted) => tr("StatsArrivesConverted"),
        Some(Arrival::Local) => tr("StatsArrivesLocal"),
        None => String::new(),
    }
}

/// `may`: whether the player can be reset, and whether there is a lower quality to choose.
pub fn state_text(state: &State, arrives: Option<Arrival>, may: (bool, bool), tr: Tr) -> StateText {
    let speeds = |needed: f64, measured: f64| tr_args(tr, "StatsStateSpeeds", &[&speed_text(needed), &speed_text(measured)]);
    let (title, text) = match state {
        State::NoSound => ("StatsStateNoSound", tr("StatsStateNoSoundText")),
        State::Waiting(None) => ("StatsStateWaiting", tr("StatsStateWaitingText")),
        State::Waiting(Some((n, m))) => ("StatsStateWaiting", speeds(*n, *m)),
        State::ConvertsSlowly { speed } => ("StatsStateConvertsSlowly", tr_args(tr, "StatsStateConvertsSlowlyText", &[&format::fixed(*speed, 1)])),
        State::Dropping { frames, cause } => (
            "StatsStateDropping",
            match cause {
                Some(DropCause::Decoding { on_processor: true }) => tr_args(tr, "StatsStateDroppingProcessor", &[&frames.to_string()]),
                Some(DropCause::Decoding { .. }) => tr_args(tr, "StatsStateDroppingDecoding", &[&frames.to_string()]),
                Some(DropCause::Graphics { needs, has }) => tr_args(tr, "StatsStateDroppingGraphics", &[&ms_text(*needs), &format::fixed(*has, 1)]),
                None => tr_args(tr, "StatsStateDroppingText", &[&frames.to_string()]),
            },
        ),
        State::Apart { ms } => ("StatsStateApart", tr_args(tr, "StatsStateApartText", &[&format!("{}", ms.abs().round() as i64)])),
        State::BarelyEnough { needed, measured } => ("StatsStateBarelyEnough", speeds(*needed, *measured)),
        State::Starting => ("StatsStateStarting", String::new()),
        State::Paused => ("StatsStatePaused", arrival_text(arrives, tr)),
        State::Converted { reason } => ("StatsStateConverted", reason.as_deref().and_then(|r| reason_text(r, tr)).unwrap_or_else(|| tr("StatsStateConvertedText"))),
        State::HdrAsSdr(why) => (
            "StatsStateHdrAsSdr",
            match why {
                Some(SdrReason::SystemOff) => tr("StatsStateHdrSystemOff"),
                Some(SdrReason::Output) => tr("StatsStateHdrOutput"),
                Some(SdrReason::Setting) => tr("StatsStateHdrSetting"),
                None => String::new(),
            },
        ),
        State::OnProcessor => ("StatsStateOnProcessor", tr("StatsStateOnProcessorText")),
        State::Smooth(a) => ("StatsStateSmooth", arrival_text(*a, tr)),
    };
    let remedy = match state.remedy() {
        Some(r @ Remedy::ResetPlayer) if may.0 => Some((r, tr("ResetPlayer"))),
        Some(r @ Remedy::LowerQuality) if may.1 => Some((r, tr("StatsLowerQuality"))),
        _ => None,
    };
    StateText {
        icon: match (state, state.weight()) {
            (State::Paused, _) => "pause",
            (State::Starting, _) => "hourglass_empty",
            (_, Weight::Problem) => "warning",
            (_, Weight::Fine) => "check_circle",
            _ => "info",
        },
        problem: state.weight() == Weight::Problem,
        title: tr(title),
        text,
        remedy,
    }
}

/// "and 1 more" ("" = none).
pub fn more_text(states: &[State], tr: Tr) -> String {
    match media_rules::health::further(states) {
        0 => String::new(),
        n => tr_args(tr, "StatsAndMore", &[&n.to_string()]),
    }
}

/// The line under the headline of the small card: how many more states there are, else the last
/// thing that went wrong (a problem of now is said already). Both are on the first tab of the
/// large panel.
pub fn card_line(states: &[State], last: Option<&Entry>, tr: Tr) -> String {
    let more = more_text(states, tr);
    if !more.is_empty() {
        return more;
    }
    let problem = states.first().is_some_and(|s| s.weight() == Weight::Problem);
    last.filter(|_| !problem).map(|e| happened_text(e, tr)).map(|(at, what)| format!("{at}  {what}")).unwrap_or_default()
}

/// An entry of "What happened": the position in the video and what it was.
pub fn happened_text(e: &Entry, tr: Tr) -> (String, String) {
    let text = match &e.what {
        Happened::SoundLost { back: None } => tr("StatsHappenedSoundLost"),
        Happened::SoundLost { back: Some(s) } => tr_args(tr, "StatsHappenedSoundBack", &[&time_text(*s)]),
        Happened::SoundDevice(name) if name.is_empty() => tr("StatsHappenedSoundStandard"),
        Happened::SoundDevice(name) => tr_args(tr, "StatsHappenedSoundDevice", &[name]),
        Happened::Waited { secs } => tr_args(tr, "StatsHappenedWaited", &[&time_text(*secs)]),
        Happened::Dropped { frames } => tr_args(tr, "StatsHappenedDropped", &[&frames.to_string()]),
        Happened::TriedAgain => tr("StatsHappenedTriedAgain"),
        Happened::PlayerReset => tr("StatsHappenedReset"),
        Happened::OutputFellBack => tr("StatsHappenedOutput"),
        Happened::DecodingFellBack => tr("StatsHappenedDecoding"),
    };
    (format::clock(e.at), text)
}

// ------------------------------------------------------------------------------------ Small card

/// A row of the small card; it opens `tab`.
#[derive(Debug, Clone, PartialEq)]
pub struct Fact {
    pub label: String,
    pub value: String,
    pub graph: Option<GraphId>,
    pub tab: Tab,
}

/// What the rows need besides the snapshot.
#[derive(Debug, Clone, Default)]
pub struct Now {
    pub states: Vec<State>,
    /// What the connection gave while data was read, lately.
    pub speed: Option<f64>,
    /// Frames dropped since the video started.
    pub dropped: Option<u64>,
    /// The sound goes nowhere at this moment.
    pub sound_lost: bool,
}

/// The rows of the small card: always the same ones, "–" for what is not known yet.
pub fn card(s: &Snapshot, now: &Now, tr: Tr) -> Vec<Fact> {
    let fact = |key: &str, value: Option<String>, graph, tab| Fact { label: tr(key), value: or_dash(value), graph, tab };
    let mut v = Vec::new();
    let audio_only = pages::audio_only(s);
    if !audio_only {
        v.push(fact("StatsTabPicture", picture_text(s, tr), None, Tab::Picture));
    }
    v.push(fact("StatsTabSound", sound_text(s, now, tr), None, Tab::Sound));
    v.push(fact("StatsBuffer", buffer_text(s, tr), Some(GraphId::Buffer), Tab::Connection));
    if !audio_only {
        v.push(fact("StatsFactDropped", dropped_text(now, tr), Some(GraphId::Frames), Tab::Picture));
    }
    v.push(fact("StatsTabConnection", connection_text(s, now, tr), Some(GraphId::Network), Tab::Connection));
    v
}

/// "4K HDR10, 23.976 fps, shown in HDR".
fn picture_text(s: &Snapshot, tr: Tr) -> Option<String> {
    let p = s.props;
    let mut parts = vec![size_name(p.at_i64("video-params", "w")?, p.at_i64("video-params", "h")?)];
    let hdr = renderer::source_hdr(p);
    if let Some(kind) = hdr {
        parts[0] = format!("{} {kind}", parts[0]);
    }
    parts.extend(frame_rate(s));
    if hdr.is_some() {
        parts.extend(shown_hdr(s).map(|h| tr(if h.is_some() { "StatsShownInHdr" } else { "StatsShownWithoutHdr" })));
    }
    Some(parts.join(", "))
}

fn frame_rate(s: &Snapshot) -> Option<String> {
    s.props.f64("container-fps").or_else(|| s.props.f64("estimated-vf-fps")).filter(|f| *f > 0.0).map(fps_text)
}

/// "24 fps", "23.976 fps".
fn fps_text(f: f64) -> String {
    format!("{} fps", format::rate_short(f))
}

/// "Dolby Digital Plus 5.1, played as stereo".
fn sound_text(s: &Snapshot, now: &Now, tr: Tr) -> Option<String> {
    let p = s.props;
    let name = sound_name(p.at_str("current-tracks/audio", "codec"), p.at_str("current-tracks/audio", "codec-profile"), tr)?;
    let from = decoded_channels(p).map(|c| channels_text(c, tr)).unwrap_or_default();
    let to = p.at_str("audio-out-params", "hr-channels").map(|c| channels_text(c, tr)).unwrap_or_default();
    let what = format!("{name} {from}").trim().to_owned();
    Some(if now.sound_lost {
        format!("{what}, {}", tr("StatsSoundNoOutput"))
    } else if pages::passthrough(p) {
        format!("{what}, {}", tr("StatsSoundPassed"))
    } else if !from.is_empty() && !to.is_empty() && from != to {
        format!("{what}, {}", tr_args(tr, "StatsSoundPlayedAs", &[&to]))
    } else {
        what
    })
}

/// The channels of the sound that arrives. For a receiver mpv wraps it up as stereo; then only the
/// track says what is inside.
fn decoded_channels(p: &dyn PropSource) -> Option<&str> {
    if pages::passthrough(p) {
        return p.at_str("current-tracks/audio", "demux-channels").filter(|c| !c.starts_with("unknown"));
    }
    p.at_str("audio-params", "hr-channels")
}

fn buffer_text(s: &Snapshot, tr: Tr) -> Option<String> {
    let secs = s.cache()?.readahead()?;
    Some(tr_args(tr, "StatsBufferAhead", &[&buffer_secs(secs)]))
}

fn dropped_text(now: &Now, tr: Tr) -> Option<String> {
    now.dropped.map(|n| match n {
        0 => tr("StatsDroppedNone"),
        1 => tr("StatsDroppedOne"),
        n => tr_args(tr, "StatsDroppedFrames", &[&format::count(n as i64)]),
    })
}

fn connection_text(s: &Snapshot, now: &Now, tr: Tr) -> Option<String> {
    if arrival(s) == Some(Arrival::Local) {
        return Some(tr("StatsConnectionLocal"));
    }
    match now.speed {
        Some(b) => Some(speed_text(b)),
        None if s.cache().is_some_and(|c| c.idle) => Some(tr("StatsConnectionIdle")),
        None => None,
    }
}

// ------------------------------------------------------------------------------------ Tabs

/// The sections of a tab. `open`: the groups of "All data" that are open.
pub fn sections(tab: Tab, s: &Snapshot, open: &dyn Fn(Page) -> bool, tr: Tr) -> Vec<Section> {
    let mut v = match tab {
        Tab::Summary => {
            let mut g = Section::new("summary-graphs", String::new());
            g.graphs = if pages::audio_only(s) { vec![GraphId::Buffer, GraphId::Network] } else { vec![GraphId::Buffer, GraphId::Frames, GraphId::Network] };
            g.one_card = true;
            vec![g]
        }
        Tab::Picture => picture(s, tr),
        Tab::Sound => sound(s, tr),
        Tab::Connection => connection(s, tr),
        Tab::All => all_data(s, open, tr),
    };
    v.retain(|s| !s.is_empty() || s.heading);
    v
}

struct Pairs<'a> {
    tr: Tr<'a>,
    list: Vec<Pair>,
}

impl Pairs<'_> {
    /// Both sides; the same on both is written once, not known on both is left out.
    fn add(&mut self, key: &str, left: Option<String>, right: Option<String>) {
        if left.is_none() && right.is_none() {
            return;
        }
        let (left, right) = (or_dash(left), or_dash(right));
        self.list.push(Pair { label: (self.tr)(key), same: left == right, left, right });
    }
}

fn row(label: String, value: String) -> Row {
    Row { label, value, ..Row::default() }
}

fn picture(s: &Snapshot, tr: Tr) -> Vec<Section> {
    let p = s.props;
    let jf = pages::jf_stream(s, MediaStreamType::Video);
    let mut c = Pairs { tr, list: Vec::new() };
    // The file as the server describes it, else what arrives: that is the file unless it is
    // converted.
    let as_it_is = as_it_is(s);
    let arrives = |k: &str| p.at_i64("video-params", k).filter(|_| as_it_is);
    let file = jf.as_ref().and_then(|v| Some((v.width? as i64, v.height? as i64))).or_else(|| Some((arrives("w")?, arrives("h")?)));
    let format = pages::codec_name(p.at_str("current-tracks/video", "codec"), p.at_str("current-tracks/video", "codec-desc"));
    c.add("StatsVideoFormat", jf.as_ref().and_then(|v| pages::codec_name(v.codec.as_deref(), None)).or_else(|| format.clone().filter(|_| as_it_is)), format);
    c.add(
        "StatsSize",
        file.map(|(w, h)| format::resolution(w, h)),
        pages::video_scale(p).filter(|(_, w, h, ..)| *w > 0 && *h > 0).map(|(_, w, h, ..)| format::resolution(w, h)),
    );
    c.add(
        "StatsFrameRate",
        jf.as_ref().and_then(|v| v.real_frame_rate.or(v.average_frame_rate)).map(|f| fps_text(f as f64)).or_else(|| frame_rate(s).filter(|_| as_it_is)),
        p.f64("display-fps").filter(|f| *f > 0.0).map(|f| tr_args(tr, "StatsDisplayAt", &[&hz_text(f)])),
    );
    let none = || tr("StatsHdrNone");
    let in_file = jf.as_ref().and_then(|v| v.video_range_type.as_ref()).and_then(|r| {
        let r = r.as_str();
        if r.starts_with("DOVI") {
            Some("Dolby Vision".to_owned())
        } else {
            match r {
                "SDR" => Some(none()),
                "HDR10Plus" => Some("HDR10+".to_owned()),
                "HDR10" | "HLG" => Some(r.to_owned()),
                _ => None,
            }
        }
    });
    let in_file = in_file.or_else(|| p.node("video-params").filter(|_| as_it_is).map(|_| renderer::source_hdr(p).map(str::to_owned).unwrap_or_else(none)));
    c.add("StatsOptHdr", in_file, shown_hdr(s).map(|h| h.map(str::to_owned).unwrap_or_else(none)));
    let bits = |n: u32| tr_args(tr, "StatsBits", &[&n.to_string()]);
    let file_bits = jf.as_ref().and_then(|v| v.bit_depth).map(|b| b as u32).or_else(|| {
        p.at_str("video-params", "hw-pixelformat").or(p.at_str("video-params", "pixelformat")).filter(|_| as_it_is).and_then(format::pixel_format_bits)
    });
    let screen_bits = if s.embedded() { Some(8) } else { s.renderer.swapchain_format.as_deref().and_then(swapchain_bits) };
    c.add("StatsColours", file_bits.map(bits), screen_bits.map(bits));
    let mut cmp = Section::new("picture-compare", String::new());
    (cmp.left_title, cmp.right_title, cmp.pairs) = (tr("StatsInFile"), tr("StatsOnScreen"), c.list);
    let mut rest = Section::new("picture-decoding", String::new());
    if let Some(d) = p.str("hwdec-current") {
        rest.rows.push(row(tr("StatsDecodedBy"), tr(if d == "no" { "StatsDecodedProcessorLong" } else { "StatsDecodedGraphics" })));
    }
    // Only mpv's own output tells how long a frame takes.
    let mut gpu = Section::new("picture-gpu", String::new());
    if s.native() && !s.embedded() && !s.derived.passes_unavailable {
        gpu.graphs = vec![GraphId::Gpu];
    }
    vec![cmp, rest, gpu]
}

/// Bits per colour of the picture handed to the display ("R10G10B10A2_UNORM").
fn swapchain_bits(format: &str) -> Option<u32> {
    let f = format::dxgi_name(format);
    let f = f.strip_prefix("DXGI_FORMAT_").unwrap_or(f);
    ["R10", "R16", "R8", "B8"].iter().zip([10, 16, 8, 8]).find(|(p, _)| f.starts_with(**p)).map(|(_, b)| b)
}

fn sound(s: &Snapshot, tr: Tr) -> Vec<Section> {
    let p = s.props;
    let jf = pages::jf_stream(s, MediaStreamType::Audio);
    let passed = pages::passthrough(p);
    let as_it_is = as_it_is(s);
    let khz = |r: i64| format!("{} kHz", format::fixed(r as f64 / 1000.0, if r % 1000 == 0 { 0 } else { 1 }));
    let mut c = Pairs { tr, list: Vec::new() };
    let arrives = sound_name(p.at_str("current-tracks/audio", "codec"), p.at_str("current-tracks/audio", "codec-profile"), tr);
    let file = jf.as_ref().and_then(|a| sound_name(a.codec.as_deref(), a.profile.as_deref(), tr)).or_else(|| arrives.clone().filter(|_| as_it_is));
    let out = p.node("audio-out-params").is_some();
    c.add("StatsSoundFormat", file, if passed { arrives } else { out.then(|| tr("StatsSoundPcm")) });
    let ch = |n: &str| p.at_str(n, "hr-channels").map(|c| capital(&channels_text(c, tr)));
    let sent = decoded_channels(p).map(|c| capital(&channels_text(c, tr)));
    let in_file = jf.as_ref().and_then(|a| a.channel_layout.as_deref()).map(|c| capital(&channels_text(c, tr))).or_else(|| sent.clone().filter(|_| as_it_is));
    c.add("StatsChannels", in_file.clone(), if passed { sent.or_else(|| in_file.filter(|_| as_it_is)) } else { ch("audio-out-params") });
    // What goes to a receiver is packed for the way there: that rate (192 kHz) is not the sound's.
    let sent = if passed { p.at_i64("current-tracks/audio", "demux-samplerate") } else { p.at_i64("audio-params", "samplerate") }.filter(|r| *r > 0);
    let in_file = jf.as_ref().and_then(|a| a.sample_rate).map(i64::from).or_else(|| sent.filter(|_| as_it_is));
    c.add(
        "StatsSampleRate",
        in_file.map(khz),
        if passed { sent.or_else(|| in_file.filter(|_| as_it_is)) } else { p.at_i64("audio-out-params", "samplerate") }.map(khz),
    );
    let mut cmp = Section::new("sound-compare", String::new());
    (cmp.left_title, cmp.right_title, cmp.pairs) = (tr("StatsInFile"), tr("StatsPlayedAs"), c.list);

    let mut rest = Section::new("sound-device", String::new());
    let mut add = |key: &str, value: String| rest.rows.push(row(tr(key), value));
    if out {
        if let Some(d) = device_name(p, tr) {
            add("StatsSoundDevice", d);
        }
        add("StatsSoundWay", tr(if passed { "StatsSoundWayPassed" } else { "StatsSoundWayDecoded" }));
        let alone = p.option("audio-exclusive").as_deref() == Some("yes") || passed;
        add("StatsSoundSharing", tr(if alone { "StatsSoundAlone" } else { "StatsSoundShared" }));
    }
    if let Some(v) = p.f64("volume").filter(|v| *v > 100.5) {
        add("StatsVolume", tr_args(tr, "StatsSoundLoud", &[&format!("{}", v.round() as i64)]));
    }
    if let Some(d) = p.f64("audio-delay").map(|d| (d * 1000.0).round()).filter(|d| *d != 0.0) {
        add("StatsAudioDelay", tr_args(tr, if d > 0.0 { "StatsSoundLater" } else { "StatsSoundEarlier" }, &[&format!("{}", d.abs())]));
    }
    let mut lip = Section::new("sound-lips", String::new());
    if !pages::audio_only(s) && p.node("video-params").is_some() {
        lip.graphs = vec![GraphId::AvSync];
        if passed {
            lip.note = tr("StatsLipSyncPassed");
        }
    }
    vec![cmp, rest, lip]
}

/// The device's name as the system shows it.
fn device_name(p: &dyn PropSource, tr: Tr) -> Option<String> {
    let id = p.str("audio-device")?;
    if id == "auto" {
        return Some(tr("StatsSoundStandard"));
    }
    let list = p.node("audio-device-list").and_then(Node::as_array)?;
    let d = list.iter().find(|d| d.get("name").and_then(Node::as_str) == Some(id))?;
    d.get("description").and_then(Node::as_str).map(str::to_owned)
}

fn connection(s: &Snapshot, tr: Tr) -> Vec<Section> {
    let arrives = arrival(s);
    let converted = arrives == Some(Arrival::Converted);
    let mut how = Section::new("connection-how", String::new());
    let mut add = |key: &str, value: Option<String>| {
        if let Some(v) = value.filter(|v| !v.is_empty()) {
            how.rows.push(row(tr(key), v));
        }
    };
    add("StatsArrives", Some(arrival_text(arrives, tr)));
    if converted {
        // Several of the server's reasons are one in plain words.
        let mut why: Vec<String> = Vec::new();
        for r in reasons(s).iter().filter_map(|r| reason_text(r, tr)) {
            if !why.contains(&r) {
                why.push(r);
            }
        }
        add("StatsArrivesWhy", Some(why.join("\n")));
        let speed = convert_speed(s);
        add("StatsConvertSpeed", speed.map(|x| tr_args(tr, "StatsConvertSpeedText", &[&format::fixed(x, 1)])));
    }
    // (The speeds and the buffer are in the titles of the graphs below.)
    if arrives != Some(Arrival::Local) {
        add("StatsServer", s.app.server_name.clone());
        add("StatsServerWhere", s.app.endpoint.map(|e| tr(if e.is_in_network { "StatsServerHome" } else { "StatsServerAway" })));
    }
    let mut g = Section::new("connection-graphs", String::new());
    g.graphs = if arrives == Some(Arrival::Local) { vec![GraphId::Buffer] } else { vec![GraphId::Network, GraphId::Buffer] };
    g.one_card = true;
    vec![how, g]
}

/// How fast the server converts, 1.0 = as fast as the video plays at its normal speed. Nothing
/// before the server knows it (0), and nothing once it is done.
pub fn now_convert(s: &Snapshot) -> Option<f64> {
    let info = s.app.session.as_ref()?.transcoding_info.as_ref()?;
    let fps = info.framerate.map(f64::from).filter(|f| *f > 0.0)?;
    if info.completion_percentage.is_some_and(|p| p >= 99.0) {
        return None;
    }
    let video = pages::jf_stream(s, MediaStreamType::Video)?;
    let real = video.reference_frame_rate.or(video.real_frame_rate).map(f64::from).filter(|r| *r > 0.0)?;
    Some(fps / real)
}

/// The same, 1.0 = as fast as the video plays now: at twice the speed it takes twice as much.
pub fn convert_speed(s: &Snapshot) -> Option<f64> {
    Some(now_convert(s)? / s.props.f64("speed").filter(|r| *r > 0.0).unwrap_or(1.0))
}

/// Every section of the pages there were before, under the titles of their groups. (The rows of
/// the old first page open the first group.)
fn all_data(s: &Snapshot, open: &dyn Fn(Page) -> bool, tr: Tr) -> Vec<Section> {
    let mut v = Vec::new();
    for (i, page) in groups(pages::audio_only(s)).into_iter().enumerate() {
        let is_open = open(page);
        v.push(Section { heading: true, collapsed: !is_open, ..Section::new(group_key(page), tr(page.title_key())) });
        if !is_open {
            continue;
        }
        if i == 0 {
            let mut first = pages::build(Page::Overview, s, tr);
            first[0].name = tr(Page::Overview.title_key());
            v.extend(first);
        }
        v.extend(pages::build(page, s, tr));
    }
    v
}

// ------------------------------------------------------------------------------------ Graphs

/// No frame was dropped. (The graph also draws what a seek or a change of the speed leaves out:
/// a bar beside "none" would be odd.)
fn no_drops(id: GraphId, now: &Now) -> bool {
    id == GraphId::Frames && now.dropped.unwrap_or(0) == 0
}

fn no_graph(id: GraphId) -> Graph {
    Graph { id, kind: GraphKind::None, ..Graph::default() }
}

/// A graph in a row of the small card. There is no room to name its lines.
pub fn small_graph(id: GraphId, mut g: Graph, now: &Now) -> Graph {
    g.refs.clear();
    if no_drops(id, now) { no_graph(id) } else { g }
}

/// A graph as the first four tabs show it: a plain title, the value of its row, no statistics.
pub fn plain_graph(id: GraphId, mut g: Graph, s: &Snapshot, now: &Now, tr: Tr) -> Graph {
    let (title, value) = match id {
        GraphId::Buffer => ("StatsBuffer", buffer_text(s, tr)),
        GraphId::Frames => ("StatsDroppedFramesTitle", dropped_text(now, tr)),
        GraphId::Network => ("StatsTabConnection", {
            let gives = connection_text(s, now, tr);
            match (gives, needed(s).filter(|_| now.speed.is_some())) {
                (Some(gives), Some(needs)) => Some(tr_args(tr, "StatsConnectionNeeds", &[&gives, &speed_text(needs)])),
                (gives, _) => gives,
            }
        }),
        GraphId::Gpu => ("StatsGpuTime", gpu_text(s, tr)),
        GraphId::AvSync => ("StatsLipSync", lip_text(s, tr)),
        _ => return g,
    };
    g.title = tr(title);
    g.value = or_dash(value);
    g.stats.clear();
    g.footer.clear();
    g.legend.clear();
    g.hist.clear();
    g.gauge = None;
    g.tone = renderer::Tone::Normal;
    // (Drops are bars already.)
    g.ticks.clear();
    // Nothing to draw: an empty graph would look like something is missing.
    if no_drops(id, now) {
        g = Graph { title: g.title, value: g.value, ..no_graph(id) };
    }
    if matches!(id, GraphId::AvSync | GraphId::Gpu) {
        g.area = Default::default();
        g.line2 = Default::default();
    }
    if id == GraphId::Gpu {
        let limit = pages::gpu_budget(s).map(|b| format!("{} ms", format::fixed(b.0, 2)));
        g.refs.retain(|r| limit.as_ref().is_some_and(|l| r.1.ends_with(l.as_str())));
    }
    // While nothing is read the value does not say what is needed: no line without its name.
    if id == GraphId::Network && now.speed.is_none() {
        g.refs.clear();
    }
    // One line at most, and the value names it: a label would cover the graph.
    g.refs.iter_mut().for_each(|r| r.1.clear());
    g.y_top = axis_text(&g.y_top);
    g.y_bottom = axis_text(&g.y_bottom);
    g.desc = format!("{}: {}", g.title, g.value);
    g
}

/// "50.0 s" as "50 s", "3:20" as "200 s", "500 Kbps" as "0.5 Mbps", "0 Kbps" as "0": the unit of
/// the value above the graph.
fn axis_text(s: &str) -> String {
    if s.contains(':') {
        let secs = s.split(':').try_fold(0.0, |sum, part| Some(sum * 60.0 + part.parse::<f64>().ok()?));
        return secs.map(buffer_secs).unwrap_or_else(|| s.to_owned());
    }
    let (number, unit) = s.split_once(' ').unwrap_or((s, ""));
    let number = if number.contains('.') { number.trim_end_matches('0').trim_end_matches('.') } else { number };
    match (number, unit) {
        ("0", _) | (_, "") => number.to_owned(),
        (_, "Kbps") => {
            let mbps = number.parse::<f64>().unwrap_or(0.0) / 1000.0;
            format!("{} Mbps", format::fixed(mbps, 2).trim_end_matches('0').trim_end_matches('.'))
        }
        _ => format!("{number} {unit}"),
    }
}

/// "3.3 ms of 16.7 ms".
fn gpu_text(s: &Snapshot, tr: Tr) -> Option<String> {
    let ms = gpu_ms(s)?;
    Some(match pages::gpu_budget(s) {
        Some((limit, _)) => tr_args(tr, "StatsGpuTimeOf", &[&ms_text(ms), &format::fixed(limit, 1)]),
        None => format!("{} ms", ms_text(ms)),
    })
}

/// "2 ms, fine".
fn lip_text(s: &Snapshot, tr: Tr) -> Option<String> {
    let ms = s.derived.avsync?.mean.abs();
    let text = format!("{} ms", ms.round() as i64);
    if pages::passthrough(s.props) {
        return Some(text);
    }
    let word = tr(if ms > media_rules::health::APART_MS { "StatsLipSyncNoticeable" } else { "StatsLipSyncFine" });
    Some(format!("{text}, {word}"))
}

// ------------------------------------------------------------------------------------ Reads

/// What shows now, as far as it decides what mpv is asked for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct View {
    pub expanded: bool,
    pub tab: Tab,
    /// The open groups of "All data" (empty on every other tab).
    pub groups: Vec<Page>,
}

/// Values that are read: four times a second, once a second, and options (only when a view opens).
#[derive(Debug, Clone, Copy, Default)]
pub struct Reads {
    pub fast: &'static [&'static str],
    pub slow: &'static [&'static str],
    pub options: &'static [&'static str],
}

/// For the headline and the small card, so for every view.
pub const BASE: Reads = Reads {
    fast: &["time-pos", "estimated-frame-number", "estimated-vf-fps", "video-bitrate", "audio-bitrate"],
    slow: &[
        "video-params",
        "video-target-params",
        "audio-params",
        "audio-out-params",
        "current-tracks/video",
        "current-tracks/audio",
        "current-gpu-context",
        "container-fps",
        "display-fps",
        "display-sync-active",
        "hwdec-interop",
    ],
    options: &[
        "audio-exclusive",
        "d3d11-adapter",
        "demuxer-max-bytes",
        "gpu-api",
        "hwdec",
        "interpolation",
        // For "Move the video beside this panel".
        "sub-use-margins",
        "target-colorspace-hint-mode",
        "target-colorspace-hint-strict",
        "target-prim",
        "target-trc",
        "tone-mapping",
    ],
};

/// What a tab reads besides [`BASE`].
pub fn tab_reads(tab: Tab) -> Reads {
    match tab {
        Tab::Picture => Reads { slow: &["osd-dimensions"], ..Reads::default() },
        Tab::Sound => Reads { slow: &["audio-device", "audio-delay"], ..Reads::default() },
        _ => Reads::default(),
    }
}

/// What a group of "All data" reads besides [`BASE`].
pub fn group_reads(page: Page) -> Reads {
    match page {
        Page::Overview => Reads { slow: &["current-ao", "osd-dimensions"], options: &["vd-lavc-threads"], ..Reads::default() },
        Page::Video => Reads {
            fast: &["video-dec-params", "video-frame-info", "video-out-params", "video-params", "video-target-params"],
            slow: &[
                "current-tracks/sub",
                "current-tracks/sub2",
                "deinterlace-active",
                "display-height",
                "display-hidpi-scale",
                "display-names",
                "display-width",
                "libass-version",
                "osd-dimensions",
                "sub-bitrate",
                "sub-delay",
                "vf",
            ],
            options: &[
                "allow-delayed-peak-detect",
                "cscale",
                "deband",
                "deinterlace",
                "dither-depth",
                "dscale",
                "gamut-mapping-mode",
                "hdr-compute-peak",
                "hdr-peak-percentile",
                "hdr-reference-white",
                "hwdec-image-format",
                "icc-profile-auto",
                "keepaspect",
                "panscan",
                "scale",
                "target-colorspace-hint",
                "target-contrast",
                "target-peak",
                "tone-mapping-mode",
                "tscale",
                "vd-lavc-dr",
                "vd-lavc-film-grain",
                "video-aspect-override",
                "video-output-levels",
                "video-unscaled",
                "video-zoom",
            ],
        },
        Page::Audio => Reads {
            fast: &["audio-params", "audio-out-params"],
            slow: &["af", "audio-delay", "audio-device", "audio-speed-correction", "current-ao"],
            options: &["audio-spdif"],
        },
        Page::Graphics => Reads {
            slow: &["display-height", "display-hidpi-scale", "display-names", "display-width"],
            options: &[
                "d3d11-feature-level",
                "d3d11-flip",
                "d3d11-output-csp",
                "d3d11-output-format",
                "d3d11-sync-interval",
                "d3d11va-zero-copy",
                "gpu-context",
                "swapchain-depth",
                "target-colorspace-hint",
                "video-sync",
                "vo",
            ],
            ..Reads::default()
        },
        Page::Timing => Reads { fast: &["estimated-display-fps"], slow: &["estimated-frame-count"], options: &["tscale", "video-sync"] },
        Page::Network => Reads {
            slow: &["current-demuxer", "demuxer-start-time", "demuxer-via-network", "file-format", "file-size", "partially-seekable", "seekable", "stream-end", "stream-pos"],
            options: &[
                "cache",
                "cache-on-disk",
                "cache-pause",
                "cache-pause-initial",
                "cache-pause-wait",
                "demuxer-hysteresis-secs",
                "demuxer-max-back-bytes",
                "demuxer-readahead-secs",
            ],
            ..Reads::default()
        },
        Page::Jellyfin | Page::System => Reads::default(),
        // (And every option, see `batch_names`.)
        Page::Mpv => Reads {
            slow: &["chapter", "chapter-metadata", "chapters", "current-ao", "current-demuxer", "current-edition", "editions", "filtered-metadata", "libass-version"],
            ..Reads::default()
        },
    }
}

impl View {
    /// Everything this view reads.
    pub fn reads(&self) -> Vec<Reads> {
        let mut v = vec![BASE];
        if self.expanded {
            v.push(tab_reads(self.tab));
            // The rows of the old first page stand in the first group.
            if self.groups.iter().any(|p| matches!(p, Page::Video | Page::Audio)) {
                v.push(group_reads(Page::Overview));
            }
            v.extend(self.groups.iter().map(|p| group_reads(*p)));
        }
        v
    }

    pub fn shows(&self, page: Page) -> bool {
        self.expanded && self.groups.contains(&page)
    }

    /// The times of the graphics card are part of what shows.
    pub fn shows_gpu(&self) -> bool {
        (self.expanded && self.tab == Tab::Picture) || [Page::Video, Page::Graphics, Page::Timing].iter().any(|p| self.shows(*p))
    }
}

#[cfg(test)]
#[path = "tabs_tests.rs"]
mod tests;
