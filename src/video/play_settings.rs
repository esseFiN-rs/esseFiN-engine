//! What a play needs to know of the settings (PLAY-032, DESK-160): read when an item starts.

use jellyfin_api::models::UserConfiguration;

use super::device_profile::ProfileSettings;
use super::manager::PlaySettings;
use super::world::World;
use crate::settings::user::skip_lengths;

/// The switches of the account that the player follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Switches {
    pub next_episode: bool,
    pub remember_audio: bool,
    pub remember_subtitles: bool,
    pub default_audio: bool,
}

/// As the server has them. One that is missing is on, as in Jellyfin itself
/// (`UserConfiguration.cs`).
pub fn switches(cfg: Option<&UserConfiguration>) -> Switches {
    let on = |f: fn(&UserConfiguration) -> Option<bool>| cfg.and_then(f).unwrap_or(true);
    Switches {
        next_episode: on(|c| c.enable_next_episode_auto_play),
        remember_audio: on(|c| c.remember_audio_selections),
        remember_subtitles: on(|c| c.remember_subtitle_selections),
        default_audio: on(|c| c.play_default_audio_track),
    }
}

/// The settings as they are now.
pub fn read(ctx: &World) -> PlaySettings {
    let s = &ctx.settings;
    let b = |key: &str| s.get_bool("video", key);
    let (user, app) = (&ctx.session.settings, ctx.app());
    let switches = switches(ctx.session.user.configuration.as_ref());
    let max = if app.enable_automatic_bitrate_detection(true, "Video") { None } else { Some(app.max_streaming_bitrate(true, "Video") as i32) };
    let (skip_back_ms, skip_forward_ms) = skip_lengths(Some(user));
    PlaySettings {
        profile: ProfileSettings {
            always_force_transcode: b("always_force_transcode"),
            audio_channels: Some(s.get_string("audio", "channels")).filter(|c| !c.is_empty()).unwrap_or_else(|| "2.0".into()),
            allow_transcode_to_hevc: b("allow_transcode_to_hevc"),
            prefer_transcode_to_h265: b("prefer_transcode_to_h265"),
            force_transcode_dovi: b("force_transcode_dovi"),
            force_transcode_hdr: b("force_transcode_hdr"),
            force_transcode_hi10p: b("force_transcode_hi10p"),
            force_transcode_hevc: b("force_transcode_hevc"),
            force_transcode_av1: b("force_transcode_av1"),
            force_transcode_4k: b("force_transcode_4k"),
            // -1: the screen's width (PREF-110).
            max_video_width: match app.max_video_width() {
                -1 => Some(ctx.screen_width.get()),
                w => Some(w as i32),
            }
            .filter(|w| *w > 0),
            limit_supported_video_resolution: app.limit_supported_video_resolution(),
            preferred_transcode_video_codec: Some(app.preferred_transcode_video_codec()).filter(|c| !c.is_empty()),
            preferred_transcode_audio_codec: Some(app.preferred_transcode_video_audio_codec()).filter(|c| !c.is_empty()),
            max_streaming_bitrate: max,
            // (PREF-101/104/125/126/128/132/133/140, PREF-135/175/177)
            allowed_audio_channels: user.allowed_audio_channels().parse().ok().filter(|c: &i32| *c > 0),
            disable_vbr_audio: app.disable_vbr_audio(),
            enable_dts: app.enable_dts(),
            enable_true_hd: app.enable_true_hd(),
            always_remux_flac: app.always_remux_flac(),
            always_remux_mp3: app.always_remux_mp3(),
            prefer_fmp4: user.prefer_fmp4_hls_container(),
            limit_segment_length: user.limit_segment_length(),
            // (Japanese study, stage 3: it does not ask for picture subtitles as tracks.)
            render_pgs: app.get("subtitlerenderpgs", None).as_deref() == Some("true")
                && !matches!(app.get("subtitleburnin", None).as_deref(), Some("allcomplexformats" | "onlyimageformats")),
        },
        max_streaming_bitrate: max,
        always_burn_in: app.always_burn_in_subtitle_when_transcoding(),
        enable_cinema_mode: user.enable_cinema_mode(),
        enable_next_episode_autoplay: switches.next_episode,
        remember_audio: switches.remember_audio,
        remember_subtitles: switches.remember_subtitles,
        skip_back_ms,
        skip_forward_ms,
        resume_back_secs: user.resume_back_secs(),
        default_speed: s.get_f64("video", "default_playback_speed").unwrap_or(1.0),
        saved_volume: app.get("volume", None).and_then(|v| v.parse().ok()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_switch_is_on() {
        let cfg = |v: Option<bool>| UserConfiguration {
            enable_next_episode_auto_play: v,
            remember_audio_selections: v,
            remember_subtitle_selections: v,
            play_default_audio_track: v,
            ..Default::default()
        };
        let all = |on| Switches { next_episode: on, remember_audio: on, remember_subtitles: on, default_audio: on };
        for (stored, on) in [(None, true), (Some(true), true), (Some(false), false)] {
            assert_eq!(switches(Some(&cfg(stored))), all(on), "{stored:?}");
        }
        assert_eq!(switches(None), all(true));
    }
}
