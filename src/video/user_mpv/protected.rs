//! Options the app must control (spec "Protected options"). In the editors they are shown
//! greyed out with "Managed by esseFiN"; when mpv loads the user's `mpv.conf` they are
//! dropped (top level and inside profiles).

use super::conf::{ConfDoc, Kind};

/// `(option, i18n key of why the app controls it)`.
pub const PROTECTED: &[(&str, &str)] = &[
    ("vo", "MpvConfWhy_Vo"),
    ("wid", "MpvConfWhy_Wid"),
    ("gpu-context", "MpvConfWhy_GpuContext"),
    ("d3d11-output-mode", "MpvConfWhy_D3d11OutputMode"),
    ("d3d11-composition-size", "MpvConfWhy_D3d11OutputMode"),
    ("input-default-bindings", "MpvConfWhy_InputDefaultBindings"),
    ("input-builtin-bindings", "MpvConfWhy_InputBuiltinBindings"),
    ("input-vo-keyboard", "MpvConfWhy_InputVoKeyboard"),
    ("config", "MpvConfWhy_Config"),
    ("config-dir", "MpvConfWhy_ConfigDir"),
    ("idle", "MpvConfWhy_Idle"),
    ("keep-open", "MpvConfWhy_KeepOpen"),
    ("force-window", "MpvConfWhy_ForceWindow"),
    ("terminal", "MpvConfWhy_Terminal"),
    ("msg-level", "MpvConfWhy_MsgLevel"),
    ("log-file", "MpvConfWhy_LogFile"),
    ("input-ipc-server", "MpvConfWhy_InputIpcServer"),
    ("load-scripts", "MpvConfWhy_LoadScripts"),
    ("scripts", "MpvConfWhy_LoadScripts"),
    ("script", "MpvConfWhy_LoadScripts"),
    ("include", "MpvConfWhy_Include"),
    ("player-operation-mode", "MpvConfWhy_PlayerOperationMode"),
    // mpv's watch-later state lives in the profile cache and is never used to resume: Jellyfin
    // decides where playback starts.
    ("resume-playback", "MpvConfWhy_ResumePlayback"),
    ("watch-later-dir", "MpvConfWhy_WatchLaterDir"),
    ("watch-later-directory", "MpvConfWhy_WatchLaterDir"),
];

/// mpv's built-in profiles that set protected options (`etc/builtin.conf`): `encoding` (vo=lavc,
/// ao=lavc, keep-open, load-scripts), `libmpv` (config, idle, terminal, input bindings) and the
/// pseudo-GUI ones (force-window, idle, terminal, player-operation-mode).
pub const PROTECTED_PROFILES: &[&str] = &["encoding", "libmpv", "pseudo-gui", "builtin-pseudo-gui"];

pub fn is_protected_profile(name: &str) -> bool {
    PROTECTED_PROFILES.contains(&name.trim())
}

/// A `profile=` value without the protected built-in profiles: `(the rest, the removed names)`.
pub fn safe_profiles(value: &str) -> (String, Vec<String>) {
    let mut keep = Vec::new();
    let mut removed = Vec::new();
    for p in value.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        if is_protected_profile(p) {
            removed.push(p.to_owned());
        } else {
            keep.push(p);
        }
    }
    (keep.join(","), removed)
}

/// A warning for an option whose value would change what the app controls (`profile=encoding`).
pub fn value_warning(name: &str, value: Option<&str>) -> Option<super::Msg> {
    if name.trim_start_matches("--") != "profile" {
        return None;
    }
    let (_, removed) = safe_profiles(value?);
    (!removed.is_empty()).then(|| super::Msg::new("MpvConfProtectedProfile", &[&removed.join(", ")]))
}

/// List-option suffixes (`vo-append`, `scripts-add`, …): the base option decides.
const LIST_SUFFIXES: &[&str] = &["-append", "-add", "-pre", "-set", "-clr", "-remove", "-del", "-toggle"];

/// The option an option name sets: `--no-x` → `x`, `x-append` → `x`.
pub fn base_name(name: &str) -> &str {
    let n = name.trim_start_matches("--");
    let n = n.strip_prefix("no-").filter(|b| is_listed(b)).unwrap_or(n);
    for s in LIST_SUFFIXES {
        if let Some(b) = n.strip_suffix(s)
            && is_listed(b)
        {
            return b;
        }
    }
    n
}

fn is_listed(name: &str) -> bool {
    PROTECTED.iter().any(|(n, _)| *n == name)
}

/// Why the app controls `name` (an i18n key), or `None` when the user may set it.
pub fn reason(name: &str) -> Option<&'static str> {
    let b = base_name(name);
    PROTECTED.iter().find(|(n, _)| *n == b).map(|(_, r)| *r)
}

pub fn is_protected(name: &str) -> bool {
    reason(name).is_some()
}

/// The `mpv.conf` mpv should load: protected option lines become comments (line numbers stay
/// the same for mpv's messages), `profile=` lines lose the protected built-in profiles. Returns
/// the text and the dropped `(line, option)` pairs.
pub fn filter(doc: &ConfDoc) -> (String, Vec<(usize, String)>) {
    let mut out = String::new();
    let mut dropped = Vec::new();
    for (i, l) in doc.lines.iter().enumerate() {
        match &l.kind {
            Kind::Option(o) if is_protected(&o.name) => {
                dropped.push((i, o.name.clone()));
                out.push_str("# [managed by esseFiN] ");
                out.push_str(l.raw.trim_start());
            }
            Kind::Option(o) if o.name.trim_start_matches("--") == "profile" && value_warning(&o.name, o.value.as_deref()).is_some() => {
                let (rest, removed) = safe_profiles(o.value.as_deref().unwrap_or_default());
                dropped.push((i, format!("profile={}", removed.join(","))));
                if rest.is_empty() {
                    out.push_str("# [managed by esseFiN] ");
                    out.push_str(l.raw.trim_start());
                } else {
                    out.push_str(&l.raw[..super::conf::lead(&l.raw)]);
                    out.push_str("profile=");
                    out.push_str(&rest);
                }
            }
            _ => out.push_str(&l.raw),
        }
        out.push_str(&l.eol);
    }
    (out, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_reasons() {
        assert!(is_protected("vo"));
        assert!(is_protected("--wid"));
        assert!(is_protected("no-config"));
        assert!(is_protected("scripts-append"));
        assert!(is_protected("script"));
        assert!(is_protected("vo-add"));
        assert!(!is_protected("volume"));
        assert!(!is_protected("vo-null-fps"));
        assert!(!is_protected("no-osc"));
        assert!(!is_protected("gpu-api"));
        assert!(reason("idle").is_some_and(|r| r.starts_with("MpvConfWhy_")));
    }

    #[test]
    fn every_reason_is_translated() {
        let i = crate::text::Texts::with_os_locale(Some("en-us"), Some("en-US"));
        for (n, k) in PROTECTED {
            assert_ne!(i.tr(k), *k, "{n}: {k} has no English text");
        }
    }

    #[test]
    fn filter_drops_top_level_and_profile_options() {
        let doc = ConfDoc::parse("vo=gpu-next\nvolume=50\n[hq]\nprofile-desc=x\n  wid=5\nscale=ewa_lanczos\n[default]\nno-config\r\n");
        let (text, dropped) = filter(&doc);
        assert_eq!(
            text,
            "# [managed by esseFiN] vo=gpu-next\nvolume=50\n[hq]\nprofile-desc=x\n# [managed by esseFiN] wid=5\nscale=ewa_lanczos\n[default]\n# [managed by esseFiN] no-config\r\n"
        );
        assert_eq!(dropped, vec![(0, "vo".to_string()), (4, "wid".to_string()), (7, "no-config".to_string())]);
        assert_eq!(ConfDoc::parse(&text).options_in(None).len(), 1);
    }

    #[test]
    fn protected_builtin_profiles_are_dropped() {
        assert!(is_protected("resume-playback") && is_protected("watch-later-dir"));
        let doc = ConfDoc::parse("profile=encoding\nprofile=fast,libmpv\n[mine]\n  profile=pseudo-gui\nprofile=high-quality\n");
        let (text, dropped) = filter(&doc);
        assert_eq!(
            text,
            "# [managed by esseFiN] profile=encoding\nprofile=fast\n[mine]\n# [managed by esseFiN] profile=pseudo-gui\nprofile=high-quality\n"
        );
        assert_eq!(dropped.iter().map(|d| d.0).collect::<Vec<_>>(), vec![0, 1, 3]);
        assert!(value_warning("profile", Some("high-quality")).is_none());
        assert!(value_warning("profile", Some("gpu-hq,encoding")).is_some());
        assert!(value_warning("volume", Some("encoding")).is_none());
    }
}
