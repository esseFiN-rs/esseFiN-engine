//! The texts of the lists: episodes, tracks, entries of a playlist, programs.

use std::borrow::Cow;

use jellyfin_api::models::{BaseItemDto, ImageType};

use super::sections::{Look, Section};
use crate::jellyfin::cards::{self, CardModel, CardOptions};
use crate::jellyfin::mediainfo::{self, Chip, Ctx, Options};
use crate::jellyfin::session::Session;
use crate::jellyfin::{images, items, spoilers};
use crate::text::{self, format};

/// One line of a list. Ticks, hearts and progress are read from the item.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Line {
    /// The number of a track, the time of a program.
    pub before: String,
    pub title: String,
    pub subtitle: String,
    /// The length.
    pub after: String,
    pub overview: String,
    /// Facts about an episode; `true` with a star.
    pub facts: Vec<(String, bool)>,
    pub picture: Option<String>,
    /// The soft colours: until the picture is here, or in place of one that is hidden.
    pub picture_hash: Option<String>,
}

/// `width`: of the picture, in points; `scale`: pixels to a point.
pub fn episode_line(session: &Session, episode: &BaseItemDto, width: f64, scale: f64, c: &Ctx) -> Line {
    let hidden = session.is_hidden(episode);
    let e = session.covered(episode, false, c.tr_args);
    let tag = images::select_item_image(episode, &ImageType::Primary).map(|p| p.tag);
    Line {
        title: items::display_name(&e, true, false, &|n| (c.tr_args)("ValueSpecialEpisodeName", &[n])),
        // That it is hidden stands on its own page, and not a whole season full of it.
        overview: if hidden { String::new() } else { text::plain_text(e.overview.as_deref().unwrap_or_default()) },
        facts: facts(mediainfo::primary(&e, Options::list_inline(), c)),
        picture: images::item_image_url(&session.client, episode, ImageType::Primary, (width * scale).ceil() as u32).filter(|_| !hidden),
        picture_hash: tag.and_then(|tag| images::item_blurhash(episode, &ImageType::Primary, &tag)),
        ..Default::default()
    }
}

fn facts(chips: Vec<Chip>) -> Vec<(String, bool)> {
    let one = |c| match c {
        Chip::Star(t) => (t, true),
        Chip::Text(t) | Chip::OfficialRating(t) | Chip::EndsAt(t) | Chip::Missing(t) | Chip::Attribute(t) => (t, false),
        Chip::Critic { value, .. } => (format!("{value}%"), false),
        Chip::ClosedCaptions => ("CC".into(), false),
    };
    chips.into_iter().map(one).filter(|(t, _)| !t.is_empty()).collect()
}

/// `artists`: as [`Look::Tracks`] says.
pub fn track_line(track: &BaseItemDto, artists: bool, locale: &str) -> Line {
    let names = || track.artist_items.iter().flatten().filter_map(|a| a.name.as_deref()).collect::<Vec<_>>().join(" / ");
    Line {
        before: track.index_number.map(|n| n.to_string()).unwrap_or_default(),
        title: track.name.clone().unwrap_or_default(),
        subtitle: if artists { names() } else { String::new() },
        after: length(track, locale),
        ..Default::default()
    }
}

/// The heading over a disc.
pub fn disc_title(track: &BaseItemDto, tr_args: &dyn Fn(&str, &[&str]) -> String) -> String {
    tr_args("ValueDiscNumber", &[&track.parent_index_number.unwrap_or(1).to_string()])
}

pub fn playlist_line(session: &Session, entry: &BaseItemDto, c: &Ctx) -> Line {
    let e = session.covered(entry, true, c.tr_args);
    let artist = e.album_artist.clone().or_else(|| e.artists.as_ref()?.first().cloned());
    Line { title: e.name.clone().unwrap_or_default(), subtitle: artist.or(e.series_name.clone()).unwrap_or_default(), after: length(&e, c.locale), ..Default::default() }
}

fn length(item: &BaseItemDto, locale: &str) -> String {
    item.run_time_ticks.filter(|t| *t > 0).map(|t| format::display_running_time(t, locale)).unwrap_or_default()
}

/// "Show - Pilot", "Monday, Jan 5, 8:00 PM   Channel One", with the sign of the channel.
pub fn schedule_line(session: &Session, program: &BaseItemDto, scale: f64, locale: &str) -> Line {
    let name = program.name.clone().unwrap_or_default();
    let episode = program.episode_title.as_ref().filter(|_| program.is_series == Some(true));
    let zone = format::local_offset_now();
    let start = program.start_date.as_deref().and_then(|s| format::parse_iso8601(s, true, zone));
    let when = start.map(|t| format!("{}, {}", t.with_timezone(&zone).format("%A, %b %-d"), format::display_time(t, locale)));
    let facts: Vec<String> = [when, program.channel_name.clone().filter(|c| !c.is_empty())].into_iter().flatten().collect();
    Line {
        title: episode.map(|e| format!("{name} - {e}")).unwrap_or(name),
        subtitle: facts.join("   "),
        picture: images::channel_image_url(&session.client, program, Some(56.0), scale),
        ..Default::default()
    }
}

/// "8:00 PM", "Show", "Pilot".
pub fn guide_line(program: &BaseItemDto, locale: &str) -> Line {
    Line {
        before: program.start_date.as_deref().map(|s| format::display_time_iso(s, locale)).unwrap_or_default(),
        title: program.name.clone().unwrap_or_default(),
        subtitle: program.episode_title.clone().unwrap_or_default(),
        ..Default::default()
    }
}

/// The cards of these items, with episodes covered that must not say too much. `width`: of a
/// card, in points; `scale`: pixels to a point. `with_season`: they are of several seasons.
pub fn item_cards(session: &Session, items: &[BaseItemDto], options: &CardOptions, with_season: bool, width: f64, scale: f64, c: &Ctx) -> Vec<CardModel> {
    let options = CardOptions { width, scale_factor: scale, ..options.clone() };
    let covered: Vec<BaseItemDto> = items.iter().map(|i| session.covered(i, with_season, c.tr_args)).map(Cow::into_owned).collect();
    let (_, mut models) = cards::build_all(&session.client, &covered, &options, c.locale, c.now, c.tr_args);
    for (model, item) in models.iter_mut().zip(items).filter(|(_, item)| session.is_hidden(item)) {
        spoilers::soften(model, item);
    }
    models
}

impl Section {
    /// Its cards, for the looks that have some. `item`: the one the page is about.
    pub fn card_models(&self, session: &Session, item: &BaseItemDto, width: f64, scale: f64, c: &Ctx) -> Vec<CardModel> {
        match &self.look {
            Look::Cards | Look::Grid => item_cards(session, &self.row.items, &self.row.card, self.part != super::sections::Part::MoreFromSeason, width, scale, c),
            Look::People(people) => people.iter().map(|e| cards::person_card(&session.client, &e.person, e.line(c.tr_args), width, scale)).collect(),
            Look::Scenes(chapters) => chapters.iter().enumerate().map(|(i, ch)| cards::chapter_card(&session.client, item, i, ch, width, scale, c.locale)).collect(),
            _ => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use jellyfin_api::models::{BaseItemKind as K, NameGuidPair};

    use super::*;

    #[test]
    fn a_track() {
        let artist = |n: &str| NameGuidPair { name: Some(n.into()), id: None };
        let t = BaseItemDto { name: Some("Song".into()), index_number: Some(3), run_time_ticks: Some(1_850_000_000), artist_items: Some(vec![artist("A"), artist("B")]), ..Default::default() };
        let l = track_line(&t, true, "en-US");
        assert_eq!((l.before.as_str(), l.title.as_str(), l.subtitle.as_str(), l.after.as_str()), ("3", "Song", "A / B", "3:05"));
        assert_eq!(track_line(&t, false, "en-US").subtitle, "");
        assert_eq!(disc_title(&BaseItemDto { parent_index_number: Some(2), ..t }, &|k, a| format!("{k}{a:?}")), "ValueDiscNumber[\"2\"]");
    }

    #[test]
    fn a_program_of_the_guide() {
        let p = BaseItemDto { r#type: Some(K::Program), name: Some("Show".into()), episode_title: Some("Pilot".into()), start_date: Some("2026-01-05T20:00:00Z".into()), ..Default::default() };
        let l = guide_line(&p, "en-US");
        assert!(l.before.ends_with('M') && (l.title.as_str(), l.subtitle.as_str()) == ("Show", "Pilot"), "{l:?}");
    }

    #[test]
    fn facts_of_an_episode() {
        let chips = vec![Chip::Text("24m".into()), Chip::Star("8.1".into()), Chip::Critic { value: 90, fresh: true }, Chip::ClosedCaptions, Chip::Text(String::new())];
        assert_eq!(facts(chips), [("24m".to_owned(), false), ("8.1".into(), true), ("90%".into(), false), ("CC".into(), false)]);
    }
}
