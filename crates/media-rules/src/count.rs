//! Which track the words of an episode are counted from (`2026-12-26-study.md`, B3).

use jellyfin_api::models::{MediaStream, MediaStreamType};

use crate::ids::lang;
use crate::show::describe;
use crate::tracks::is_own;

/// A track that may hold the Japanese text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub index: i32,
    /// It says no language: only its text tells.
    pub check: bool,
    /// Pictures: they count once they were read.
    pub pictures: bool,
}

/// The candidates of an episode, best first: a track with all the dialogue before one with only
/// signs; an added file (`chosen` first), an external track, one inside the file; pictures; and
/// tracks without a language last. `streams` holds the added files too.
pub fn candidates(streams: &[MediaStream], chosen: Option<i32>) -> Vec<Candidate> {
    let mut all: Vec<_> = streams
        .iter()
        .filter(|s| s.r#type == Some(MediaStreamType::Subtitle))
        .filter_map(|s| {
            let index = s.index.filter(|i| *i >= 0)?;
            let language = lang(s.language.as_deref().unwrap_or_default());
            let check = language.is_empty();
            // (A region stays: "jpn-jp".)
            if !check && language.split('-').next() != Some("jpn") {
                return None;
            }
            let codec = s.codec.as_deref().unwrap_or_default().to_ascii_lowercase();
            let text = matches!(codec.as_str(), "subrip" | "srt" | "webvtt" | "vtt" | "mov_text" | "text" | "ass" | "ssa");
            let pictures = matches!(codec.as_str(), "hdmv_pgs_subtitle" | "pgssub" | "sup" | "dvd_subtitle" | "dvdsub" | "vobsub");
            if !text && !pictures {
                return None;
            }
            let from = match index {
                i if is_own(i) => u8::from(chosen != Some(i)),
                _ if s.is_external == Some(true) => 2,
                _ => 3,
            };
            let place = (check, pictures, describe(s, streams).forced, from, s.is_default != Some(true), index);
            Some((place, Candidate { index, check, pictures }))
        })
        .collect();
    all.sort_by_key(|(place, _)| *place);
    all.into_iter().map(|(_, c)| c).collect()
}

/// An item with a Japanese audio or subtitle track (`streams` with the added files).
pub fn has_japanese(streams: &[MediaStream]) -> bool {
    streams.iter().any(|s| {
        matches!(s.r#type, Some(MediaStreamType::Audio | MediaStreamType::Subtitle)) && lang(s.language.as_deref().unwrap_or_default()).split('-').next() == Some("jpn")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::show::tests::{stream, sub};
    use crate::tracks::OWN_BASE;

    fn order(streams: &[MediaStream], chosen: Option<i32>) -> Vec<i32> {
        candidates(streams, chosen).iter().map(|c| c.index).collect()
    }

    #[test]
    fn the_best_text_comes_first() {
        let own = |n: i32| MediaStream { is_external: Some(true), ..sub(OWN_BASE + n, "jpn", "a.srt") };
        let external = |s: MediaStream| MediaStream { is_external: Some(true), ..s };
        let streams = [
            stream(MediaStreamType::Audio, 1, "jpn", "", "aac"),
            sub(2, "eng", ""),
            sub(3, "", ""),
            stream(MediaStreamType::Subtitle, 4, "jpn", "", "PGSSUB"),
            sub(5, "ja", "Signs & Songs"),
            sub(6, "ja-JP", ""),
            MediaStream { is_default: Some(true), ..sub(7, "jpn", "") },
            external(sub(8, "jpn", "")),
            external(MediaStream { is_forced: Some(true), ..sub(9, "jpn", "") }),
            own(1),
            own(2),
            stream(MediaStreamType::Subtitle, 10, "jpn", "", "eia_608"),
        ];
        assert_eq!(order(&streams, None), [OWN_BASE + 1, OWN_BASE + 2, 8, 7, 6, 9, 5, 4, 3]);
        assert_eq!(order(&streams, Some(OWN_BASE + 2))[..2], [OWN_BASE + 2, OWN_BASE + 1]);
        let c = candidates(&streams, None);
        assert!(c.iter().all(|c| c.check == (c.index == 3) && c.pictures == (c.index == 4)));
    }

    #[test]
    fn nothing_japanese_gives_nothing() {
        assert!(order(&[sub(2, "eng", ""), sub(3, "chi", "")], None).is_empty());
        assert!(has_japanese(&[stream(MediaStreamType::Audio, 1, "ja", "", "aac")]));
        assert!(has_japanese(&[sub(3, "jpn", "")]));
        assert!(!has_japanese(&[sub(3, "", ""), stream(MediaStreamType::Video, 0, "jpn", "", "h264")]));
    }
}
