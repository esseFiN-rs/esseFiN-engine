//! "Look for downloads": the info file beside a media file says which item it is.

use serde_json::Value;

/// The part that new info files carry: `"KuraraDownload": {"quality": "720p", "bytes": 1234}`. The
/// length is there when a conversion is finished; that of an original is in its source.
pub const KEY: &str = "KuraraDownload";

#[derive(Clone, Debug, PartialEq)]
pub struct FoundItem {
    pub id: String,
    pub server: String,
    /// `original` or the id of a preset.
    pub quality: String,
    /// The file is the one that Kurara wrote. Else it may be somebody's own: it is only listed.
    pub sure: bool,
}

/// A media file beside an info: its ending and length.
#[derive(Clone, Copy, Debug)]
pub struct Media<'a> {
    pub ext: &'a str,
    pub len: u64,
}

/// A conversion that an item may have been given: id, ending and expected bytes.
#[derive(Clone, Copy, Debug)]
pub struct Made<'a> {
    pub id: &'a str,
    pub ext: &'a str,
    pub bytes: u64,
}

/// What `info` (the saved item) says about the media files beside it: which of them it means, and
/// what that is.
pub fn read_info(info: &Value, media: &[Media], presets: &[Made]) -> Option<(usize, FoundItem)> {
    let text = |k: &str| info.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    let (id, server) = (text("Id")?, text("ServerId")?);
    if info.get("IsFolder").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let note = |k: &str| info.get(KEY).and_then(|n| n.get(k));
    let said = note("quality").and_then(Value::as_str);
    let written = note("bytes").and_then(Value::as_u64);
    let sources = || info.get("MediaSources").and_then(Value::as_array).into_iter().flatten();
    let size = |s: &Value| s.get("Size").and_then(Value::as_u64);
    // (A path without an ending, or none: any container.)
    let ending = |s: &Value| s.get("Path").and_then(Value::as_str).and_then(|p| p.rsplit(['/', '\\']).next()?.rsplit_once('.')).map(|(_, e)| e.to_owned());
    // The nearest preset with this ending: by how many times the size is off.
    let nearest = |m: &Media| {
        let off = |b: u64| (m.len as f64 / b as f64).ln().abs();
        presets.iter().filter(|p| p.bytes > 0 && p.ext.eq_ignore_ascii_case(m.ext)).min_by(|a, b| off(a.bytes).total_cmp(&off(b.bytes))).map(|p| (p.id, off(p.bytes)))
    };
    let one = |m: &Media| -> (bool, String) {
        let whole = sources().any(|s| size(s) == Some(m.len) && ending(s).is_none_or(|e| e.eq_ignore_ascii_case(m.ext)));
        let preset = said.filter(|q| *q != "original").and_then(|q| presets.iter().find(|p| p.id == q));
        match (said, preset) {
            (_, Some(p)) => (p.ext.eq_ignore_ascii_case(m.ext) && written == Some(m.len), p.id.to_owned()),
            // An older info does not say what was asked for.
            (None, _) if !whole => (false, nearest(m).map_or("original", |n| n.0).to_owned()),
            _ => (whole, "original".to_owned()),
        }
    };
    let all: Vec<(usize, &Media, (bool, String))> = media.iter().enumerate().filter(|m| m.1.len > 0).map(|(i, m)| (i, m, one(m))).collect();
    let (i, _, (sure, quality)) = all.iter().find(|m| m.2.0).or_else(|| all.first())?;
    Some((*i, FoundItem { id, server, quality: quality.clone(), sure: *sure }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads() {
        let presets = [("1080p", 8000), ("720p", 4000), ("480p", 1500)].map(|(id, bytes)| Made { id, ext: "mkv", bytes });
        let info = json!({"Id": "a", "ServerId": "s", "MediaSources": [{"Size": 50_000, "Path": "/m/A.b/Heat.MKV"}]});
        let mkv = |len| Media { ext: "mkv", len };
        let q = |info: &Value, m: Media| read_info(info, &[m], &presets).map(|f| (f.1.quality, f.1.sure)).unwrap();
        let of = |q: &str, sure| (q.to_owned(), sure);
        // An older info: the original by its exact size; a conversion is only a guess.
        assert_eq!((q(&info, mkv(50_000)), q(&info, mkv(4100)), q(&info, mkv(1000)), q(&info, mkv(20_000))), (of("original", true), of("720p", false), of("480p", false), of("1080p", false)));
        // The same length in another container, or another length: somebody else's.
        assert_eq!(q(&info, Media { ext: "mp4", len: 50_000 }), of("original", false));
        let mut said = info.clone();
        said[KEY] = json!({"quality": "original"});
        assert_eq!((q(&said, mkv(50_000)), q(&said, mkv(49_999))), (of("original", true), of("original", false)));
        said[KEY] = json!({"quality": "480p"});
        assert_eq!(q(&said, mkv(50_000)), of("480p", false));
        said[KEY] = json!({"quality": "480p", "bytes": 1501});
        assert_eq!((q(&said, mkv(1501)), q(&said, mkv(1500)), q(&said, Media { ext: "avi", len: 1501 })), (of("480p", true), of("480p", false), of("480p", false)));
        // Several with the same name: the one that fits, wherever it stands.
        let two = [Media { ext: "avi", len: 7 }, mkv(50_000)];
        assert_eq!(read_info(&info, &two, &presets).map(|f| (f.0, f.1.sure)), Some((1, true)));
        assert_eq!(read_info(&info, &two[..1], &presets).map(|f| (f.0, f.1.sure)), Some((0, false)));
        assert_eq!(read_info(&info, &[mkv(0)], &presets), None);
        assert_eq!(read_info(&json!({"Id": "a"}), &[mkv(5)], &presets), None);
        assert_eq!(read_info(&json!({"Id": "a", "ServerId": "s", "IsFolder": true}), &[mkv(5)], &presets), None);
        assert_eq!(read_info(&json!([1]), &[mkv(5)], &presets), None);
    }
}
