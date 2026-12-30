//! The latest mpv value per property name, filled from asynchronous replies and observation
//! events (never from a synchronous read), and the typed accessors the page builders use.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use mpv::Node;

/// Read access to mpv values (implemented by [`Replies`] and by test fakes).
pub trait PropSource {
    /// The last good value of a property (a node read whole).
    fn node(&self, name: &str) -> Option<&Node>;
    /// Whether a *top-level* property exists in this mpv (`property-list`); true while the list
    /// is unknown.
    fn has(&self, name: &str) -> bool;

    fn f64(&self, name: &str) -> Option<f64> {
        self.node(name).and_then(Node::as_f64).filter(|v| v.is_finite())
    }
    fn i64(&self, name: &str) -> Option<i64> {
        self.node(name).and_then(Node::as_i64)
    }
    fn bool(&self, name: &str) -> Option<bool> {
        self.node(name).and_then(Node::as_bool)
    }
    fn str(&self, name: &str) -> Option<&str> {
        self.node(name).and_then(Node::as_str).filter(|s| !s.is_empty())
    }
    /// A sub-field of a node property (`video-params` → `max-luma`); missing means absent.
    fn at(&self, name: &str, key: &str) -> Option<&Node> {
        self.node(name)?.get(key)
    }
    fn at_f64(&self, name: &str, key: &str) -> Option<f64> {
        self.at(name, key).and_then(Node::as_f64).filter(|v| v.is_finite())
    }
    fn at_i64(&self, name: &str, key: &str) -> Option<i64> {
        self.at(name, key).and_then(Node::as_i64)
    }
    fn at_str(&self, name: &str, key: &str) -> Option<&str> {
        self.at(name, key).and_then(Node::as_str).filter(|s| !s.is_empty())
    }
    fn at_bool(&self, name: &str, key: &str) -> Option<bool> {
        self.at(name, key).and_then(Node::as_bool)
    }
    /// `options/<name>` as text (numbers and flags formatted the way mpv prints them).
    fn option(&self, name: &str) -> Option<String> {
        if super::redact::is_denied(name) {
            return None;
        }
        node_text(self.node(&format!("options/{name}"))?)
    }
}

/// A node as mpv-style text: strings as is, flags yes/no, numbers without trailing zeros.
pub fn node_text(n: &Node) -> Option<String> {
    Some(match n {
        Node::String(s) => s.clone(),
        Node::Flag(b) => if *b { "yes" } else { "no" }.to_string(),
        Node::Int(i) => i.to_string(),
        Node::Double(d) => {
            let s = format!("{d:.6}");
            let s = s.trim_end_matches('0').trim_end_matches('.');
            if s.is_empty() || s == "-" { "0".into() } else { s.to_string() }
        }
        Node::Array(a) => a.iter().filter_map(node_text).collect::<Vec<_>>().join(","),
        // Object settings lists (`vo`, `gpu-context`, `vf`…): their names.
        Node::Map(m) => m.get("name").and_then(Node::as_str)?.to_string(),
        Node::Bytes(_) | Node::None => return None,
    })
}

/// Replies by property name with their arrival time.
#[derive(Default)]
pub struct Replies {
    values: HashMap<String, (Node, Instant)>,
    /// `property-list` (top-level names).
    list: Option<std::rc::Rc<HashSet<String>>>,
}

impl Replies {
    /// Store a good value; `Node::None` (unavailable) removes it.
    pub fn set(&mut self, name: &str, value: Node) {
        if value.is_none() {
            self.values.remove(name);
            return;
        }
        if name == "property-list"
            && let Some(a) = value.as_array()
        {
            self.list = Some(std::rc::Rc::new(a.iter().filter_map(|n| n.as_str().map(str::to_owned)).collect()));
        }
        match self.values.get_mut(name) {
            Some(slot) => *slot = (value, Instant::now()),
            None => {
                self.values.insert(name.to_string(), (value, Instant::now()));
            }
        }
    }

    /// A failed read hides the rows built from that property until a later read succeeds.
    pub fn failed(&mut self, name: &str) {
        self.values.remove(name);
    }

    pub fn has_list(&self) -> bool {
        self.list.is_some()
    }

    /// The top-level property names (shared, cheap to hand to the schedule every tick).
    pub fn list(&self) -> Option<std::rc::Rc<HashSet<String>>> {
        self.list.clone()
    }

    /// Forget per-file values (a new file starts), keeping the property list and the build facts.
    pub fn clear_file(&mut self) {
        const KEEP: &[&str] = &[
            "property-list",
            "mpv-version",
            "ffmpeg-version",
            "libplacebo-version",
            "libass-version",
            "subrandr-version",
            "platform",
            "mpv-configuration",
            "current-gpu-context",
            "current-vo",
            "current-ao",
            "audio-device",
            "audio-device-list",
            "display-names",
            "display-hidpi-scale",
            // Kept across files by mpv (no change event at the next file).
            "speed",
        ];
        self.values.retain(|k, _| KEEP.contains(&k.as_str()) || k.starts_with("options/") || k.starts_with("option-info/"));
    }
}

impl PropSource for Replies {
    fn node(&self, name: &str) -> Option<&Node> {
        self.values.get(name).map(|(n, _)| n)
    }
    fn has(&self, name: &str) -> bool {
        self.list.as_ref().is_none_or(|l| l.contains(name))
    }
}

/// A plain map: what was asked for once, and in tests.
#[derive(Default, Clone)]
pub struct MapSource {
    pub values: HashMap<String, Node>,
    pub list: Option<HashSet<String>>,
}

impl MapSource {
    pub fn with(mut self, name: &str, v: impl Into<Node>) -> Self {
        self.values.insert(name.to_string(), v.into());
        self
    }
    #[cfg(test)]
    pub fn node(mut self, name: &str, json: serde_json::Value) -> Self {
        self.values.insert(name.to_string(), Node::from_json(&json));
        self
    }
}

impl PropSource for MapSource {
    fn node(&self, name: &str) -> Option<&Node> {
        self.values.get(name)
    }
    fn has(&self, name: &str) -> bool {
        self.list.as_ref().is_none_or(|l| l.contains(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_keep_good_values_and_drop_failed_ones() {
        let mut r = Replies::default();
        r.set("avsync", Node::Double(0.002));
        assert_eq!(r.f64("avsync"), Some(0.002));
        r.failed("avsync");
        assert_eq!(r.f64("avsync"), None);
        r.set("video-params", Node::from_json(&serde_json::json!({"w": 3840, "max-luma": 1000.0})));
        assert_eq!(r.at_i64("video-params", "w"), Some(3840));
        assert_eq!(r.at_f64("video-params", "max-pq-y"), None);
        assert!(r.has("vo-passes"));
        r.set("property-list", Node::from_json(&serde_json::json!(["avsync", "vo-passes"])));
        assert!(r.has("vo-passes"));
        assert!(!r.has("subrandr-version"));
    }

    #[test]
    fn options_as_text_and_denylist() {
        let src = MapSource::default()
            .with("options/hwdec", "auto-safe")
            .with("options/interpolation", Node::Flag(false))
            .with("options/demuxer-max-bytes", Node::Int(78_643_200))
            .with("options/hdr-peak-percentile", Node::Double(99.995))
            .with("options/http-proxy", "http://u:p@h");
        assert_eq!(src.option("hwdec").as_deref(), Some("auto-safe"));
        assert_eq!(src.option("interpolation").as_deref(), Some("no"));
        assert_eq!(src.option("demuxer-max-bytes").as_deref(), Some("78643200"));
        assert_eq!(src.option("hdr-peak-percentile").as_deref(), Some("99.995"));
        assert_eq!(src.option("http-proxy"), None);
    }

    #[test]
    fn clear_file_keeps_build_facts() {
        let mut r = Replies::default();
        r.set("mpv-version", "mpv v0.42".into());
        r.set("options/hwdec", "auto".into());
        r.set("video-params", Node::Map(Default::default()));
        r.clear_file();
        assert!(r.node("mpv-version").is_some());
        assert!(r.node("options/hwdec").is_some());
        assert!(r.node("video-params").is_none());
    }
}
