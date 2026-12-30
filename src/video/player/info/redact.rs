//! The single censor that every value of the playback info goes through before it is shown or
//! copied: no tokens and no passwords.

/// Options that may hold credentials or headers: never read, shown or copied.
pub const DENYLIST: &[&str] =
    &["http-header-fields", "cookies-file", "ytdl-raw-options", "http-proxy", "stream-lavf-o", "demuxer-lavf-o"];

/// Whether a property or option (`options/<name>`, `option-info/<name>/…`) is on the denylist.
pub fn is_denied(name: &str) -> bool {
    let base = name.strip_prefix("options/").or_else(|| name.strip_prefix("option-info/")).unwrap_or(name);
    let base = base.split('/').next().unwrap_or(base);
    DENYLIST.contains(&base)
}

/// Remove auth tokens (every `crate::video::core::without_tokens` marker) and URL user info
/// (`user:pass@`) from a value.
pub fn redact(s: &str) -> String {
    let s = crate::video::core::without_tokens(s);
    strip_userinfo(&s)
}

/// `scheme://user:pass@host` → `scheme://host` (proxy-style credentials).
fn strip_userinfo(s: &str) -> String {
    if !s.contains("://") || !s.contains('@') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find("://") {
        let (head, tail) = rest.split_at(p + 3);
        out.push_str(head);
        let end = tail.find(|c: char| c == '/' || c == '?' || c == '#' || c.is_whitespace()).unwrap_or(tail.len());
        let authority = &tail[..end];
        match authority.rfind('@') {
            Some(at) => out.push_str(&authority[at + 1..]),
            None => out.push_str(authority),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOK: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn every_marker_is_censored() {
        for marker in [
            "api_key=",
            "api_key%3D",
            "ApiKey=",
            "ApiKey%3D",
            "X-MediaBrowser-Token=",
            "X-MediaBrowser-Token%3D",
            "X-Emby-Token=",
            "X-Emby-Token%3D",
            "AccessToken=",
            "Token=\"",
        ] {
            let s = format!("https://srv/Videos/1/stream?{marker}{TOK}&Static=true");
            let r = redact(&s);
            assert!(!r.contains(TOK), "{marker}: {r}");
        }
        let header = format!(r#"Authorization: MediaBrowser Client="App", Device="PC", DeviceId="abc", Version="2", Token="{TOK}""#);
        assert!(!redact(&header).contains(TOK));
    }

    #[test]
    fn user_info_is_removed() {
        assert_eq!(redact("http://user:secret@proxy.local:3128/x"), "http://proxy.local:3128/x");
        assert_eq!(redact("no url here @ all"), "no url here @ all");
        assert_eq!(redact("a https://h/p b"), "a https://h/p b");
    }

    #[test]
    fn denylist() {
        assert!(is_denied("http-header-fields"));
        assert!(is_denied("options/http-proxy"));
        assert!(is_denied("option-info/demuxer-lavf-o/default-value"));
        assert!(!is_denied("options/hwdec"));
    }
}
