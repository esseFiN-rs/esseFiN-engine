//! From a subtitle file, of this computer or of the server, to a track of a video.

use std::rc::Rc;

use jellyfin_api::models::{BaseItemDto, BaseItemKind, MediaSourceInfo, MediaStream};
use subtitle_files::lines;
use subtitle_files::names::{Kind, Lang, Trust, Want, parse, rank_names};
use subtitle_files::open::{Bad, Limits, Opened, TextFile, open};

use super::desk::Desk;
use super::snapshot::PlayerEvent;
use crate::video::own_subtitles::{self as own, Added, From};
use crate::video::{show_memory, subtitle_offset};

/// One file that can become a track.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub name: String,
    pub kind: Kind,
    pub data: Vec<u8>,
    /// What the server says of its file.
    pub lang: Option<String>,
    pub from: From,
}

/// What a file holds that can become a track.
fn found_in(opened: Opened) -> Vec<Found> {
    let text = |t: TextFile| Found { name: t.name, kind: t.kind, data: t.text.into_bytes(), lang: None, from: From::File };
    match opened {
        Opened::Text(t) => vec![text(t)],
        Opened::Picture { name, data } => vec![Found { name, kind: Kind::Pgs, data, lang: None, from: From::File }],
        Opened::Many(all) => all.into_iter().map(text).collect(),
    }
}

/// Why nothing came of it, as a text key.
fn problem(bad: Bad) -> &'static str {
    match bad {
        Bad::TooBig => "SubTooBig",
        Bad::Empty => "SubEmpty",
        Bad::Nothing => "SubArchiveNone",
        Bad::Archive => "SubArchiveBad",
    }
}

/// Opens a file or an archive, beside the player's thread.
pub async fn unpack(name: &str, data: Vec<u8>) -> Result<Vec<Found>, &'static str> {
    let name = name.to_owned();
    let opened = tokio::task::spawn_blocking(move || open(&name, data, &Limits::default())).await;
    opened.unwrap_or(Err(Bad::Archive)).map(found_in).map_err(problem)
}

/// The episode or film, as file names are read for it.
pub fn want(item: &BaseItemDto, source: &MediaSourceInfo) -> Want {
    let number = |n: Option<i32>| n.and_then(|n| u32::try_from(n).ok());
    let episode = number(item.index_number).filter(|_| item.r#type == Some(BaseItemKind::Episode));
    let file = source.path.as_deref().and_then(|p| p.rsplit(['/', '\\']).next());
    Want {
        season: episode.map_or(0, |_| number(item.parent_index_number).unwrap_or(1)),
        episode: episode.unwrap_or(0),
        media_name: file.or(source.name.as_deref()).map(str::to_owned),
        ..Default::default()
    }
}

/// The file for the video, or the order to ask in when that is not clear.
#[derive(Debug, PartialEq)]
pub enum Pick {
    This(usize),
    Ask(Vec<usize>),
}

pub fn choose<S: AsRef<str>>(names: &[S], want: &Want) -> Pick {
    if names.len() == 1 {
        return Pick::This(0);
    }
    let ranked = rank_names(names, want);
    for trust in [Trust::Sure, Trust::Likely] {
        let fits: Vec<usize> = ranked.iter().filter(|r| r.1 == trust).map(|r| r.0).collect();
        match fits[..] {
            [] => {}
            [one] => return Pick::This(one),
            _ => break,
        }
    }
    Pick::Ask(ranked.into_iter().map(|r| r.0).collect())
}

/// The language: by the name, else by what the file says.
fn language(f: &Found) -> Option<String> {
    let langs = parse(&f.name).langs;
    let named = langs.iter().find(|l| **l == Lang::Ja).or(langs.first()).copied();
    let said = || lines::language(f.kind, std::str::from_utf8(&f.data).ok().filter(|_| f.kind.is_text())?);
    named.or_else(said).map(|l| l.code().to_owned())
}

impl Desk {
    /// What plays can have an added file: a video of the server.
    pub fn takes_files(&self) -> bool {
        self.now().is_some_and(|n| n.is_video() && !n.is_live() && n.item.id.is_some()) && self.ctx.who().is_some()
    }

    /// Stores a file for a video, turns it on and says so (`said`: a text key, or nothing). Its
    /// track, and whether it is a new one.
    pub async fn put(self: &Rc<Self>, item: &BaseItemDto, source: Option<&str>, file: Found, said: &str) -> Option<(i32, bool)> {
        let lang = file.lang.clone().or_else(|| language(&file));
        let added = Added { name: file.name, lang, kind: file.kind, data: file.data, from: file.from };
        let before: Vec<i32> = own::kept(&self.ctx, item, source).iter().map(|k| k.index).collect();
        match own::add(&self.ctx, item, source, added).await {
            Ok(index) => {
                self.turn_on(item, source, index, said, true);
                let new = !before.contains(&index);
                if new && self.now().is_some_and(|n| n.item.id == item.id) {
                    self.match_added(index);
                }
                Some((index, new))
            }
            Err(e) => {
                log::warn!("subtitle file: {e}");
                self.tell(PlayerEvent::Say(self.tr("SubDropBad")));
                None
            }
        }
    }

    /// An added file becomes the subtitles of its item, at once if that still plays. `by_user`: the
    /// user chose it, so the show remembers it.
    pub fn turn_on(self: &Rc<Self>, item: &BaseItemDto, source: Option<&str>, index: i32, said: &str, by_user: bool) {
        own::chosen(&self.ctx, item, source, index);
        let Some(now) = self.now().filter(|n| n.item.id == item.id) else { return };
        let here = |s: &MediaStream| s.index == Some(index);
        if !now.source.media_streams.iter().flatten().any(here)
            && let Some(s) = own::streams(&self.ctx, item, now.source.id.as_deref()).into_iter().find(here)
        {
            self.ctx.playback.add_stream(s);
        }
        if by_user {
            show_memory::subtitle_chosen(&self.ctx, index);
            self.last_subtitle.set(Some(index));
        }
        self.ctx.playback.set_subtitle_stream_index(index);
        self.ctx.set_second_line(-1);
        if by_user {
            show_memory::second_chosen(&self.ctx, -1, true);
        }
        self.refresh_tracks_soon();
        subtitle_offset::track_changed(&self.ctx);
        if by_user {
            self.match_turned_on(index);
        }
        if !said.is_empty() {
            self.flash("subtitles", &self.tr(said));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_for_the_episode() {
        let want = Want { season: 1, episode: 5, ..Default::default() };
        let names = ["Show - 04.srt", "Show - 05.srt", "Show - 06.srt"];
        assert_eq!(choose(&names, &want), Pick::This(1));
        assert_eq!(choose(&["anything.srt"], &want), Pick::This(0), "a single file is taken as it is");
        let Pick::Ask(order) = choose(&["Show - 04.srt", "Show - 05.srt", "Show - 05.ass"], &want) else { panic!("two fit") };
        assert_eq!(order.len(), 3);
        assert_eq!(order[2], 0, "those that fit first");
        assert!(matches!(choose(&["Show - 01.srt", "Show - 02.srt"], &want), Pick::Ask(_)));
    }

    #[test]
    fn what_a_name_is_read_for() {
        let m = MediaSourceInfo { path: Some(r"D:\TV\Show S02E03.mkv".into()), name: Some("1080p".into()), ..Default::default() };
        let e = BaseItemDto { r#type: Some(BaseItemKind::Episode), index_number: Some(3), parent_index_number: Some(2), ..Default::default() };
        let w = want(&e, &m);
        assert_eq!((w.season, w.episode, w.media_name.as_deref()), (2, 3, Some("Show S02E03.mkv")));
        let film = BaseItemDto { r#type: Some(BaseItemKind::Movie), index_number: Some(1), ..Default::default() };
        assert_eq!((want(&film, &m).season, want(&film, &m).episode), (0, 0));
    }

    #[test]
    fn the_language_of_a_file() {
        let f = |name: &str, text: &str| Found { name: name.into(), kind: Kind::of(name), data: text.as_bytes().to_vec(), lang: None, from: From::File };
        let srt = |line: &str| format!("1\n00:00:01,000 --> 00:00:02,000\n{line}\n\n2\n00:00:03,000 --> 00:00:04,000\n{line}\n");
        assert_eq!(language(&f("Show - 05.ja.srt", "")).as_deref(), Some("jpn"));
        assert_eq!(language(&f("x.srt", &srt("今日は学校に行きます。"))).as_deref(), Some("jpn"));
        assert_eq!(language(&f("x.srt", &srt("What is this and where are you going?"))).as_deref(), Some("eng"));
        assert_eq!(language(&f("x.srt", &srt("Zażółć gęślą jaźń"))), None);
        assert_eq!(language(&f("x.sup", "PG")), None);
    }
}
