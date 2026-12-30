//! Track selection rules (PLAY-053, PLAY-054, PLAY-056, PLAY-057).

use jellyfin_api::models::{MediaStream, MediaStreamType, SubtitleDeliveryMethod};

fn of_type<'a>(streams: &'a [MediaStream], kind: &MediaStreamType) -> Vec<&'a MediaStream> {
    streams.iter().filter(|s| s.r#type.as_ref() == Some(kind)).collect()
}

/// Pick the stream in `new_streams` that best matches the previously selected one (PLAY-053).
///
/// Score: same codec +1, same relative index +1, same display title +2, same language (not "und") +2.
/// Returns the best index with score ≥ 3. A previous index of -1 carries over Off (-1) for subtitles.
pub fn rank_stream(
    prev_streams: &[MediaStream],
    prev_index: i32,
    new_streams: &[MediaStream],
    kind: MediaStreamType,
) -> Option<i32> {
    if prev_index == -1 {
        return (kind == MediaStreamType::Subtitle).then_some(-1);
    }
    let prev_of_type = of_type(prev_streams, &kind);
    let prev_rel = prev_of_type.iter().position(|s| s.index == Some(prev_index))?;
    let prev = prev_of_type[prev_rel];
    let mut best: Option<(i32, i32)> = None;
    for (rel, s) in of_type(new_streams, &kind).into_iter().enumerate() {
        let mut score = 0;
        if s.codec.is_some() && s.codec == prev.codec {
            score += 1;
        }
        if rel == prev_rel {
            score += 1;
        }
        if s.display_title.is_some() && s.display_title == prev.display_title {
            score += 2;
        }
        if let (Some(a), Some(b)) = (&s.language, &prev.language) {
            if a != "und" && a == b {
                score += 2;
            }
        }
        if score >= 3 && best.is_none_or(|(b, _)| score > b) {
            best = Some((score, s.index.unwrap_or(-1)));
        }
    }
    best.map(|(_, i)| i)
}

/// What switching subtitles requires (PLAY-056).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtitleSwitch {
    /// Select inside the player.
    ClientSide,
    /// Re-request PlaybackInfo / restart the stream with this SubtitleStreamIndex.
    ChangeStream(i32),
}

fn delivery(streams: &[MediaStream], index: i32) -> Option<SubtitleDeliveryMethod> {
    streams.iter().find(|s| s.index == Some(index)).and_then(|s| s.delivery_method.clone())
}

pub fn subtitle_switch(streams: &[MediaStream], current: i32, new: i32, transcoding: bool) -> SubtitleSwitch {
    let cur = (current >= 0).then(|| delivery(streams, current)).flatten();
    let cur_burned = matches!(cur, Some(SubtitleDeliveryMethod::Encode))
        || (transcoding && matches!(cur, Some(SubtitleDeliveryMethod::Embed)));
    if new < 0 {
        return if cur_burned { SubtitleSwitch::ChangeStream(-1) } else { SubtitleSwitch::ClientSide };
    }
    let client_side = match delivery(streams, new) {
        Some(SubtitleDeliveryMethod::External) | Some(SubtitleDeliveryMethod::Hls) => true,
        Some(SubtitleDeliveryMethod::Embed) => !transcoding,
        _ => false,
    };
    if client_side {
        if cur_burned { SubtitleSwitch::ChangeStream(-1) } else { SubtitleSwitch::ClientSide }
    } else {
        SubtitleSwitch::ChangeStream(new)
    }
}

/// Next audio index when cycling (wraps; None with ≤ 1 stream) (PLAY-057).
pub fn cycle_audio(streams: &[MediaStream], current: i32) -> Option<i32> {
    let audio = of_type(streams, &MediaStreamType::Audio);
    if audio.len() <= 1 {
        return None;
    }
    let pos = audio.iter().position(|s| s.index == Some(current)).map(|p| p + 1).unwrap_or(0);
    audio[pos % audio.len()].index
}

/// Next subtitle index when cycling: streams in order, then Off (-1), then the first (PLAY-057).
pub fn cycle_subtitle(streams: &[MediaStream], current: i32) -> Option<i32> {
    let subs = of_type(streams, &MediaStreamType::Subtitle);
    if subs.is_empty() {
        return None;
    }
    match subs.iter().position(|s| s.index == Some(current)) {
        Some(p) if p + 1 < subs.len() => subs[p + 1].index,
        Some(_) => Some(-1),
        None => subs[0].index,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(index: i32, kind: MediaStreamType, lang: &str, codec: &str, title: &str) -> MediaStream {
        MediaStream {
            index: Some(index),
            r#type: Some(kind),
            language: Some(lang.into()),
            codec: Some(codec.into()),
            display_title: Some(title.into()),
            ..Default::default()
        }
    }

    #[test]
    fn picks_preferred_audio_language_across_episodes() {
        use MediaStreamType::Audio;
        let prev = vec![s(1, Audio, "eng", "aac", "English AAC"), s(2, Audio, "jpn", "flac", "Japanese FLAC")];
        let next = vec![s(1, Audio, "jpn", "flac", "Japanese FLAC"), s(2, Audio, "eng", "aac", "English AAC")];
        assert_eq!(rank_stream(&prev, 2, &next, Audio), Some(1));
        // Only relative index matches → below threshold.
        let other = vec![s(5, Audio, "fra", "ac3", "French"), s(6, Audio, "deu", "dts", "German")];
        assert_eq!(rank_stream(&prev, 2, &other, Audio), None);
        assert_eq!(rank_stream(&prev, -1, &next, MediaStreamType::Subtitle), Some(-1));
    }

    #[test]
    fn subtitle_mode_switch_rules() {
        let mut ext = s(3, MediaStreamType::Subtitle, "eng", "srt", "English");
        ext.delivery_method = Some(SubtitleDeliveryMethod::External);
        let mut emb = s(4, MediaStreamType::Subtitle, "eng", "ass", "English ASS");
        emb.delivery_method = Some(SubtitleDeliveryMethod::Embed);
        let mut enc = s(5, MediaStreamType::Subtitle, "eng", "pgssub", "PGS");
        enc.delivery_method = Some(SubtitleDeliveryMethod::Encode);
        let streams = vec![ext, emb, enc];
        assert_eq!(subtitle_switch(&streams, -1, 3, false), SubtitleSwitch::ClientSide);
        assert_eq!(subtitle_switch(&streams, -1, 4, false), SubtitleSwitch::ClientSide);
        assert_eq!(subtitle_switch(&streams, -1, 4, true), SubtitleSwitch::ChangeStream(4));
        assert_eq!(subtitle_switch(&streams, -1, 5, false), SubtitleSwitch::ChangeStream(5));
        assert_eq!(subtitle_switch(&streams, 5, 3, false), SubtitleSwitch::ChangeStream(-1));
        assert_eq!(subtitle_switch(&streams, 5, -1, false), SubtitleSwitch::ChangeStream(-1));
        assert_eq!(subtitle_switch(&streams, 3, -1, false), SubtitleSwitch::ClientSide);
    }

    #[test]
    fn cycling() {
        use MediaStreamType::*;
        let st = vec![s(1, Audio, "eng", "aac", "a"), s(2, Audio, "jpn", "aac", "b"), s(3, Subtitle, "eng", "srt", "c"), s(4, Subtitle, "jpn", "srt", "d")];
        assert_eq!(cycle_audio(&st, 2), Some(1));
        assert_eq!(cycle_subtitle(&st, 3), Some(4));
        assert_eq!(cycle_subtitle(&st, 4), Some(-1));
        assert_eq!(cycle_subtitle(&st, -1), Some(3));
        assert_eq!(cycle_audio(&st[..1], 1), None);
    }
}
