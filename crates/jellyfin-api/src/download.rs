//! Offline downloads: the request side of the download manager.
//!
//! * [`Client::original_url`] / [`Client::converted_video_url`] / [`Client::converted_audio_url`]
//!   build the media URLs (no access token in the URL: the request carries the `Authorization`
//!   header, so URLs can be logged).
//! * [`Client::open_download`] starts a streaming `GET` with an optional `Range: bytes=n-` resume
//!   and `If-Range` validator.
//! * [`resume_plan`] decides from the response whether the bytes append to the `.part` file,
//!   restart it, or the file is already complete (pure, unit tested).

use reqwest::Method;

use crate::generated::api::{GetAudioStreamByContainerParams, GetSubtitleParams, GetVideoStreamByContainerParams};
use crate::{Client, Error, QueryValue, Result};

/// Fixed-container transcode settings of a "Converted" download.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ConvertOptions {
    /// Media source (version) to convert; `None` = the default.
    pub media_source_id: Option<String>,
    /// Container of the output file (`mkv`, `mp4`, `mp3`, …).
    pub container: String,
    /// `h264` or `hevc` (video only).
    pub video_codec: String,
    /// `aac`, `mp3`, `opus`, …
    pub audio_codec: String,
    /// Total bitrate budget in bits/s (video + audio).
    pub max_bitrate: u32,
    /// Audio bitrate in bits/s.
    pub audio_bitrate: u32,
    /// Maximum height of the video (`None` = source).
    pub max_height: Option<u32>,
    /// Audio stream to keep (`None` = the default).
    pub audio_stream_index: Option<i32>,
    /// Maximum audio channels (2 = stereo).
    pub max_audio_channels: u32,
}

impl ConvertOptions {
    /// Video bitrate left after the audio.
    pub fn video_bitrate(&self) -> u32 {
        self.max_bitrate.saturating_sub(self.audio_bitrate).max(200_000)
    }
}

/// What to do with a response to a (possibly ranged) download request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumePlan {
    /// Append to the `.part` file at this offset (206 with a matching `Content-Range`).
    Append { offset: u64, total: Option<u64> },
    /// Truncate the `.part` file and write from 0 (a 200: the server ignored or refused the
    /// range, or the `If-Range` validator no longer matches).
    Restart { total: Option<u64> },
    /// 416 with the full size equal to the bytes on disk: nothing left to fetch.
    Complete { total: u64 },
    /// 416 for any other size: the part is unusable, fetch again without a range.
    RetryFromZero,
}

/// `Range` header value resuming at `offset`.
pub fn range_header(offset: u64) -> String {
    format!("bytes={offset}-")
}

/// Parse `Content-Range: bytes start-end/total` (`total` may be `*`). Returns (start, end, total).
pub fn parse_content_range(v: &str) -> Option<(u64, u64, Option<u64>)> {
    let v = v.trim();
    let rest = v.strip_prefix("bytes")?.trim_start();
    let (range, total) = rest.split_once('/')?;
    let total = match total.trim() {
        "*" => None,
        t => Some(t.parse().ok()?),
    };
    let (s, e) = range.trim().split_once('-')?;
    Some((s.trim().parse().ok()?, e.trim().parse().ok()?, total))
}

/// The unsatisfied-range form `bytes */total` of a 416.
fn parse_unsatisfied_total(v: &str) -> Option<u64> {
    v.trim().strip_prefix("bytes")?.trim_start().strip_prefix("*/")?.trim().parse().ok()
}

/// Decide how to continue from the response status and headers. `offset` = bytes already in the
/// `.part` file (0 = nothing requested with a range).
pub fn resume_plan(offset: u64, status: u16, content_range: Option<&str>, content_length: Option<u64>) -> ResumePlan {
    match status {
        206 => match content_range.and_then(parse_content_range) {
            Some((start, _end, total)) if start == offset => ResumePlan::Append { offset, total },
            // A range we did not ask for: start over without one.
            _ => ResumePlan::RetryFromZero,
        },
        416 => match content_range.and_then(parse_unsatisfied_total) {
            Some(total) if total == offset && offset > 0 => ResumePlan::Complete { total },
            _ => ResumePlan::RetryFromZero,
        },
        _ => ResumePlan::Restart { total: content_length },
    }
}

/// The validator to send with `If-Range`: a strong ETag (weak ones are not allowed there), else
/// the Last-Modified date.
pub fn if_range_validator(etag: Option<&str>, last_modified: Option<&str>) -> Option<String> {
    match etag.map(str::trim) {
        Some(e) if !e.is_empty() && !e.starts_with("W/") => Some(e.to_owned()),
        _ => last_modified.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned),
    }
}

impl Client {
    /// `GET /Items/{id}/Download`: the original file, byte-identical (no token in the URL).
    pub fn original_url(&self, item_id: &str) -> String {
        self.url(&format!("/Items/{}/Download", crate::encode_path(item_id)), &[])
    }

    /// A progressive transcode of a video to `opts.container` (`/Videos/{id}/stream.{container}`).
    pub fn converted_video_url(&self, item_id: &str, opts: &ConvertOptions) -> String {
        let device_id = self.device().device_id;
        let p = GetVideoStreamByContainerParams {
            r#static: Some(false),
            media_source_id: opts.media_source_id.clone(),
            device_id: Some(device_id),
            video_codec: Some(opts.video_codec.clone()),
            audio_codec: Some(opts.audio_codec.clone()),
            video_bit_rate: Some(opts.video_bitrate().min(i32::MAX as u32) as i32),
            audio_bit_rate: Some(opts.audio_bitrate.min(i32::MAX as u32) as i32),
            max_height: opts.max_height.map(|h| h as i32),
            audio_stream_index: opts.audio_stream_index,
            max_audio_channels: Some(opts.max_audio_channels.max(1) as i32),
            enable_auto_stream_copy: Some(false),
            allow_video_stream_copy: Some(false),
            allow_audio_stream_copy: Some(false),
            copy_timestamps: Some(false),
            // Subtitles go to separate files.
            subtitle_method: None,
            ..Default::default()
        };
        let mut q: Vec<(&'static str, String)> = Vec::new();
        p.push(&mut q);
        self.url(&format!("/Videos/{}/stream.{}", crate::encode_path(item_id), crate::encode_path(&opts.container)), &q)
    }

    /// A progressive transcode of an audio item (`/Audio/{id}/stream.{container}`).
    pub fn converted_audio_url(&self, item_id: &str, opts: &ConvertOptions) -> String {
        let p = GetAudioStreamByContainerParams {
            r#static: Some(false),
            media_source_id: opts.media_source_id.clone(),
            device_id: Some(self.device().device_id),
            audio_codec: Some(opts.audio_codec.clone()),
            audio_bit_rate: Some(opts.audio_bitrate.min(i32::MAX as u32) as i32),
            max_audio_channels: Some(opts.max_audio_channels.max(1) as i32),
            enable_auto_stream_copy: Some(false),
            allow_audio_stream_copy: Some(false),
            ..Default::default()
        };
        let mut q: Vec<(&'static str, String)> = Vec::new();
        p.push(&mut q);
        self.url(&format!("/Audio/{}/stream.{}", crate::encode_path(item_id), crate::encode_path(&opts.container)), &q)
    }

    /// A subtitle stream as a file in `format` (`srt`, `vtt`, `ass`, …):
    /// `/Videos/{id}/{mediaSourceId}/Subtitles/{index}/0/Stream.{format}`.
    pub fn subtitle_file_url(&self, item_id: &str, media_source_id: &str, index: i32, format: &str) -> String {
        let p = GetSubtitleParams::default();
        let mut q: Vec<(&'static str, String)> = Vec::new();
        p.push(&mut q);
        self.url(
            &format!(
                "/Videos/{}/{}/Subtitles/{}/0/Stream.{}",
                crate::encode_path(item_id),
                crate::encode_path(media_source_id),
                index.to_query(),
                crate::encode_path(format)
            ),
            &q,
        )
    }

    /// An item image (`/Items/{id}/Images/{type}`), at most `max_width` wide.
    pub fn image_file_url(&self, item_id: &str, image_type: &str, tag: Option<&str>, max_width: u32) -> String {
        let mut q: Vec<(&'static str, String)> = vec![("maxWidth", max_width.to_string()), ("quality", "90".into())];
        if let Some(t) = tag {
            q.push(("tag", t.to_owned()));
        }
        self.url(&format!("/Items/{}/Images/{}", crate::encode_path(item_id), crate::encode_path(image_type)), &q)
    }

    /// Start a streaming download of `url` with the `Authorization` header. `resume_from` > 0
    /// sends `Range: bytes=<n>-` (and `If-Range` with `validator` when known). Any status other
    /// than 2xx / 416 is an [`Error::Status`].
    pub async fn open_download(&self, url: &str, resume_from: u64, validator: Option<&str>) -> Result<reqwest::Response> {
        let mut rb = self
            .http()
            .request(Method::GET, url)
            .header("Authorization", self.auth_header())
            // Byte-identical files: no transparent decompression of the media.
            .header("Accept-Encoding", "identity");
        if resume_from > 0 {
            rb = rb.header("Range", range_header(resume_from));
            if let Some(v) = validator {
                rb = rb.header("If-Range", v);
            }
        }
        let resp = rb.send().await?;
        let status = resp.status();
        if status.is_success() || status.as_u16() == 416 {
            return Ok(resp);
        }
        let body = resp.text().await.unwrap_or_default();
        Err(Error::Status { status, body: body.chars().take(300).collect() })
    }
}

/// Header helpers for a download response.
pub fn header_str<'a>(resp: &'a reqwest::Response, name: &str) -> Option<&'a str> {
    resp.headers().get(name).and_then(|v| v.to_str().ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DeviceInfo, normalize_address};

    fn client() -> Client {
        let c = Client::new(DeviceInfo { client: "C".into(), device: "D".into(), device_id: "dev1".into(), version: "1".into() }).unwrap();
        c.set_base_url(normalize_address("http://127.0.0.1:8096").unwrap());
        c.set_token(Some("secret".into()));
        c
    }

    #[test]
    fn parses_content_ranges() {
        assert_eq!(parse_content_range("bytes 100-199/1000"), Some((100, 199, Some(1000))));
        assert_eq!(parse_content_range("bytes 0-0/*"), Some((0, 0, None)));
        assert_eq!(parse_content_range(" bytes  5-9/10 "), Some((5, 9, Some(10))));
        assert_eq!(parse_content_range("items 1-2/3"), None);
        assert_eq!(parse_content_range("bytes x-2/3"), None);
        assert_eq!(parse_unsatisfied_total("bytes */1000"), Some(1000));
        assert_eq!(range_header(42), "bytes=42-");
    }

    #[test]
    fn resume_plans() {
        // The server honoured the range.
        assert_eq!(resume_plan(500, 206, Some("bytes 500-999/1000"), Some(500)), ResumePlan::Append { offset: 500, total: Some(1000) });
        // A different start than asked: unusable.
        assert_eq!(resume_plan(500, 206, Some("bytes 0-999/1000"), Some(1000)), ResumePlan::RetryFromZero);
        assert_eq!(resume_plan(500, 206, None, Some(1000)), ResumePlan::RetryFromZero);
        // Range ignored or If-Range mismatch: a full 200 restarts the part.
        assert_eq!(resume_plan(500, 200, None, Some(1000)), ResumePlan::Restart { total: Some(1000) });
        assert_eq!(resume_plan(0, 200, None, None), ResumePlan::Restart { total: None });
        // Everything already on disk.
        assert_eq!(resume_plan(1000, 416, Some("bytes */1000"), None), ResumePlan::Complete { total: 1000 });
        // The part is longer than the file (it changed on the server).
        assert_eq!(resume_plan(1200, 416, Some("bytes */1000"), None), ResumePlan::RetryFromZero);
        assert_eq!(resume_plan(10, 416, None, None), ResumePlan::RetryFromZero);
    }

    #[test]
    fn if_range_prefers_strong_etags() {
        assert_eq!(if_range_validator(Some("\"abc\""), Some("Tue, 01 Dec 2026 10:00:00 GMT")).as_deref(), Some("\"abc\""));
        assert_eq!(if_range_validator(Some("W/\"abc\""), Some("Tue, 01 Dec 2026 10:00:00 GMT")).as_deref(), Some("Tue, 01 Dec 2026 10:00:00 GMT"));
        assert_eq!(if_range_validator(None, None), None);
        assert_eq!(if_range_validator(Some(""), Some(" ")), None);
    }

    #[test]
    fn builds_download_urls_without_the_token() {
        let c = client();
        assert_eq!(c.original_url("abc"), "http://127.0.0.1:8096/Items/abc/Download");
        let o = ConvertOptions {
            container: "mkv".into(),
            video_codec: "h264".into(),
            audio_codec: "aac".into(),
            max_bitrate: 4_192_000,
            audio_bitrate: 192_000,
            max_height: Some(720),
            max_audio_channels: 2,
            media_source_id: Some("ms".into()),
            audio_stream_index: Some(2),
        };
        assert_eq!(o.video_bitrate(), 4_000_000);
        let u = c.converted_video_url("abc", &o);
        assert!(u.starts_with("http://127.0.0.1:8096/Videos/abc/stream.mkv?"), "{u}");
        for part in ["static=false", "videoCodec=h264", "audioCodec=aac", "videoBitRate=4000000", "audioBitRate=192000", "maxHeight=720", "deviceId=dev1", "mediaSourceId=ms", "audioStreamIndex=2", "maxAudioChannels=2"] {
            assert!(u.contains(part), "{part} missing in {u}");
        }
        assert!(!u.contains("secret") && !u.to_ascii_lowercase().contains("apikey"));
        let a = c.converted_audio_url("t1", &ConvertOptions { container: "mp3".into(), audio_codec: "mp3".into(), audio_bitrate: 192_000, max_audio_channels: 2, ..Default::default() });
        assert!(a.starts_with("http://127.0.0.1:8096/Audio/t1/stream.mp3?") && a.contains("audioBitRate=192000"), "{a}");
        assert_eq!(c.subtitle_file_url("abc", "ms", 3, "srt"), "http://127.0.0.1:8096/Videos/abc/ms/Subtitles/3/0/Stream.srt");
        assert_eq!(c.image_file_url("abc", "Primary", Some("t"), 600), "http://127.0.0.1:8096/Items/abc/Images/Primary?maxWidth=600&quality=90&tag=t");
    }

    #[test]
    fn ranged_requests_carry_auth_and_range() {
        let c = client();
        let rb = c.http().get(c.original_url("x")).header("Authorization", c.auth_header()).header("Range", range_header(7));
        let r = rb.build().unwrap();
        assert_eq!(r.headers().get("Range").unwrap(), "bytes=7-");
        assert!(r.headers().get("Authorization").unwrap().to_str().unwrap().contains("Token=\"secret\""));
    }
}
