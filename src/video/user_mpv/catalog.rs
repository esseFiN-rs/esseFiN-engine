//! What the running mpv knows: its options (`options` and `option-info/<name>`), commands
//! (`command-list`), properties and names of keys. With them the text of mpv's manual
//! (`resources/mpv-docs.json`), and what a value has to be.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

use mpv::Node;
use serde::{Deserialize, Serialize};

use super::{Msg, PROFILE_OPTIONS};

// ------------------------------------------------------------------------------------- docs

#[derive(Debug, Clone, Default, Deserialize)]
pub struct OptionDoc {
    #[serde(default)]
    pub section: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub deprecated: bool,
    #[serde(default)]
    pub alias: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CommandDoc {
    #[serde(default)]
    pub signature: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub body: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct Docs {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub options: HashMap<String, OptionDoc>,
    #[serde(default)]
    pub aliases: HashMap<String, String>,
    #[serde(default)]
    pub commands: HashMap<String, CommandDoc>,
    #[serde(default)]
    pub prefixes: HashMap<String, CommandDoc>,
    #[serde(default)]
    pub properties: HashMap<String, String>,
}

static DOCS_JSON: &str = include_str!("../../../resources/mpv-docs.json");

/// The bundled manual (parsed on first use).
pub fn docs() -> &'static Docs {
    static D: OnceLock<Docs> = OnceLock::new();
    D.get_or_init(|| {
        serde_json::from_str(DOCS_JSON).unwrap_or_else(|e| {
            log::warn!("mpv-docs.json: {e}");
            Docs::default()
        })
    })
}

impl Docs {
    /// The manual entry of an option (aliases resolve to their target).
    pub fn option(&self, name: &str) -> Option<&OptionDoc> {
        self.options.get(name).or_else(|| self.aliases.get(name).and_then(|t| self.options.get(t)))
    }
}

/// The groups of the options in the manual's order: `(id, sections of the manual)`.
pub const GROUPS: &[(&str, &[&str])] = &[
    ("track", &["Track Selection"]),
    ("playback", &["Playback Control"]),
    ("program", &["Program Behavior", "Watch Later", "Watch History"]),
    ("video", &["Video", "Video Sync"]),
    ("audio", &["Audio"]),
    ("subtitles", &["Subtitles"]),
    ("window", &["Window"]),
    ("disc", &["Disc Devices", "DVB"]),
    ("equalizer", &["Equalizer"]),
    ("demuxer", &["Demuxer"]),
    ("input", &["Input"]),
    ("osd", &["OSD"]),
    ("screenshot", &["Screenshot"]),
    ("swscaler", &["Software Scaler"]),
    ("resampler", &["Audio Resampler"]),
    ("terminal", &["Terminal"]),
    ("cache", &["Cache"]),
    ("network", &["Network", "Network backend (libcurl)"]),
    ("gpu", &["GPU renderer options"]),
    ("misc", &["Miscellaneous"]),
];

/// Group id of a manual section (unknown sections and undocumented options: `misc`).
pub fn group_of(section: &str) -> &'static str {
    GROUPS.iter().find(|(_, s)| s.contains(&section)).map_or("misc", |(g, _)| g)
}

// ----------------------------------------------------------------------------- the catalogue

/// `option-info/<name>`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct OptionInfo {
    pub name: String,
    /// mpv type name (`Flag`, `Choice`, `Integer`, `Float`, `String list`, …).
    pub ty: String,
    pub choices: Vec<String>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// Default value as mpv.conf text.
    pub default: String,
    pub expects_file: bool,
}

/// What an option is set with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// The program decides it.
    Managed,
    Flag,
    /// Dropdown; `numeric` = the choice also takes numbers in `min..max`.
    Choice { numeric: bool },
    /// Slider plus number field.
    Range { integer: bool },
    Number { integer: bool },
    Text { path: bool },
    List,
    KeyValue,
}

fn is_int(ty: &str) -> bool {
    matches!(ty, "Integer" | "Integer64")
}
fn is_float(ty: &str) -> bool {
    matches!(ty, "Float" | "Double")
}

impl OptionInfo {
    pub fn control(&self) -> Control {
        let t = self.ty.as_str();
        match t {
            "Flag" => Control::Flag,
            "Choice" => Control::Choice { numeric: self.min.is_some() && self.max.is_some() },
            // A slider (with its number field) for every bounded range a slider can cover; huge
            // spans such as milliseconds up to an hour or the integer limit get the field only.
            _ if is_int(t) || is_float(t) => match (self.min, self.max) {
                (Some(a), Some(b)) if b > a && b - a <= 100_000.0 => Control::Range { integer: is_int(t) },
                _ => Control::Number { integer: is_int(t) },
            },
            "String list" => Control::List,
            "Key/value list" => Control::KeyValue,
            _ => Control::Text { path: self.expects_file },
        }
    }

    /// What stands between the entries of a list. mpv has lists of files too, written like PATH.
    pub fn separator(&self) -> char {
        match self.ty.as_str() {
            "String list" if self.expects_file => if cfg!(windows) { ';' } else { ':' },
            _ => ',',
        }
    }

    /// Validate a value written in mpv.conf (`None` = bare flag). `Err` = message.
    pub fn check(&self, value: Option<&str>) -> Result<(), Msg> {
        let Some(v) = value else {
            return if self.ty == "Flag" { Ok(()) } else { Err(Msg::new("MpvConfErrNeedsValue", &[])) };
        };
        let range_msg = || match (self.min, self.max) {
            (Some(a), Some(b)) => Msg::new("MpvConfErrRange", &[&fmt_num(a), &fmt_num(b)]),
            (Some(a), None) => Msg::new("MpvConfErrMin", &[&fmt_num(a)]),
            (None, Some(b)) => Msg::new("MpvConfErrMax", &[&fmt_num(b)]),
            _ => Msg::new("MpvConfErrNumber", &[]),
        };
        let in_range = |n: f64| self.min.is_none_or(|a| n >= a - 1e-9) && self.max.is_none_or(|b| n <= b + 1e-9);
        match self.ty.as_str() {
            "Flag" => match v {
                "yes" | "no" => Ok(()),
                _ => Err(Msg::new("MpvConfErrYesNo", &[])),
            },
            "Choice" => {
                if self.choices.iter().any(|c| c == v) {
                    return Ok(());
                }
                if (self.min.is_some() || self.max.is_some())
                    && let Ok(n) = v.parse::<f64>()
                {
                    if n.fract() == 0.0 && in_range(n) {
                        return Ok(());
                    }
                    return Err(range_msg());
                }
                Err(Msg::new("MpvConfErrOneOf", &[&self.choices.join(", ")]))
            }
            t if is_int(t) => match v.parse::<i64>() {
                Ok(n) if in_range(n as f64) => Ok(()),
                Ok(_) => Err(range_msg()),
                Err(_) => Err(Msg::new("MpvConfErrWhole", &[])),
            },
            t if is_float(t) => match v.parse::<f64>() {
                Ok(n) if n.is_finite() && in_range(n) => Ok(()),
                Ok(_) => Err(range_msg()),
                Err(_) => Err(Msg::new("MpvConfErrNumber", &[])),
            },
            "ByteSize" => {
                if parse_byte_size(v).is_some() {
                    Ok(())
                } else {
                    Err(Msg::new("MpvConfErrSize", &[]))
                }
            }
            "Color" => {
                if is_color(v) {
                    Ok(())
                } else {
                    Err(Msg::new("MpvConfErrColor", &[]))
                }
            }
            _ => Ok(()),
        }
    }
}

/// A number as option text: whole numbers without a fraction, others with at most 6 decimals
/// (mpv reports float options as doubles: 0.3 arrives as 0.30000001192092896).
pub fn fmt_num(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        return format!("{}", n as i64);
    }
    if !n.is_finite() || n.abs() >= 1e15 || (n != 0.0 && n.abs() < 1e-6) {
        return format!("{n}");
    }
    let s = format!("{n:.6}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

fn parse_byte_size(v: &str) -> Option<f64> {
    let v = v.trim();
    let split = v.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(v.len());
    let n: f64 = v[..split].parse().ok()?;
    let unit = v[split..].trim().to_ascii_lowercase();
    let mul = match unit.as_str() {
        "" | "b" => 1.0,
        "k" | "kb" | "kib" => 1024.0,
        "m" | "mb" | "mib" => 1024.0 * 1024.0,
        "g" | "gb" | "gib" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" | "tib" => 1024.0f64.powi(4),
        _ => return None,
    };
    Some(n * mul)
}

fn is_color(v: &str) -> bool {
    if let Some(h) = v.strip_prefix('#') {
        return (h.len() == 6 || h.len() == 8) && h.chars().all(|c| c.is_ascii_hexdigit());
    }
    let parts: Vec<&str> = v.split('/').collect();
    (1..=4).contains(&parts.len()) && parts.iter().all(|p| p.parse::<f64>().is_ok_and(|n| (0.0..=1.0).contains(&n)))
}

/// `option-info/<name>/default-value` as config text.
pub fn node_text(n: &Node) -> String {
    match n {
        Node::None => String::new(),
        Node::String(s) => s.clone(),
        Node::Flag(b) => if *b { "yes" } else { "no" }.into(),
        Node::Int(i) => i.to_string(),
        Node::Double(d) => fmt_num(*d),
        Node::Array(a) => a.iter().map(node_text).collect::<Vec<_>>().join(","),
        Node::Map(m) => m.iter().map(|(k, v)| format!("{k}={}", node_text(v))).collect::<Vec<_>>().join(","),
        #[allow(unreachable_patterns)]
        _ => String::new(),
    }
}

/// An argument of an mpv command (`command-list`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ArgInfo {
    pub name: String,
    pub ty: String,
    /// The argument may be left out: mpv reports it as `optional`, or it has a
    /// `default-value` (mpv lists such arguments as `"optional": false`).
    pub optional: bool,
    pub choices: Vec<String>,
}

impl ArgInfo {
    /// One entry of `command-list/N/args`.
    pub fn from_node(x: &Node) -> ArgInfo {
        ArgInfo {
            name: x.get("name").and_then(Node::as_str).unwrap_or_default().into(),
            ty: x.get("type").and_then(Node::as_str).unwrap_or_default().into(),
            optional: x.get("optional").and_then(Node::as_bool).unwrap_or(false) || x.get("default-value").is_some(),
            choices: x
                .get("choices")
                .and_then(Node::as_array)
                .map(|c| c.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect())
                .unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CommandInfo {
    pub name: String,
    pub args: Vec<ArgInfo>,
    pub vararg: bool,
}

impl CommandInfo {
    pub fn min_args(&self) -> usize {
        self.args.iter().filter(|a| !a.optional).count()
    }
    pub fn max_args(&self) -> Option<usize> {
        (!self.vararg).then_some(self.args.len())
    }
}

/// Everything the editors need to know about the running mpv.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Catalog {
    pub options: BTreeMap<String, OptionInfo>,
    /// Option aliases mpv lists in `options` (`fs` → `fullscreen`): `option-info/<alias>`
    /// describes the target.
    #[serde(default)]
    pub aliases: BTreeMap<String, String>,
    pub commands: BTreeMap<String, CommandInfo>,
    pub properties: Vec<String>,
    /// Special key names (`input-key-list`).
    pub keys: Vec<String>,
    #[serde(skip)]
    keyset: HashSet<String>,
    /// Lua / JavaScript support compiled in.
    pub lua: bool,
    pub javascript: bool,
}

/// Option names that only make sense on mpv's command line.
const CLI_ONLY: &[&str] = &[
    "{", "}", "v", "h", "help", "V", "version", "list-options", "list-properties", "list-protocols", "show-profile",
    "input-keylist", "input-cmdlist", "dump-stats", "playlist",
];

impl Catalog {
    /// The catalogue of a running mpv, cached in `cache_file` per mpv version: reading every
    /// `option-info` makes mpv log a warning for each deprecated option, so that happens once.
    pub fn cached(mpv: &mpv::Mpv, cache_file: &std::path::Path) -> Catalog {
        /// Bumped when the way the catalogue is read changes (older caches are rebuilt).
        const FORMAT: u32 = 3;
        #[derive(Serialize, Deserialize)]
        struct Cached {
            #[serde(default)]
            format: u32,
            version: String,
            catalog: Catalog,
        }
        let version = mpv.get_string("mpv-version").unwrap_or_default();
        if let Ok(text) = std::fs::read_to_string(cache_file)
            && let Ok(c) = serde_json::from_str::<Cached>(&text)
            && c.format == FORMAT && c.version == version && !c.catalog.options.is_empty()
        {
            let mut cat = c.catalog;
            cat.keyset = cat.keys.iter().cloned().collect();
            return cat;
        }
        let catalog = Catalog::from_mpv(mpv);
        if let Ok(text) = serde_json::to_string(&Cached { format: FORMAT, version, catalog: catalog.clone() }) {
            if let Some(p) = cache_file.parent() {
                let _ = std::fs::create_dir_all(p);
            }
            let _ = std::fs::write(cache_file, text);
        }
        catalog
    }

    /// Read the catalogue from a running mpv.
    pub fn from_mpv(mpv: &mpv::Mpv) -> Catalog {
        let mut c = Catalog::default();
        let names: Vec<String> = mpv
            .get_property("options")
            .ok()
            .and_then(|n| n.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()))
            .unwrap_or_default();
        for name in names {
            if CLI_ONLY.contains(&name.as_str()) {
                continue;
            }
            let Ok(info) = mpv.get_property(&format!("option-info/{name}")) else { continue };
            // An alias reports its target's name.
            if let Some(target) = info.get("name").and_then(Node::as_str).filter(|t| *t != name) {
                c.aliases.insert(name, target.to_owned());
                continue;
            }
            if let Some(o) = Self::parse_option_info(&name, &info)
                && o.ty != "Print"
            {
                c.options.insert(name, o);
            }
        }
        if let Ok(Node::Array(list)) = mpv.get_property("command-list") {
            for cmd in list {
                let Some(name) = cmd.get("name").and_then(Node::as_str) else { continue };
                let args = cmd.get("args").and_then(Node::as_array).map(|a| a.iter().map(ArgInfo::from_node).collect()).unwrap_or_default();
                let vararg = cmd.get("vararg").and_then(Node::as_bool).unwrap_or(false);
                c.commands.insert(name.into(), CommandInfo { name: name.into(), args, vararg });
            }
        }
        let list = |prop: &str| -> Vec<String> {
            mpv.get_property(prop)
                .ok()
                .and_then(|n| n.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()))
                .unwrap_or_default()
        };
        c.properties = list("property-list");
        c.keys = list("input-key-list");
        let conf = mpv.get_string("mpv-configuration").unwrap_or_default();
        c.lua = !conf.contains("-Dlua=disabled");
        c.javascript = conf.contains("-Djavascript=enabled");
        c.keyset = c.keys.iter().cloned().collect();
        c
    }

    pub fn parse_option_info(name: &str, info: &Node) -> Option<OptionInfo> {
        // (What is as large as the type allows is no limit.)
        let limit = |which| info.get(which).and_then(Node::as_f64).filter(|n| n.abs() < 1e15);
        Some(OptionInfo {
            name: name.to_owned(),
            ty: info.get("type")?.as_str()?.to_owned(),
            choices: info
                .get("choices")
                .and_then(Node::as_array)
                .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())
                .unwrap_or_default(),
            min: limit("min"),
            max: limit("max"),
            default: info.get("default-value").map(node_text).unwrap_or_default(),
            expects_file: info.get("expects-file").and_then(Node::as_bool).unwrap_or(false),
        })
    }

    /// A catalogue from given parts (tests and previews).
    pub fn with(options: Vec<OptionInfo>, commands: Vec<CommandInfo>, keys: Vec<String>) -> Catalog {
        let keyset = keys.iter().cloned().collect();
        Catalog {
            options: options.into_iter().map(|o| (o.name.clone(), o)).collect(),
            commands: commands.into_iter().map(|c| (c.name.clone(), c)).collect(),
            keys,
            keyset,
            lua: true,
            javascript: true,
            ..Default::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.options.is_empty()
    }

    pub fn is_key_name(&self, upper: &str) -> bool {
        self.keyset.contains(upper)
    }

    /// The option a name written in mpv.conf sets: `name`, `no-name` (flag off), list
    /// variants (`name-append`, …) and documented aliases. Returns the info and the value the
    /// name implies for a bare flag.
    pub fn resolve(&self, name: &str) -> Option<&OptionInfo> {
        if let Some(o) = self.options.get(name) {
            return Some(o);
        }
        if let Some(o) = self.aliases.get(name).and_then(|t| self.options.get(t)) {
            return Some(o);
        }
        if let Some(base) = name.strip_prefix("no-")
            && let Some(o) = self.options.get(base).filter(|o| o.ty == "Flag")
        {
            return Some(o);
        }
        for s in ["-append", "-add", "-pre", "-set", "-clr", "-remove", "-del", "-toggle"] {
            if let Some(o) = name.strip_suffix(s).and_then(|b| self.options.get(b)) {
                return Some(o);
            }
        }
        docs().aliases.get(name).and_then(|t| self.options.get(t))
    }

    /// The alias target of `name` (mpv's own alias list, then the manual's).
    pub fn alias_of(&self, name: &str) -> Option<&str> {
        self.aliases.get(name).or_else(|| docs().aliases.get(name)).map(String::as_str).filter(|t| *t != name)
    }

    /// `no-<flag>`: the flag it turns off.
    pub fn negated_flag<'a>(&self, name: &'a str) -> Option<&'a str> {
        let base = name.strip_prefix("no-")?;
        (!self.options.contains_key(name) && self.resolve(base).is_some_and(|o| o.ty == "Flag")).then_some(base)
    }

    /// The option row a line belongs to: `no-<flag>` → `<flag>`; other names as written.
    pub fn canonical<'a>(&self, name: &'a str) -> &'a str {
        self.negated_flag(name).unwrap_or(name)
    }

    /// The manual entry of an option written as `name` (aliases, `no-` flags and list
    /// modifiers resolve to their option).
    pub fn doc(&self, name: &str) -> Option<&'static OptionDoc> {
        let d = docs();
        d.option(name)
            .or_else(|| self.aliases.get(name).and_then(|t| d.option(t)))
            .or_else(|| self.negated_flag(name).and_then(|b| d.option(b).or_else(|| self.aliases.get(b).and_then(|t| d.option(t)))))
            .or_else(|| self.resolve(name).and_then(|o| d.option(&o.name)))
    }
}

/// Validation result of one option line.
#[derive(Debug, Clone, PartialEq)]
pub enum Check {
    Ok,
    /// Shown, but saving is allowed (unknown option: newer mpv or a script's option).
    Warning(Msg),
    /// Blocks saving.
    Error(Msg),
}

/// Check one `name[=value]` against the catalogue.
pub fn check_option(cat: &Catalog, name: &str, value: Option<&str>) -> Check {
    if cat.is_empty() {
        return Check::Ok;
    }
    if PROFILE_OPTIONS.contains(&name) {
        return Check::Ok;
    }
    let Some(info) = cat.resolve(name) else {
        return Check::Warning(Msg::new("MpvConfUnknownOption", &[name]));
    };
    // `no-flag` takes no value; list modifiers take items, not the whole list.
    if name.starts_with("no-") && !cat.options.contains_key(name) {
        return match value {
            None => Check::Ok,
            Some(_) => Check::Error(Msg::new("MpvConfErrNoValue", &[name])),
        };
    }
    // List modifiers (`-append`, …) take items, not the whole list: not checked here.
    if name != info.name && cat.alias_of(name).is_none() {
        return Check::Ok;
    }
    match info.check(value) {
        Ok(()) => Check::Ok,
        Err(m) => Check::Error(m.about(name)),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn opt(name: &str, ty: &str, choices: &[&str], min: Option<f64>, max: Option<f64>, default: &str) -> OptionInfo {
        OptionInfo {
            name: name.into(),
            ty: ty.into(),
            choices: choices.iter().map(|s| s.to_string()).collect(),
            min,
            max,
            default: default.into(),
            expects_file: false,
        }
    }

    pub fn fake() -> Catalog {
        Catalog::with(
            vec![
                opt("fullscreen", "Flag", &[], None, None, "no"),
                opt("video-sync", "Choice", &["audio", "display-resample"], None, None, "audio"),
                opt("cache", "Choice", &["no", "auto", "yes"], None, None, "auto"),
                opt("loop-file", "Choice", &["no", "inf"], Some(0.0), Some(10000.0), "no"),
                opt("volume", "Float", &[], Some(-1.0), Some(1000.0), "100"),
                opt("brightness", "Integer", &[], Some(-100.0), Some(100.0), "0"),
                opt("contrast", "Float", &[], Some(-1.0), Some(1.0), "0"),
                opt("osd-duration", "Integer", &[], Some(0.0), Some(3600000.0), "1000"),
                opt("audio-delay", "Double", &[], None, None, "0"),
                opt("sub-scale", "Float", &[], Some(0.0), Some(100.0), "1"),
                opt("alang", "String list", &[], None, None, ""),
                opt("script-opts", "Key/value list", &[], None, None, ""),
                opt("demuxer-max-bytes", "ByteSize", &[], Some(0.0), None, "157286400"),
                opt("sub-color", "Color", &[], None, None, "#FFFFFFFF"),
                opt("title", "String", &[], None, None, ""),
                opt("vf", "Object settings list", &[], None, None, ""),
                opt("hwdec", "String list", &[], None, None, "no"),
            ],
            vec![
                CommandInfo { name: "seek".into(), args: vec![
                    ArgInfo { name: "target".into(), ty: "Time".into(), optional: false, choices: vec![] },
                    ArgInfo { name: "flags".into(), ty: "Flags".into(), optional: true, choices: vec!["relative".into(), "absolute".into(), "exact".into()] },
                ], vararg: false },
                CommandInfo { name: "show-text".into(), args: vec![
                    ArgInfo { name: "text".into(), ty: "String".into(), optional: false, choices: vec![] },
                    ArgInfo { name: "duration".into(), ty: "Integer".into(), optional: true, choices: vec![] },
                    ArgInfo { name: "level".into(), ty: "Integer".into(), optional: true, choices: vec![] },
                ], vararg: false },
                CommandInfo { name: "cycle".into(), args: vec![
                    ArgInfo { name: "name".into(), ty: "String".into(), optional: false, choices: vec![] },
                    ArgInfo { name: "value".into(), ty: "Choice".into(), optional: true, choices: vec!["up".into(), "down".into()] },
                ], vararg: false },
                CommandInfo { name: "cycle-values".into(), args: vec![ArgInfo { name: "arg0".into(), ty: "String".into(), optional: false, choices: vec![] }], vararg: true },
                CommandInfo { name: "quit".into(), args: vec![ArgInfo { name: "code".into(), ty: "Integer".into(), optional: true, choices: vec![] }], vararg: false },
                CommandInfo { name: "quit-watch-later".into(), args: vec![ArgInfo { name: "code".into(), ty: "Integer".into(), optional: true, choices: vec![] }], vararg: false },
                CommandInfo { name: "script-binding".into(), args: vec![ArgInfo { name: "name".into(), ty: "String".into(), optional: false, choices: vec![] }], vararg: false },
            ],
            ["ENTER", "SPACE", "RIGHT", "LEFT", "UP", "DOWN", "F1", "KP5", "MBTN_LEFT", "MBTN_LEFT_DBL", "WHEEL_UP", "SHARP", "ESC", "PGUP", "PGDWN"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
        )
    }

    #[test]
    fn controls_follow_the_option_type() {
        let c = fake();
        let ctl = |n: &str| c.options[n].control();
        assert_eq!(ctl("fullscreen"), Control::Flag);
        assert_eq!(ctl("video-sync"), Control::Choice { numeric: false });
        assert_eq!(ctl("loop-file"), Control::Choice { numeric: true });
        assert_eq!(ctl("volume"), Control::Range { integer: false });
        assert_eq!(ctl("sub-scale"), Control::Range { integer: false });
        assert_eq!(ctl("brightness"), Control::Range { integer: true });
        assert_eq!(ctl("contrast"), Control::Range { integer: false });
        assert_eq!(ctl("osd-duration"), Control::Number { integer: true });
        assert_eq!(ctl("audio-delay"), Control::Number { integer: false });
        assert_eq!(ctl("alang"), Control::List);
        assert_eq!(ctl("script-opts"), Control::KeyValue);
        assert_eq!(ctl("title"), Control::Text { path: false });
        assert_eq!(ctl("vf"), Control::Text { path: false });
    }

    /// A check rendered with the bundled English strings.
    fn text(c: Check) -> Check2 {
        match c {
            Check::Ok => Check2::Ok,
            Check::Warning(m) => Check2::Warning(super::super::tests::en(&m)),
            Check::Error(m) => Check2::Error(super::super::tests::en(&m)),
        }
    }
    #[derive(Debug, PartialEq)]
    enum Check2 {
        Ok,
        Warning(String),
        Error(String),
    }

    #[test]
    fn validation_by_type_choice_and_range() {
        let c = fake();
        let chk = |n: &str, v: Option<&str>| text(check_option(&c, n, v));
        use Check2 as Check;
        assert_eq!(chk("fullscreen", Some("yes")), Check::Ok);
        assert_eq!(chk("fullscreen", None), Check::Ok);
        assert!(matches!(chk("fullscreen", Some("maybe")), Check::Error(m) if m.contains("yes or no")));
        assert_eq!(chk("no-fullscreen", None), Check::Ok);
        assert!(matches!(chk("no-fullscreen", Some("yes")), Check::Error(_)));
        assert_eq!(chk("video-sync", Some("display-resample")), Check::Ok);
        assert!(matches!(chk("video-sync", Some("bogus")), Check::Error(m) if m.contains("audio, display-resample")));
        assert_eq!(chk("loop-file", Some("inf")), Check::Ok);
        assert_eq!(chk("loop-file", Some("3")), Check::Ok);
        assert!(matches!(chk("loop-file", Some("20000")), Check::Error(m) if m.contains("0–10000")));
        assert_eq!(chk("volume", Some("80.5")), Check::Ok);
        assert!(matches!(chk("volume", Some("1200")), Check::Error(m) if m == "“volume” must be -1–1000"));
        assert!(matches!(chk("volume", Some("loud")), Check::Error(_)));
        assert!(matches!(chk("osd-duration", Some("1.5")), Check::Error(m) if m.contains("whole number")));
        assert_eq!(chk("audio-delay", Some("-0.2")), Check::Ok);
        assert_eq!(chk("alang", Some("jpn,eng")), Check::Ok);
        assert_eq!(chk("alang-append", Some("ger")), Check::Ok);
        assert_eq!(chk("script-opts", Some("osc-layout=box")), Check::Ok);
        assert_eq!(chk("demuxer-max-bytes", Some("500MiB")), Check::Ok);
        assert!(matches!(chk("demuxer-max-bytes", Some("lots")), Check::Error(_)));
        assert_eq!(chk("sub-color", Some("#FF00FF")), Check::Ok);
        assert_eq!(chk("sub-color", Some("1.0/0.5/0.5")), Check::Ok);
        assert!(matches!(chk("sub-color", Some("red")), Check::Error(_)));
        assert!(matches!(chk("vidoe-sync", Some("audio")), Check::Warning(m) if m.contains("vidoe-sync")));
        assert_eq!(chk("profile-desc", Some("x")), Check::Ok);
        assert!(matches!(chk("title", None), Check::Error(_)));
    }

    #[test]
    fn arguments_with_a_default_value_are_optional() {
        // mpv lists `seek`'s flags as `"optional": false, "default-value": "relative"` and
        // `cycle`'s value with `"default-value": null`.
        let arg = |optional: bool, default: Option<Node>| {
            let mut m = BTreeMap::new();
            m.insert("name".to_string(), Node::String("flags".into()));
            m.insert("type".to_string(), Node::String("Flags".into()));
            m.insert("optional".to_string(), Node::Flag(optional));
            if let Some(d) = default {
                m.insert("default-value".to_string(), d);
            }
            ArgInfo::from_node(&Node::Map(m))
        };
        assert!(arg(false, Some(Node::String("relative".into()))).optional);
        assert!(arg(false, Some(Node::None)).optional);
        assert!(arg(true, None).optional);
        assert!(!arg(false, None).optional);
        let seek = CommandInfo {
            name: "seek".into(),
            args: vec![
                ArgInfo { name: "target".into(), ty: "Time".into(), optional: false, choices: vec![] },
                arg(false, Some(Node::String("relative".into()))),
            ],
            vararg: false,
        };
        assert_eq!(seek.min_args(), 1);
        assert_eq!(seek.max_args(), Some(2));
    }

    #[test]
    fn numbers_print_without_float_noise() {
        assert_eq!(fmt_num(0.30000001192092896), "0.3");
        assert_eq!(fmt_num(130.0), "130");
        assert_eq!(fmt_num(-1.5), "-1.5");
        assert_eq!(fmt_num(0.0000001), "0.0000001");
        assert_eq!(fmt_num(2.0e20), "200000000000000000000");
    }

    #[test]
    fn aliases_and_negated_flags_resolve() {
        let mut c = fake();
        c.aliases.insert("fs".into(), "fullscreen".into());
        assert_eq!(c.resolve("fs").map(|o| o.name.as_str()), Some("fullscreen"));
        assert_eq!(c.alias_of("fs"), Some("fullscreen"));
        assert_eq!(c.negated_flag("no-fullscreen"), Some("fullscreen"));
        assert_eq!(c.negated_flag("no-fs"), Some("fs"));
        assert_eq!(c.negated_flag("no-volume"), None);
        assert_eq!(c.canonical("no-fullscreen"), "fullscreen");
        assert_eq!(c.canonical("volume"), "volume");
        assert_eq!(check_option(&c, "fs", Some("yes")), Check::Ok);
        assert!(matches!(check_option(&c, "fs", Some("maybe")), Check::Error(_)));
        // The manual entry of `fullscreen` serves `fs` and `no-fullscreen` too.
        assert!(c.doc("no-fullscreen").is_some());
        assert!(c.doc("fs").is_some());
    }

    #[test]
    fn bundled_docs_load_and_group() {
        let d = docs();
        assert!(d.options.len() > 500, "{} options documented", d.options.len());
        assert!(d.option("hwdec").is_some_and(|o| o.section == "Video" && !o.summary.is_empty()));
        assert!(d.option("audio").is_some(), "alias resolves to --aid");
        assert!(d.commands.contains_key("seek"));
        assert_eq!(group_of("Network backend (libcurl)"), "network");
        assert_eq!(group_of("Watch Later"), "program");
        assert_eq!(group_of("Nope"), "misc");
        assert_eq!(GROUPS.len(), 20);
    }
}
