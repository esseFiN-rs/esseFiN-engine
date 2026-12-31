//! The server's own search, and "Save to Jellyfin…".
//!
//! Taking a result takes its bytes only and stores them here. Nothing changes on the server but by
//! [`save`].

use std::rc::Rc;
use std::sync::Arc;

use base64::Engine;
use jellyfin_api::generated::api::SearchRemoteSubtitlesParams;
use jellyfin_api::models::{CultureDto, MediaStreamType, RemoteSubtitleInfo, UploadSubtitleDto};
use subtitle_files::align::Fit;
use subtitle_files::names::Kind;
use subtitle_files::retime::retime;
use tokio::sync::oneshot;

use super::*;
use crate::text::format_positional;
use crate::video::{language, subtitle_offset};

/// Where the language of the last search is kept, as in the web client.
const LANGUAGE_KEY: &str = "subtitleeditor-language";

#[derive(Default)]
pub(super) struct Search {
    /// Three letters. Empty: not known.
    pub language: String,
    pub cultures: Vec<CultureDto>,
}

fn code(c: &CultureDto) -> &str {
    c.three_letter_iso_language_name.as_deref().unwrap_or_default()
}

fn name(c: &CultureDto) -> &str {
    c.display_name.as_deref().or(c.name.as_deref()).unwrap_or_default()
}

impl Search {
    /// Every language of the server, the one of the search marked.
    pub fn languages(&self, typed: &dyn Fn(&str) -> bool) -> Vec<FinderRow> {
        let mark = |c: &CultureDto| if code(c) == self.language { FinderMark::On } else { FinderMark::None };
        let offered = self.cultures.iter().filter(|c| !code(c).is_empty() && typed(name(c)));
        offered.map(|c| FinderRow { state: mark(c), ..row(format!("l:{}", code(c)), "", name(c), String::new()) }).collect()
    }

    fn title(&self) -> String {
        self.cultures.iter().find(|c| code(c) == self.language).map_or_else(|| language::name(&self.language), |c| name(c).to_owned())
    }
}

/// What a result says of itself: its marks, and its second line.
fn about_result(r: &RemoteSubtitleInfo, tr: Tr) -> (Vec<String>, Vec<String>) {
    let with = |key: &str, value: &str| format_positional(&tr(key), &[value]);
    let marks = [
        (r.is_hash_match, "PerfectMatch"),
        (r.ai_translated, "AiTranslated"),
        (r.machine_translated, "MachineTranslated"),
        (r.forced, "ForeignPartsOnly"),
        (r.hearing_impaired, "HearingImpairedShort"),
    ];
    let marks = marks.into_iter().filter(|(is, _)| *is == Some(true)).map(|(_, key)| tr(key)).collect();
    let detail = [
        r.format.as_deref().filter(|f| !f.is_empty()).map(|f| with("FormatValue", f)),
        r.download_count.map(|n| with(if n == 1 { "DownloadsValueOne" } else { "DownloadsValue" }, &n.to_string())),
        r.frame_rate.filter(|f| *f > 0.0).map(|f| format!("{}: {f}", tr("Framerate"))),
    ];
    (marks, detail.into_iter().flatten().collect())
}

impl State {
    /// The language on top, and what the providers have for it.
    pub(super) fn found(&self, own: &Own, tr: Tr) -> Vec<FinderRow> {
        let mut out = Vec::new();
        if !self.search.language.is_empty() {
            out.push(FinderRow { opens: true, ..row("change".into(), "", &self.search.title(), tr("SubChange")) });
        }
        for (i, r) in self.results.iter().flatten().enumerate() {
            let id = format!("s:{i}");
            // One mark stands beside the name, the others in the second line.
            let (mut marks, mut detail) = about_result(r, tr);
            let badge = if marks.is_empty() { String::new() } else { marks.remove(0) };
            detail.append(&mut marks);
            let provider = r.provider_name.as_deref().unwrap_or_default();
            let mut line = FinderRow { badge, ..row(id.clone(), provider, r.name.as_deref().unwrap_or_default(), detail.join(" · ")) };
            if self.getting.as_ref() == Some(&id) {
                (line.state, line.detail) = (FinderMark::Busy, tr("SubGetting"));
            } else if let Some(k) = r.id.as_deref().and_then(|id| own.provided(id)) {
                line.state = own.mark(k.index);
                if let Some(key) = own.note(k.index) {
                    line.detail = tr(key);
                }
            }
            out.push(line);
        }
        out
    }
}

/// The language to begin with: the one of the last search, the user's subtitle language, Japanese
/// for a video in Japanese, the language of the program. (Servers spell some of them differently.)
fn first_language(last: Option<&str>, wish: Option<&str>, japanese: bool, program: &str, offered: &[CultureDto]) -> String {
    let japanese = japanese.then_some("jpn");
    let same = |tag: &str| {
        let tag = media_rules::ids::lang(tag);
        offered.iter().map(code).find(|c| !tag.is_empty() && media_rules::ids::lang(c) == tag)
    };
    let program = program.split(['-', '_']).next();
    [last, wish, japanese, program].into_iter().flatten().find_map(same).unwrap_or_default().to_owned()
}

fn japanese_sound(now: &Video) -> bool {
    let japanese = media_rules::ids::lang("ja");
    let mut sound = now.source.media_streams.iter().flatten().filter(|s| s.r#type == Some(MediaStreamType::Audio));
    sound.any(|s| s.language.as_deref().is_some_and(|l| media_rules::ids::lang(l) == japanese))
}

/// The item on the server whose file it is: another version of a film has its own.
fn id_of(now: &Video) -> String {
    now.source.id.clone().filter(|s| !s.is_empty()).or(now.item.id.clone()).unwrap_or_default()
}

/// What went wrong, as a text key. `other`: when it is not the user's right.
fn why(status: Option<u16>, other: &'static str) -> &'static str {
    if matches!(status, Some(401 | 403)) { "SubServerRight" } else { other }
}

/// Asks the server beside the player's thread.
async fn ask<T: Send + 'static>(asked: impl Future<Output = jellyfin_api::Result<T>> + Send + 'static, other: &'static str) -> Result<T, &'static str> {
    match tokio::spawn(asked).await {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(e)) => {
            log::info!("subtitles of the server: {e}");
            Err(why(e.status().map(|s| s.as_u16()), other))
        }
        Err(_) => Err(other),
    }
}

// ------------------------------------------------------------------------------------- Lookups

/// The run a lookup belongs to; false once it is over.
fn running(d: &Desk, run: u64) -> bool {
    with(d, |s| s.open && s.run == run)
}

/// The languages the server knows and the one to begin with. False: there are none, or nobody
/// needs them any more.
async fn languages(d: &Rc<Desk>, run: u64) -> bool {
    if with(d, |s| !s.search.cultures.is_empty()) {
        return true;
    }
    let api = d.ctx.session.client.clone();
    let all = ask(async move { api.get_cultures().await }, "ErrorDefault").await;
    if !running(d, run) {
        return false;
    }
    match all {
        Ok(cultures) => {
            let sound = with(d, |s| s.now.clone()).is_some_and(|n| japanese_sound(&n));
            let session = &d.ctx.session;
            let last = session.settings.get(LANGUAGE_KEY, true);
            let wish = session.user.configuration.as_ref().and_then(|c| c.subtitle_language_preference.as_deref());
            let language = first_language(last.as_deref(), wish, sound, &d.ctx.texts.language(), &cultures);
            with(d, |s| s.search = Search { language, cultures });
            true
        }
        Err(key) => {
            with(d, |s| s.fails(key, Again::Look));
            draw(d);
            false
        }
    }
}

pub(super) fn look(d: &Rc<Desk>) {
    let run = with(d, |s| {
        s.go(FinderView::Results);
        s.results = None;
        let run = s.next_run();
        s.looking = true;
        run
    });
    draw(d);
    let d = d.clone();
    tokio::task::spawn_local(async move {
        if !languages(&d, run).await {
            return;
        }
        let (language, now) = with(&d, |s| (s.search.language.clone(), s.now.clone()));
        let Some(now) = now else { return };
        if language.is_empty() {
            with(&d, |s| {
                s.looking = false;
                s.go(FinderView::Language);
            });
            return draw(&d);
        }
        draw(&d);
        let (api, id) = (d.ctx.session.client.clone(), id_of(&now));
        let found = ask(async move { api.search_remote_subtitles(&id, &language, &SearchRemoteSubtitlesParams::default()).await }, "ErrorDefault").await;
        if !running(&d, run) {
            return;
        }
        with(&d, |s| match found {
            Ok(list) => {
                s.looking = false;
                s.results = Some(list);
                s.tell_missing();
            }
            Err(key) => s.fails(key, Again::Look),
        });
        draw(&d);
    });
}

/// "Change", and before saving a file whose language is not known.
pub(super) fn ask_language(d: &Rc<Desk>, save: Option<i32>) {
    let run = with(d, |s| {
        s.go(FinderView::Language);
        let run = s.next_run();
        s.looking = s.search.cultures.is_empty();
        s.save_as = save;
        run
    });
    draw(d);
    let d = d.clone();
    tokio::task::spawn_local(async move {
        if languages(&d, run).await && running(&d, run) {
            with(&d, |s| s.looking = false);
            draw(&d);
        }
    });
}

pub(super) fn language_chosen(d: &Rc<Desk>, code: &str) {
    let (save, now) = with(d, |s| (s.save_as.take(), s.now.clone()));
    if let Some((index, now)) = save.zip(now) {
        back(d);
        let (d, code) = (d.clone(), code.to_owned());
        tokio::task::spawn_local(async move { save_in(&d, &now, index, Some(code)).await });
        return;
    }
    // (The same one again is no reason for another search.)
    if with(d, |s| s.search.language == code && s.results.is_some()) {
        return back(d);
    }
    d.ctx.session.settings.set(LANGUAGE_KEY, Some(code), true);
    with(d, |s| s.search.language = code.to_owned());
    look(d);
}

// ----------------------------------------------------------------------------------------- Use

/// The name the file gets here: with an extension, for what reads it.
fn file_name(r: &RemoteSubtitleInfo) -> String {
    let given = |t: &Option<String>| t.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned);
    let name = given(&r.name).or_else(|| given(&r.provider_name)).unwrap_or_default();
    if Kind::of(&name) == Kind::Other { format!("{name}.{}", given(&r.format).unwrap_or_else(|| "srt".into()).to_lowercase()) } else { name }
}

/// A result becomes the track. It is fetched once, as some providers count each download; an
/// archive again when the user goes back to it, for another file of it.
pub(super) fn take(d: &Rc<Desk>, row: &str, now: Rc<Video>, r: RemoteSubtitleInfo) {
    let id = r.id.clone().unwrap_or_default();
    let own = Own { kept: own::kept(&d.ctx, &now.item, now.source.id.as_deref()), on: on(d, &now), ..Default::default() };
    let here = own.provided(&id).cloned();
    let again = here.as_ref().is_some_and(|k| is_inner(&k.from));
    if let Some(k) = here.filter(|_| !again) {
        return turn_on(d, &now, k.index);
    }
    if with(d, |s| s.getting.is_some()) {
        return;
    }
    with(d, |s| {
        s.getting = Some(row.to_owned());
        (s.message, s.again) = (None, Again::Nothing);
    });
    draw(d);
    let lang = r.three_letter_iso_language_name.clone().filter(|l| !l.is_empty()).unwrap_or_else(|| with(d, |s| s.search.language.clone()));
    let (d, row) = (d.clone(), row.to_owned());
    tokio::task::spawn_local(async move {
        let (api, file) = (d.ctx.session.client.clone(), id.clone());
        let got = ask(async move { api.get_remote_subtitles(&file).await }, "SubServerFailed").await;
        if !still_wanted(&d, &now) {
            return;
        }
        let found = match got {
            Ok(data) => files::unpack(&file_name(&r), data.to_vec()).await,
            Err(key) => Err(key),
        };
        let mut found = match found {
            Ok(f) => f,
            Err(key) => {
                if about(&d, &now) {
                    // (The result stays: the provider may give it tomorrow.)
                    let again = if key == "SubServerFailed" { Again::Take(row) } else { Again::Nothing };
                    with(&d, |s| s.fails(key, again));
                    draw(&d);
                }
                return;
            }
        };
        let provider = r.provider_name.clone().unwrap_or_default();
        for i in 0..found.len() {
            let inner = inner_name(&found, i);
            (found[i].lang, found[i].from) = (Some(lang.clone()), From::Provider { name: provider.clone(), id: id.clone(), inner });
        }
        let names: Vec<&str> = found.iter().map(|f| f.name.as_str()).collect();
        match what_to_take(&names, &files::want(&now.item, &now.source), again) {
            Pick::This(i) => put(&d, &now, found.swap_remove(i)).await,
            Pick::Ask(order) if about(&d, &now) => ask_which(&d, sorted(found, order)),
            Pick::Ask(_) => {}
        }
    });
}

// ---------------------------------------------------------------------------- Save to Jellyfin

/// The text with the offset in its times.
fn moved(kind: Kind, text: String, offset: f64) -> Option<String> {
    if offset.abs() < 0.0005 { Some(text) } else { retime(kind, &text, &Fit { ratio: 1.0, parts: vec![(0.0, offset)] }) }
}

/// What is sent. None: no text with times.
fn body(kind: Kind, text: String, offset: f64, language: &str) -> Option<UploadSubtitleDto> {
    let text = moved(kind, text, offset).filter(|_| kind.is_text())?;
    Some(UploadSubtitleDto {
        data: Some(base64::engine::general_purpose::STANDARD.encode(text)),
        language: Some(language.to_owned()),
        is_forced: Some(false),
        is_hearing_impaired: Some(false),
        format: Some(kind.ext().to_owned()),
    })
}

/// "Save to Jellyfin…" of an added file: asked first, as everybody on the server gets it.
pub(super) fn save(d: &Rc<Desk>, now: Rc<Video>, index: i32) {
    let d = d.clone();
    tokio::task::spawn_local(async move { save_in(&d, &now, index, None).await });
}

/// `chosen`: the language, when the file does not say it.
async fn save_in(d: &Rc<Desk>, now: &Video, index: i32, chosen: Option<String>) {
    let source = now.source.id.as_deref();
    let Some(kind) = own::kept(&d.ctx, &now.item, source).iter().find(|k| k.index == index).map(|k| k.kind) else { return };
    let Some(stream) = own::streams(&d.ctx.kept, &now.item, source).into_iter().find(|s| s.index == Some(index)) else { return };
    let Some(language) = stream.language.clone().filter(|l| !l.is_empty()).or(chosen) else {
        return ask_language(d, Some(index));
    };
    let offset = subtitle_offset::offset_of(&d.ctx, &now.item, &now.source, index);
    // (The copy with corrected times, if there is one.)
    let text = tokio::fs::read_to_string(stream.delivery_url.clone().unwrap_or_default()).await;
    let text = text.inspect_err(|e| log::warn!("an added subtitle file: {e}")).ok();
    let Some(dto) = text.and_then(|t| body(kind, t, offset, &language)) else {
        return d.tell(PlayerEvent::Say(d.tr("SubDropBad")));
    };
    let as_seen = own::is_fitted(&stream) || offset.abs() >= 0.0005;
    let question = FinderQuestion {
        title: d.tr("SubSaveTitle"),
        text: d.tr_args(if as_seen { "SubSaveBodyTimed" } else { "SubSaveBody" }, &[&language::name(&language)]),
        yes: d.tr("Save"),
        no: d.tr("ButtonCancel"),
    };
    let (send, answer) = oneshot::channel();
    if !about(d, now) {
        return;
    }
    with(d, |s| s.question = Some((Arc::new(question), send)));
    draw(d);
    if answer.await != Ok(true) {
        return;
    }
    let saving = |on| {
        if about(d, now) {
            with(d, |s| s.saving = on);
            draw(d);
        }
    };
    saving(true);
    let (api, item) = (d.ctx.session.client.clone(), id_of(now));
    let sent = ask(async move { api.upload_subtitle(&item, &dto).await }, "ErrorDefault").await;
    saving(false);
    d.tell(PlayerEvent::Say(d.tr(sent.map_or_else(|key| key, |()| "SubSaved"))));
}

#[cfg(test)]
mod tests {
    use super::super::tests::{english, kept, lines};
    use super::*;
    use crate::video::own_subtitles::BASE;

    fn culture(code: &str, name: &str) -> CultureDto {
        CultureDto { three_letter_iso_language_name: Some(code.into()), display_name: Some(name.into()), ..Default::default() }
    }

    fn result(provider: &str, id: &str, name: &str) -> RemoteSubtitleInfo {
        RemoteSubtitleInfo { provider_name: Some(provider.into()), id: Some(id.into()), name: Some(name.into()), format: Some("srt".into()), ..Default::default() }
    }

    /// The search has answered.
    fn found(results: Vec<RemoteSubtitleInfo>) -> State {
        let search = Search { language: "jpn".into(), cultures: vec![culture("eng", "English"), culture("jpn", "Japanese")] };
        State { open: true, may_search: true, results: Some(results), search, ..Default::default() }
    }

    #[test]
    fn the_results_by_provider() {
        let mut best = result("Open", "o1", "Show 05 WEB");
        (best.is_hash_match, best.hearing_impaired, best.download_count, best.frame_rate) = (Some(true), Some(true), Some(12), Some(23.976));
        let mut s = found(vec![best, result("Open", "o2", "Show 05"), result("Other", "x1", "Show.S01E05")]);
        let own = Own { kept: vec![kept(1, "Show 05.srt", From::Provider { name: "Open".into(), id: "o2".into(), inner: String::new() })], on: Some(BASE + 1), ..Default::default() };
        let rows = s.rows(&own, &english);
        assert_eq!(
            lines(&rows),
            [
                "change |  | Japanese | Change |  | None".to_owned(),
                "s:0 | Open | Show 05 WEB | Format: srt · 12 downloads · Framerate: 23.976 · HI/SDH | Perfect match | None".into(),
                "s:1 | Open | Show 05 | Format: srt |  | On".into(),
                "s:2 | Other | Show.S01E05 | Format: srt |  | None".into(),
                format!("own:{} | Added here | Show 05.srt | SRT · Open |  | On", BASE + 1),
            ]
        );
        assert_eq!(rows.iter().map(|r| (r.opens, r.more)).collect::<Vec<_>>(), [(true, false), (false, false), (false, false), (false, false), (false, true)]);
        s.getting = Some("s:2".into());
        assert_eq!(lines(&s.rows(&own, &english))[3], "s:2 | Other | Show.S01E05 | Getting the file… |  | Busy");
    }

    #[test]
    fn nothing_found_and_no_right() {
        let message = |s: &State| s.message.map(english).unwrap_or_default();
        let mut s = found(Vec::new());
        s.tell_missing();
        assert_eq!(message(&s), "Nothing found. The server needs a subtitle plugin, such as OpenSubtitles, to search.");
        s.fails(why(Some(403), "ErrorDefault"), Again::Look);
        assert_eq!((message(&s).as_str(), &s.again), ("You're not allowed to manage subtitles on this server.", &Again::Nothing));
        // The daily limit of a provider: the list stays, and the row can be tried again.
        let mut s = found(vec![result("Open", "o1", "Show 05")]);
        s.getting = Some("s:0".into());
        s.fails(why(Some(500), "SubServerFailed"), Again::Take("s:0".into()));
        assert_eq!((message(&s).as_str(), &s.again), ("The server couldn't get this file.", &Again::Take("s:0".into())));
        assert_eq!(s.rows(&Own::default(), &english).len(), 2);
    }

    #[test]
    fn another_language() {
        let mut s = found(Vec::new());
        s.go(FinderView::Language);
        assert_eq!(lines(&s.rows(&Own::default(), &english)), ["l:eng |  | English |  |  | None", "l:jpn |  | Japanese |  |  | On"]);
        s.typed = "eng".into();
        assert_eq!(lines(&s.rows(&Own::default(), &english)), ["l:eng |  | English |  |  | None"]);
        s.save_as = Some(1);
        assert!(s.back() && s.save_as.is_none() && s.view == FinderView::Results, "nothing is saved by going back");
    }

    #[test]
    fn the_language_to_begin_with() {
        let all = [culture("eng", "English"), culture("deu", "German"), culture("jpn", "Japanese")];
        let first = |last, wish, japanese, program| first_language(last, wish, japanese, program, &all);
        assert_eq!(first(Some("jpn"), Some("eng"), false, "en-us"), "jpn");
        assert_eq!(first(None, Some("ger"), true, "en-us"), "deu", "another spelling");
        assert_eq!(first(Some("xxx"), Some(""), true, "en-us"), "jpn");
        assert_eq!(first(None, None, false, "en-us"), "eng");
        assert_eq!(first(None, None, false, "xx"), "", "then the user is asked");
    }

    #[test]
    fn a_name_that_says_what_it_is() {
        assert_eq!(file_name(&result("Open", "1", "Show 2020")), "Show 2020.srt");
        assert_eq!(file_name(&result("Open", "1", "Show.ja.ass")), "Show.ja.ass");
        assert_eq!(file_name(&RemoteSubtitleInfo { provider_name: Some("Open".into()), ..Default::default() }), "Open.srt");
    }

    const SRT: &str = "1\n00:00:01,000 --> 00:00:02,500\nこんにちは\n\n2\n00:00:03,000 --> 00:00:04,000\nはい\n";

    #[test]
    fn what_is_sent_has_the_times_that_are_seen() {
        let sent = |offset| {
            let d = body(Kind::Srt, SRT.into(), offset, "jpn").unwrap();
            assert_eq!((d.format.as_deref(), d.language.as_deref(), d.is_forced), (Some("srt"), Some("jpn"), Some(false)));
            String::from_utf8(base64::engine::general_purpose::STANDARD.decode(d.data.unwrap()).unwrap()).unwrap()
        };
        assert_eq!(sent(0.0), SRT, "byte for byte");
        // Later with a positive number, as the player's offset.
        assert!(sent(2.4).starts_with("1\n00:00:03,400 --> 00:00:04,900\nこんにちは"));
        assert!(sent(-1.5).contains("00:00:01,500 --> 00:00:02,500\nはい"));
        assert!(body(Kind::Pgs, SRT.into(), 0.0, "jpn").is_none(), "pictures are not offered");
        assert!(body(Kind::Srt, "no times".into(), 1.0, "jpn").is_none());
    }
}
