//! Remote (YouTube) trailers (PLAY-028).
//!
//! A YouTube-only trailer plays in the native player through mpv's
//! ytdl hook when `yt-dlp` is available (next to the executable, in the mpv directory or on
//! `PATH`); otherwise it opens in the browser. The upstream `youtubePlayer` claims URLs that
//! contain `youtube.com`; other remote URLs have no player (`ErrorPlayerNotFound`).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use jellyfin_api::models::{BaseItemDto, MediaType, MediaUrl};

/// `youtubePlayer.canPlayUrl`: the URL contains `youtube.com` (case-insensitive). Short
/// `youtu.be` links are accepted too since yt-dlp resolves them identically.
pub fn is_youtube(url: &str) -> bool {
    let u = url.to_ascii_lowercase();
    u.contains("youtube.com") || u.contains("youtu.be/")
}

/// The video id `v` of a YouTube watch URL (`setCurrentSrc`), if present.
pub fn youtube_id(url: &str) -> Option<String> {
    let q = url.split_once('?')?.1;
    let q = q.split('#').next().unwrap_or(q);
    q.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == "v" && !v.is_empty()).then(|| v.to_string())
    })
}

fn exe_names() -> &'static [&'static str] {
    if cfg!(windows) { &["yt-dlp.exe", "youtube-dl.exe"] } else { &["yt-dlp", "youtube-dl"] }
}

/// First `yt-dlp` found in `dirs` (in order).
pub fn find_in(dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter().flat_map(|d| exe_names().iter().map(move |n| d.join(n))).find(|p| p.is_file())
}

/// Where yt-dlp is looked for: the executable's directory, `JELLYFIN_MPV_DIR`, then `PATH`.
fn search_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    v.extend(std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_owned)));
    if let Some(d) = std::env::var_os("JELLYFIN_MPV_DIR") {
        v.push(PathBuf::from(d));
    }
    if let Some(p) = std::env::var_os("PATH") {
        v.extend(std::env::split_paths(&p));
    }
    v
}

/// The yt-dlp executable used by mpv's ytdl hook (cached for the process).
pub fn ytdl_path() -> Option<&'static Path> {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOUND
        .get_or_init(|| {
            let p = find_in(&search_dirs());
            log::info!("yt-dlp: {}", p.as_deref().map(|p| p.display().to_string()).unwrap_or_else(|| "not found".into()));
            p
        })
        .as_deref()
}

/// Whether the native player can play this remote URL (YouTube with yt-dlp available).
pub fn can_play_url(url: &str) -> bool {
    is_youtube(url) && ytdl_path().is_some()
}

/// The URL item the web client builds for a remote trailer (`{Name, Url, MediaType: Video}`).
pub fn url_item(trailer: &MediaUrl, fallback_name: Option<&str>) -> Option<BaseItemDto> {
    let url = trailer.url.clone().filter(|u| !u.is_empty())?;
    Some(BaseItemDto {
        name: trailer.name.clone().or_else(|| fallback_name.map(str::to_string)),
        path: Some(url),
        media_type: Some(MediaType::Video),
        ..Default::default()
    })
}

/// Playback error key for a failed remote trailer. mpv reports yt-dlp failures only
/// as a load error, so the text is matched against yt-dlp's messages; anything else is the
/// generic YouTube playback error.
pub fn error_key(url: &str, message: &str) -> &'static str {
    if !is_youtube(url) {
        return "ErrorDefault";
    }
    let m = message.to_ascii_lowercase();
    if youtube_id(url).is_none() && !url.to_ascii_lowercase().contains("youtu.be/") || m.contains("incomplete youtube id") || m.contains("invalid") {
        "YoutubeBadRequest"
    } else if m.contains("unavailable") || m.contains("not found") || m.contains("404") || m.contains("removed") {
        "YoutubeNotFound"
    } else if m.contains("private") || m.contains("sign in") || m.contains("embed") || m.contains("blocked") || m.contains("403") {
        "YoutubeDenied"
    } else {
        "YoutubePlaybackError"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn youtube_urls() {
        assert!(is_youtube("https://www.YouTube.com/watch?v=abc"));
        assert!(is_youtube("https://youtu.be/abc"));
        assert!(!is_youtube("https://vimeo.com/1"));
        assert_eq!(youtube_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=5").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(youtube_id("https://www.youtube.com/watch"), None);
    }

    #[test]
    fn error_mapping() {
        let u = "https://www.youtube.com/watch?v=x";
        assert_eq!(error_key(u, "Video unavailable"), "YoutubeNotFound");
        assert_eq!(error_key(u, "Private video. Sign in"), "YoutubeDenied");
        assert_eq!(error_key(u, "loading failed"), "YoutubePlaybackError");
        assert_eq!(error_key("https://www.youtube.com/watch", "loading failed"), "YoutubeBadRequest");
        assert_eq!(error_key("https://vimeo.com/1", "x"), "ErrorDefault");
    }

    #[test]
    fn url_items_and_lookup() {
        let t = MediaUrl { name: Some("Trailer".into()), url: Some("https://www.youtube.com/watch?v=x".into()) };
        let it = url_item(&t, None).unwrap();
        assert!(it.id.is_none());
        assert_eq!(it.media_type, Some(MediaType::Video));
        assert!(url_item(&MediaUrl { name: None, url: None }, None).is_none());
        let dir = std::env::temp_dir().join(format!("jf-ytdl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(find_in(std::slice::from_ref(&dir)).is_none());
        std::fs::write(dir.join(exe_names()[0]), b"").unwrap();
        assert_eq!(find_in(std::slice::from_ref(&dir)), Some(dir.join(exe_names()[0])));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
