//! Which subtitle and audio track an item starts with. An index of -1 is Off.

use jellyfin_api::models::{MediaStream, MediaStreamType};

use crate::show::{TrackChoice, find, whole_dialogue};

/// Subtitle files added in Kurara have stream indexes from here on; the server never sees them.
pub const OWN_BASE: i32 = 1_000_000;

pub fn is_own(index: i32) -> bool {
    index >= OWN_BASE
}

/// What the item remembers of its added files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnChoice {
    None,
    /// This one is on.
    On(i32),
    /// The user turned it off or took another track: none turns itself on again.
    Left,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Picked,
    Own,
    Show,
    Carried,
    Default,
}

/// `index` None: the server's default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chosen {
    pub index: Option<i32>,
    pub from: Source,
}

impl Chosen {
    fn new(index: i32, from: Source) -> Self {
        Self { index: Some(index), from }
    }

    const DEFAULT: Self = Self { index: None, from: Source::Default };
}

/// An empty list means that the server has not named the streams yet.
fn has(streams: &[MediaStream], index: i32, kind: MediaStreamType) -> bool {
    streams.is_empty() || streams.iter().any(|s| s.index == Some(index) && s.r#type.as_ref() == Some(&kind))
}

/// The first that gives an answer: the user's pick for this start, the item's added file, the
/// show, the track carried over from the item before, the server's default. `streams` holds the
/// added files too, as subtitles.
pub fn choose_subtitle(picked: Option<i32>, own: OwnChoice, show: Option<&TrackChoice>, carried: Option<i32>, streams: &[MediaStream]) -> Chosen {
    if let Some(i) = picked {
        return Chosen::new(i, Source::Picked);
    }
    if let OwnChoice::On(i) = own
        && has(streams, i, MediaStreamType::Subtitle)
    {
        return Chosen::new(i, Source::Own);
    }
    let by_show = show.and_then(|c| match c {
        TrackChoice::Off => Some(-1),
        TrackChoice::Track(d) => find(d, streams, MediaStreamType::Subtitle),
        // No added file is on here.
        TrackChoice::Added { lang } => whole_dialogue(lang, streams),
    });
    if let Some(i) = by_show {
        return Chosen::new(i, Source::Show);
    }
    match carried {
        // An added file that is not on for this item is offered, never turned on by likeness.
        Some(i) if i < 0 || (!is_own(i) && has(streams, i, MediaStreamType::Subtitle)) => Chosen::new(i, Source::Carried),
        _ => Chosen::DEFAULT,
    }
}

/// As [`choose_subtitle`]. Audio is never off.
pub fn choose_audio(picked: Option<i32>, show: Option<&TrackChoice>, carried: Option<i32>, streams: &[MediaStream]) -> Chosen {
    if let Some(i) = picked {
        return Chosen::new(i, Source::Picked);
    }
    if let Some(TrackChoice::Track(d)) = show
        && let Some(i) = find(d, streams, MediaStreamType::Audio)
    {
        return Chosen::new(i, Source::Show);
    }
    match carried {
        Some(i) if i >= 0 && has(streams, i, MediaStreamType::Audio) => Chosen::new(i, Source::Carried),
        _ => Chosen::DEFAULT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::show::{TrackDesc, describe};
    use crate::show::tests::{stream, sub};

    const OWN: i32 = OWN_BASE + 17;

    fn streams() -> Vec<MediaStream> {
        vec![
            stream(MediaStreamType::Audio, 1, "jpn", "", "flac"),
            stream(MediaStreamType::Audio, 2, "eng", "", "aac"),
            sub(3, "eng", ""),
            MediaStream { is_forced: Some(true), ..sub(4, "jpn", "") },
            sub(5, "jpn", ""),
            sub(OWN, "jpn", ""),
        ]
    }

    /// Name; picked, own, show, carried; index, from.
    type Row = (&'static str, Option<i32>, OwnChoice, Option<TrackChoice>, Option<i32>, Option<i32>, Source);

    #[test]
    fn the_five_sources_in_order() {
        use OwnChoice::{Left, None as No, On};
        use Source::{Carried, Default as Server, Own, Picked, Show};
        let s = streams();
        let jpn = TrackChoice::Track(describe(&s[4], &s));
        let fre = TrackChoice::Track(TrackDesc { lang: "fre".into(), ..Default::default() });
        let added = |l: &str| TrackChoice::Added { lang: l.into() };
        let off = TrackChoice::Off;
        #[rustfmt::skip]
        let table: &[Row] = &[
            ("a pick wins over all",             Some(3),  On(OWN),     Some(jpn.clone()),  Some(5),   Some(3),   Picked),
            ("Off is a pick",                    Some(-1), On(OWN),     Some(jpn.clone()),  Some(5),   Some(-1),  Picked),
            ("the item's added file",            None,     On(OWN),     Some(jpn.clone()),  Some(3),   Some(OWN), Own),
            ("also when the show is off",        None,     On(OWN),     Some(off.clone()),  Some(-1),  Some(OWN), Own),
            ("its file is gone",                 None,     On(OWN + 1), Some(jpn.clone()),  Some(3),   Some(5),   Show),
            ("the show's track",                 None,     No,          Some(jpn.clone()),  Some(3),   Some(5),   Show),
            ("the show is off",                  None,     No,          Some(off.clone()),  Some(3),   Some(-1),  Show),
            ("the added file was left",          None,     Left,        Some(added("jpn")), Some(3),   Some(5),   Show),
            ("left, and nothing else known",     None,     Left,        None,               Some(OWN), None,      Server),
            ("added before, none here yet",      None,     No,          Some(added("jpn")), Some(3),   Some(5),   Show),
            ("added, no track of the language",  None,     No,          Some(added("fre")), Some(3),   Some(3),   Carried),
            ("the show's language is missing",   None,     No,          Some(fre.clone()),  Some(3),   Some(3),   Carried),
            ("carried over",                     None,     No,          None,               Some(3),   Some(3),   Carried),
            ("carried over: off",                None,     No,          None,               Some(-1),  Some(-1),  Carried),
            ("carried to a track not here",      None,     No,          None,               Some(9),   None,      Server),
            ("an added one is not carried",      None,     No,          None,               Some(OWN), None,      Server),
            ("nothing known",                    None,     No,          None,               None,      None,      Server),
        ];
        for (name, picked, own, show, carried, index, from) in table {
            assert_eq!(choose_subtitle(*picked, *own, show.as_ref(), *carried, &s), Chosen { index: *index, from: *from }, "{name}");
        }
    }

    #[test]
    fn audio_has_no_off_and_no_added_file() {
        use Source::*;
        let s = streams();
        let eng = TrackChoice::Track(describe(&s[1], &s));
        let of = |picked, show: Option<&TrackChoice>, carried| {
            let c = choose_audio(picked, show, carried, &s);
            (c.index, c.from)
        };
        assert_eq!(of(Some(1), Some(&eng), Some(1)), (Some(1), Picked));
        assert_eq!(of(None, Some(&eng), Some(1)), (Some(2), Show));
        assert_eq!(of(None, Some(&TrackChoice::Off), Some(1)), (Some(1), Carried));
        assert_eq!(of(None, Some(&TrackChoice::Added { lang: "eng".into() }), None), (None, Default));
        assert_eq!(of(None, None, Some(-1)), (None, Default));
    }

    #[test]
    fn a_carried_index_must_be_a_track_of_the_same_kind() {
        let s = streams();
        assert_eq!(choose_subtitle(None, OwnChoice::None, None, Some(1), &s), Chosen::DEFAULT);
        assert_eq!(choose_audio(None, None, Some(3), &s), Chosen::DEFAULT);
    }

    /// In place of an added file: the whole dialogue, whatever the tracks are called.
    #[test]
    fn an_added_file_is_replaced_by_the_whole_dialogue() {
        let added = TrackChoice::Added { lang: "ja".into() };
        let of = |s: &[MediaStream]| choose_subtitle(None, OwnChoice::None, Some(&added), None, s).index;
        let forced = MediaStream { is_forced: Some(true), ..sub(2, "jpn", "") };
        let sdh = MediaStream { is_hearing_impaired: Some(true), ..sub(3, "jpn", "") };
        assert_eq!(of(&[forced.clone(), sdh.clone(), sub(4, "jpn", "Commentary"), sub(5, "jpn", "Netflix")]), Some(5));
        assert_eq!(of(&[forced.clone(), sdh, sub(4, "jpn", "Commentary")]), Some(3));
        assert_eq!(of(&[sub(1, "eng", ""), forced]), Some(2), "better than another language");
    }

    /// The server has not answered yet: an index is believed, a description finds nothing.
    #[test]
    fn without_a_list_of_streams() {
        let jpn = TrackChoice::Track(TrackDesc { lang: "jpn".into(), ..Default::default() });
        assert_eq!(choose_subtitle(None, OwnChoice::On(OWN), None, None, &[]), Chosen::new(OWN, Source::Own));
        assert_eq!(choose_subtitle(None, OwnChoice::None, Some(&jpn), Some(3), &[]), Chosen::new(3, Source::Carried));
        assert_eq!(choose_audio(None, Some(&jpn), None, &[]), Chosen::DEFAULT);
    }
}
