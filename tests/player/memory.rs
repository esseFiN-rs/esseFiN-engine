//! What the player keeps for the next time, as the other pages see it.

use essefin_engine::jellyfin::details::tracks::{Picked, Track, tracks};
use essefin_engine::jellyfin::start::{Remembered, Start};
use essefin_engine::rules::tracks::OwnChoice;
use essefin_engine::text::english;
use essefin_engine::video::player::{Memories, PlayOptions, Player, PlayerEvent};
use jellyfin_api::models::{BaseItemDto, BaseItemKind, MediaSourceInfo, MediaType};
use serde_json::json;

use crate::stage::{Stage, options, tell};

/// Episode `n` as its page has it, with tracks in English and French.
fn episode(s: &Stage, n: u32) -> (BaseItemDto, fake_server::film::Film) {
    let item = s.episode(n, 60);
    let film = fake_server::film::Film::with_sound(60);
    let mut source = json!({});
    s.source(n, &film, |v| {
        for (i, lang) in [(1, "eng"), (2, "fre"), (3, "eng"), (4, "ger")] {
            v["MediaStreams"][i]["Language"] = json!(lang);
        }
        source = v.clone();
    });
    let source: MediaSourceInfo = serde_json::from_value(source).unwrap();
    (BaseItemDto { media_sources: Some(vec![source]), media_type: Some(MediaType::Video), ..item }, film)
}

fn film(s: &Stage) -> (BaseItemDto, fake_server::film::Film) {
    let (item, film) = episode(s, 1);
    (BaseItemDto { r#type: Some(BaseItemKind::Movie), series_id: None, series_name: None, ..item }, film)
}

/// What its page starts with: audio and subtitles.
fn preselected(memory: &Memories, item: &BaseItemDto) -> (i32, i32) {
    let t = tracks(item, &Picked::default(), memory, false, chrono::Utc::now(), &|k, _| english(k)).unwrap();
    let of = |list: &[Track]| list.iter().find(|t| t.selected).map_or(-99, |t| t.index);
    (of(&t.audio), of(&t.subtitles))
}

#[test]
fn a_page_starts_with_what_was_chosen_in_the_player() {
    tell(async |s| {
        let memory = s.player.memories();
        let ((first, _a), (second, _b)) = (episode(s, 1), episode(s, 2));
        let series = BaseItemDto { id: first.series_id.clone(), r#type: Some(BaseItemKind::Series), name: Some("Halls".into()), ..Default::default() };
        assert_eq!((preselected(&memory, &first), memory.show(&series), memory.shows()), ((1, -1), None, 0));

        s.player.play(vec![first.clone(), second.clone()], PlayOptions::default());
        s.plays(&first).await;
        s.player.set_audio(2);
        s.player.set_subtitle(4);
        s.until("both", |p| p.tracks.audio[1].chosen && p.tracks.subtitles.iter().any(|t| t.chosen && t.index == 4)).await;
        // At once, not only when it is on the disk; and for the whole show.
        assert_eq!((preselected(&memory, &first), preselected(&memory, &second)), ((2, 4), (2, 4)));
        assert_eq!((memory.show(&series).is_some(), memory.shows()), (true, 1));
        s.settings.set("video", "remember_per_show", json!(false));
        assert_eq!((preselected(&memory, &second), memory.show(&series)), ((1, -1), None));
        s.settings.set("video", "remember_per_show", json!(true));

        // "Forget choices for this show" in the menu of the series, and the way back.
        s.player.forget_show(series.clone());
        s.event("the note", |e| matches!(e, PlayerEvent::Forgotten { text, .. } if *text == english("ShowForgotten"))).await;
        assert_eq!((preselected(&memory, &second), memory.shows()), ((1, -1), 0));
        s.player.remember_show_again();
        s.player.ask("pause").await;
        assert_eq!((preselected(&memory, &second), memory.shows()), ((2, 4), 1));
        memory.forget_shows();
        assert_eq!((memory.show(&series), memory.shows()), (None, 0));
    });
}

#[test]
fn an_added_file_is_a_track_of_the_page() {
    tell(async |s| {
        let memory = s.player.memories();
        let (film, _file) = film(s);
        let source = film.media_sources.as_ref().unwrap()[0].id.clone();
        let source = source.as_deref();
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        let file = s.folder.0.join("Mine.en.srt");
        std::fs::write(&file, "1\n00:00:00,000 --> 00:00:59,000\nHello\n").unwrap();
        s.player.add_subtitles(vec![file]);
        s.until("the added file", |p| p.tracks.subtitles.iter().any(|t| t.chosen && t.index > 4)).await;
        let own = memory.own_tracks(&film, source);
        let index = own[0].index.unwrap();
        assert_eq!((own.len(), own[0].title.as_deref(), memory.own(&film, source)), (1, Some("Mine.en.srt"), OwnChoice::On(index)));
        assert_eq!((preselected(&memory, &film).1, memory.added_files().0), (index, 1));

        // Another one on the page: as if it was picked in the player.
        let picked = |index| Start { subtitle: Some(index), ..Start::from(film.clone()) };
        picked(-1).remember(&memory);
        assert_eq!((memory.own(&film, source), preselected(&memory, &film).1), (OwnChoice::Left, -1));
        picked(index).remember(&memory);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.until("the added file again", |p| p.cover.is_none() && p.tracks.subtitles.iter().any(|t| t.chosen && t.index == index)).await;

        // Another player of the same user finds all of it. (No two have the files at once.)
        s.player.close(std::time::Duration::from_secs(10));
        assert_eq!(memory.own(&film, source), OwnChoice::On(index), "no mpv is needed for the answer");
        let next = Player::new(s.session.clone(), options(&s.settings, &s.folder, false));
        let memory = next.memories();
        assert_eq!((memory.own(&film, source), memory.added_files().0), (OwnChoice::On(index), 1));
        next.remove_added_subtitles();
        next.ask("pause").await;
        assert_eq!((memory.own_tracks(&film, source).len(), memory.added_files()), (0, (0, 0)));
        next.close(std::time::Duration::from_secs(10));
    });
}
