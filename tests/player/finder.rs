//! "Find subtitles" from the key to the track.

use std::io::{Cursor, Write};
use std::time::Duration;

use essefin_engine::video::own_subtitles::BASE;
use essefin_engine::video::player::keys::PlayerKey;
use essefin_engine::video::player::{Finder, FinderMark, FinderState, FinderView, PlayOptions, PlayerEvent, Wants};
use fake_server::{Answer, Rule};
use serde_json::json;
use tokio::sync::watch;

use crate::stage::{Stage, tell};

/// An episode that the pretend server knows, so that it finds something for it.
const KNOWN: u32 = 301;

struct Look {
    finder: Finder,
    state: watch::Receiver<FinderState>,
}

impl Look {
    fn new(s: &Stage) -> Self {
        let finder = s.player.finder();
        Self { state: finder.watch(), finder }
    }

    fn now(&self) -> FinderState {
        self.state.borrow().clone()
    }

    async fn until(&self, what: &str, is_so: impl Fn(&FinderState) -> bool) -> FinderState {
        let mut state = self.state.clone();
        let found = tokio::time::timeout(Duration::from_secs(25), state.wait_for(|s| is_so(s))).await.map(|s| s.unwrap().clone());
        found.unwrap_or_else(|_| panic!("waited for {what}; there is {:#?}", self.now()))
    }

    /// The marks of the rows whose id begins so.
    fn marks(state: &FinderState, id: &str) -> Vec<FinderMark> {
        state.rows.iter().filter(|r| r.id.starts_with(id)).map(|r| r.state).collect()
    }

    async fn on(&self, id: &str) -> FinderState {
        self.until(&format!("{id} on"), |s| s.rows.iter().any(|r| r.id == id && r.state == FinderMark::On)).await
    }
}

fn asked(s: &Stage, path: &str) -> usize {
    s.fake.seen().iter().filter(|r| r.path.contains(path)).count()
}

/// The added subtitle that is on.
fn added_one_on(s: &Stage) -> Option<i32> {
    s.now().tracks.subtitles.iter().find(|t| t.chosen && t.index >= BASE).map(|t| t.index)
}

#[test]
fn a_subtitle_of_the_server_becomes_the_track() {
    tell(async |s| {
        let (film, _file) = s.film(KNOWN, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let look = Look::new(s);
        s.player.press(PlayerKey::FindSubtitles, false);
        s.event("the wish", |e| *e == PlayerEvent::Wants(Wants::FindSubtitles)).await;
        look.finder.toggle();
        let found = look.until("results", |f| f.rows.len() == 3).await;
        assert_eq!((found.open, found.page, found.deeper, found.tabs.as_slice(), found.message.as_deref()), (true, false, false, ["Jellyfin"].as_slice(), None));
        assert_eq!((found.heading.as_str(), found.item_line.as_str()), ("Find subtitles", "Film 301 · 2020"));
        assert_eq!(found.rows.iter().map(|r| (r.id.as_str(), r.group.as_str(), r.badge.as_str())).collect::<Vec<_>>(), [("change", "", ""), ("s:0", "Fake Subtitles", "Perfect match"), ("s:1", "Fake Subtitles", "")]);

        look.finder.choose("s:1".into());
        let now = look.on("s:1").await;
        s.event("its sign", |e| matches!(e, PlayerEvent::Flash { icon: "subtitles", text, .. } if text == "Subtitles added")).await;
        s.until("the track", |_| added_one_on(s).is_some()).await;
        let first = now.rows.last().unwrap();
        assert_eq!((first.group.as_str(), first.detail.as_str(), first.more), ("Added here", "SRT · Fake Subtitles", true));

        // Another one takes its place; a provider may count downloads, so none is fetched twice.
        look.finder.choose("s:0".into());
        look.on("s:0").await;
        look.finder.choose("s:1".into());
        let now = look.on("s:1").await;
        assert_eq!(asked(s, "/Providers/Subtitles"), 2);
        assert_eq!(Look::marks(&now, "own:").len(), 2);
        assert!(!s.fake.seen().iter().any(|r| r.method == "POST" && r.path.contains("Subtitles")), "nothing changed on the server");

        let id = now.rows.iter().find(|r| r.id.starts_with("own:") && r.state == FinderMark::On).unwrap().id.clone();
        let menu = look.finder.more(id).await;
        assert_eq!(menu.iter().map(|r| (r.name.as_str(), r.icon)).collect::<Vec<_>>(), [("Save to Jellyfin…", "upload"), ("Remove", "delete")]);
        look.finder.choose(menu[1].id.clone());
        look.until("one less", |f| Look::marks(f, "own:").len() == 1).await;
        s.until("no subtitles", |p| !p.tracks.subtitles_on()).await;
        look.finder.back();
        look.until("closed", |f| *f == FinderState::default()).await;
    });
}

#[test]
fn another_language_and_back_to_the_server() {
    tell(async |s| {
        let (film, _file) = s.film(KNOWN, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let look = Look::new(s);
        look.finder.toggle();
        look.until("results", |f| f.rows.len() == 3).await;
        look.finder.choose("change".into());
        let all = look.until("the languages", |f| f.view == FinderView::Language && f.rows.len() == 3).await;
        assert_eq!((all.heading.as_str(), all.deeper, all.filter.as_deref()), ("Language", true, Some("")));
        look.finder.set_filter("fren".into());
        look.until("one", |f| f.rows.len() == 1 && f.filter.as_deref() == Some("fren")).await;
        look.finder.choose("l:fre".into());
        let none = look.until("nothing", |f| f.message.is_some()).await;
        assert!(none.message.unwrap().starts_with("Nothing found."));
        look.finder.choose("change".into());
        look.finder.choose("l:jpn".into());
        look.until("Japanese", |f| f.rows.len() == 3 && f.rows[0].title == "Japanese").await;
        assert_eq!(s.session.settings.get("subtitleeditor-language", true).as_deref(), Some("jpn"), "for the next time");

        // As it is seen: a second later.
        look.finder.choose("s:0".into());
        look.on("s:0").await;
        s.until("the track", |_| added_one_on(s).is_some()).await;
        s.player.set_subtitle_delay(1.0);
        s.until("the delay", |p| p.delay.secs == 1.0).await;
        let id = format!("save:{}", added_one_on(s).unwrap());
        look.finder.choose(id.clone());
        let q = look.until("the question", |f| f.question.is_some()).await.question.unwrap();
        assert_eq!((q.title.as_str(), q.yes.as_str(), q.no.as_str()), ("Save these subtitles to Jellyfin?", "Save", "Cancel"));
        assert!(q.text.ends_with("They are saved as Japanese, with the timing you see now."), "{}", q.text);
        look.finder.answer(false);
        look.until("no question", |f| f.question.is_none()).await;
        assert!(s.told(&format!("/Videos/{}/Subtitles", film.id.clone().unwrap())).is_empty());
        look.finder.choose(id);
        look.until("the question", |f| f.question.is_some()).await;
        look.finder.answer(true);
        s.event("that it is there", |e| *e == PlayerEvent::Say("Saved to Jellyfin.".into())).await;
        let sent = s.told(&format!("/Videos/{}/Subtitles", film.id.unwrap()));
        assert_eq!((sent.len(), sent[0]["Language"].as_str(), sent[0]["Format"].as_str()), (1, Some("jpn"), Some("srt")));
        assert!(!look.now().saving);
    });
}

#[test]
fn a_server_that_refuses() {
    tell(async |s| {
        let (film, _file) = s.film(KNOWN, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let refuse = |path: &str, code| s.fake.rule(Rule { path: path.into(), answer: Answer::Status(code), times: Some(1), ..Default::default() });
        let look = Look::new(s);
        refuse(&format!("/Items/{KNOWN:032x}/RemoteSearch"), 500);
        look.finder.toggle();
        let failed = look.until("the message", |f| f.message.is_some()).await;
        assert_eq!((failed.message.as_deref(), failed.action.as_deref()), (Some("There was an error processing the request. Please try again later."), Some("Try again")));
        look.finder.retry();
        look.until("results", |f| f.rows.len() == 3 && f.message.is_none()).await;
        // The daily limit of a provider: the list stays.
        refuse("/Providers", 500);
        look.finder.choose("s:0".into());
        let failed = look.until("the message", |f| f.message.is_some()).await;
        assert_eq!((failed.message.as_deref(), failed.action.as_deref(), failed.rows.len()), (Some("The server couldn't get this file."), Some("Try again"), 3));
        look.finder.retry();
        look.on("s:0").await;
        refuse("/Providers", 403);
        look.finder.choose("s:1".into());
        let failed = look.until("the message", |f| f.message.is_some()).await;
        assert_eq!((failed.message.as_deref(), failed.action), (Some("You're not allowed to manage subtitles on this server."), None));
    });
}

#[test]
fn for_a_video_on_its_page() {
    tell(async |s| {
        let (film, _file) = s.film(KNOWN, 60);
        let mut page = film.clone();
        page.media_sources = Some(serde_json::from_value(json!([{ "Id": film.id }])).unwrap());
        let look = Look::new(s);
        look.finder.toggle();
        look.finder.open_for(page, None);
        look.until("results", |f| f.page && f.rows.len() == 3).await;
        look.finder.choose("s:0".into());
        look.on("s:0").await;
        s.event("the page hears of it", |e| *e == PlayerEvent::SubtitlesChanged { item: film.id.clone().unwrap() }).await;
        assert!(s.now().playing.is_none());

        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        assert!(added_one_on(s).is_some(), "{:?}", s.now().tracks);
        assert!(!look.now().open, "the page is not to be seen any more");
    });
}

fn zipped(files: &[(&str, &str)]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in files {
        z.start_file(*name, zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)).unwrap();
        z.write_all(text.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

/// Files of this computer: one archive, or several files at once.
#[test]
fn archives_of_this_computer() {
    tell(async |s| {
        // (Two: for a single one the server would be asked for the rest of the season.)
        let (episode, next) = (s.episode(5, 60), s.episode(6, 60));
        s.player.play(vec![episode.clone(), next], PlayOptions::default());
        s.plays(&episode).await;
        let look = Look::new(s);
        let line = |n: u32| format!("1\n00:00:0{n},000 --> 00:00:0{n},900\nLine {n}\n");
        let put = |name: &str, data: &[u8]| {
            let path = s.folder.0.join(name);
            std::fs::write(&path, data).unwrap();
            path
        };
        let says = async |what: &str| s.event(what, |e| *e == PlayerEvent::Say(what.into())).await;
        s.player.add_subtitles(vec![put("bad.zip", b"PK\x03\x04 and then nothing")]);
        says("esseFiN can't open this archive.").await;
        s.player.add_subtitles(vec![put("none.zip", &zipped(&[("readme.txt", "x")]))]);
        says("No subtitles esseFiN can use in this file.").await;
        s.player.add_subtitles(vec![put("film.mkv", b"\x1aE\xdf\xa3")]);
        says("esseFiN can't use this file as subtitles").await;
        assert!(added_one_on(s).is_none() && !look.now().open);

        // One of them is for this episode: nothing is asked.
        let season = [("Halls - 04.srt", line(4)), ("Halls - 05.srt", line(5)), ("Halls - 06.srt", line(6))];
        s.player.add_subtitles(vec![put("season.zip", &zipped(&season.each_ref().map(|(n, t)| (*n, t.as_str()))))]);
        s.until("the episode's", |_| added_one_on(s).is_some()).await;
        assert_eq!((added_one_on(s), look.now().open), (Some(BASE + 1), false));
        assert_eq!(s.now().tracks.subtitles.iter().filter(|t| t.index >= BASE).count(), 1);

        // Two could be: the drawer opens for the question only, and closes with the answer.
        let several = [("one.srt", line(1)), ("two.srt", line(2))].map(|(n, t)| put(n, t.as_bytes()));
        s.player.add_subtitles(several.to_vec());
        let files = look.until("the files", |f| f.open && f.view == FinderView::Files).await;
        assert_eq!((files.heading.as_str(), files.deeper, files.rows.len()), ("Which file is it?", false, 2));
        assert_eq!(asked(s, "/RemoteSearch"), 0, "the server is not asked");
        let two = files.rows.iter().find(|r| r.title == "two.srt").unwrap();
        look.finder.choose(two.id.clone());
        look.until("closed", |f| !f.open).await;
        s.until("the second", |_| added_one_on(s) == Some(BASE + 2)).await;
        let text = s.player.observe("sub-text").await.unwrap();
        s.player.seek(2.2);
        s.until("its line", |_| text.borrow().as_str() == Some("Line 2")).await;
    });
}

#[test]
fn an_archive_asks_which_file_it_is() {
    tell(async |s| {
        let (film, _file) = s.film(KNOWN, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let line = |n: u32| format!("1\n00:00:0{n},000 --> 00:00:0{n},900\nLine {n}\n");
        let files = [("One.srt", line(1)), ("Two.srt", line(2)), ("readme.txt", "x".into())];
        let pack = zipped(&files.each_ref().map(|(n, t)| (*n, t.as_str())));
        s.fake.rule(Rule { path: "/Providers".into(), answer: Answer::Bytes(pack), ..Default::default() });
        let look = Look::new(s);
        look.finder.toggle();
        look.until("results", |f| f.rows.len() == 3).await;
        look.finder.choose("s:0".into());
        let files = look.until("the files", |f| f.view == FinderView::Files).await;
        assert_eq!((files.heading.as_str(), files.deeper, files.filter, files.rows.len()), ("Which file is it?", true, None, 2));
        let two = files.rows.iter().find(|r| r.title == "Two.srt").unwrap();
        look.finder.choose(two.id.clone());
        let back = look.on("s:0").await;
        assert_eq!(back.rows.last().unwrap().title, "Two.srt");
        // The same result again: perhaps for another file of it.
        look.finder.choose("s:0".into());
        let files = look.until("the files again", |f| f.view == FinderView::Files).await;
        assert_eq!(files.rows.iter().map(|r| (r.title.as_str(), r.state)).filter(|r| r.1 == FinderMark::On).count(), 1);
        look.finder.back();
        look.until("the results", |f| f.view == FinderView::Results && f.rows.len() == 4).await;
    });
}
