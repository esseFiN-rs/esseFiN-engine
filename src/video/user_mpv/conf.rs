//! `mpv.conf` as a line-based document (spec "Round trip").
//!
//! Every line keeps its original text and line ending, so saving an unchanged document is
//! byte-identical. Visual edits rewrite only the affected line (value replaced in place, quoting
//! style and trailing comment kept) or append a new option line.
//!
//! The syntax follows mpv's `m_config_parse` (options/parse_configfile.c):
//! - leading whitespace is skipped; `#` starts a comment line;
//! - `[name]` starts a profile, `[default]` returns to the top level;
//! - an option is `[--]name[=value]`: the name is `[A-Za-z0-9_-]+`, a value is `"…"`, `'…'`,
//!   `%n%` + n bytes, or everything up to `#` (trimmed); after the value only a `# comment` may
//!   follow. A name without `=` is a flag set to `yes`.

use super::Msg;

/// Line kinds.
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Blank,
    Comment,
    /// `[name]` (`[default]` = back to the top level).
    Profile(String),
    Option(OptLine),
    /// Text mpv cannot parse (kept as is; reported as an error).
    Unparsed(Msg),
}

/// How a value is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quote {
    None,
    Double,
    Single,
    /// `%len%value`
    Fixed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OptLine {
    /// Option name as written (without `--`).
    pub name: String,
    /// Unquoted value; `None` for a bare flag.
    pub value: Option<String>,
    pub quote: Quote,
    /// Byte range of the name in the raw line.
    pub name_span: (usize, usize),
    /// Byte range of the value as written (quotes included); empty at the end of the name for
    /// a flag.
    pub value_span: (usize, usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    /// The line without its line ending.
    pub raw: String,
    /// `"\n"`, `"\r\n"` or `""` (last line without a newline).
    pub eol: String,
    pub kind: Kind,
    /// Profile the line belongs to (`None` = top level). A profile header belongs to itself.
    pub profile: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ConfDoc {
    pub lines: Vec<Line>,
}

/// Split text into `(line, eol)` pairs, keeping every byte.
pub fn split_lines(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        match rest.find('\n') {
            Some(p) => {
                let (line, eol) = if p > 0 && rest.as_bytes()[p - 1] == b'\r' { (&rest[..p - 1], "\r\n") } else { (&rest[..p], "\n") };
                out.push((line.to_owned(), eol.to_owned()));
                rest = &rest[p + 1..];
            }
            None => {
                out.push((rest.to_owned(), String::new()));
                rest = "";
            }
        }
    }
    out
}

/// The line ending most lines use (`"\n"` for a new file).
pub fn dominant_eol<'a>(eols: impl Iterator<Item = &'a str>) -> &'static str {
    let (mut crlf, mut lf) = (0, 0);
    for e in eols {
        match e {
            "\r\n" => crlf += 1,
            "\n" => lf += 1,
            _ => {}
        }
    }
    if crlf > lf { "\r\n" } else { "\n" }
}

/// Length of a line's lead-in: a byte order mark and leading whitespace.
pub fn lead(raw: &str) -> usize {
    raw.len() - raw.trim_start_matches('\u{feff}').trim_start().len()
}

/// Parse one line (without its line ending).
pub fn parse_line(raw: &str) -> Kind {
    // A UTF-8 byte order mark at the start of the file is skipped, as mpv does.
    let start = lead(raw);
    let line = &raw[start..];
    if line.is_empty() {
        return Kind::Blank;
    }
    if line.starts_with('#') {
        return Kind::Comment;
    }
    if let Some(rest) = line.strip_prefix('[') {
        return match rest.find(']') {
            Some(e) => Kind::Profile(rest[..e].to_owned()),
            None => Kind::Unparsed(Msg::new("MpvConfErrProfileBracket", &[])),
        };
    }
    let mut pos = start;
    if line.starts_with("--") {
        pos += 2;
    }
    let name_start = pos;
    let bytes = raw.as_bytes();
    while pos < raw.len() && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_' || bytes[pos] == b'-') {
        pos += 1;
    }
    let name_end = pos;
    if name_end == name_start {
        return Kind::Unparsed(Msg::new("MpvConfErrOptionName", &[]));
    }
    let skip_ws = |mut p: usize| {
        while p < raw.len() && bytes[p].is_ascii_whitespace() {
            p += 1;
        }
        p
    };
    pos = skip_ws(pos);
    let name = raw[name_start..name_end].to_owned();
    let mut value = None;
    let mut quote = Quote::None;
    let mut value_span = (name_end, name_end);
    if pos < raw.len() && bytes[pos] == b'=' {
        pos = skip_ws(pos + 1);
        let vstart = pos;
        match bytes.get(pos) {
            Some(&q @ (b'"' | b'\'')) => {
                let Some(e) = raw[pos + 1..].find(q as char) else {
                    return Kind::Unparsed(Msg::new("MpvConfErrQuote", &[]));
                };
                value = Some(raw[pos + 1..pos + 1 + e].to_owned());
                quote = if q == b'"' { Quote::Double } else { Quote::Single };
                pos = pos + 1 + e + 1;
                value_span = (vstart, pos);
            }
            Some(b'%') => {
                let digits: String = raw[pos + 1..].chars().take_while(char::is_ascii_digit).collect();
                let after = pos + 1 + digits.len();
                let len: usize = match digits.parse() {
                    Ok(n) if bytes.get(after) == Some(&b'%') => n,
                    _ => return Kind::Unparsed(Msg::new("MpvConfErrFixedQuote", &[])),
                };
                let vs = after + 1;
                if vs + len > raw.len() || !raw.is_char_boundary(vs + len) {
                    return Kind::Unparsed(Msg::new("MpvConfErrFixedQuote", &[]));
                }
                value = Some(raw[vs..vs + len].to_owned());
                quote = Quote::Fixed;
                pos = vs + len;
                value_span = (vstart, pos);
            }
            _ => {
                let end = raw[pos..].find('#').map_or(raw.len(), |e| pos + e);
                let v = raw[pos..end].trim_end();
                value = Some(v.to_owned());
                value_span = (vstart, vstart + v.len());
                pos = end;
            }
        }
    }
    pos = skip_ws(pos);
    if pos < raw.len() && bytes[pos] != b'#' {
        return Kind::Unparsed(Msg::new("MpvConfErrExtra", &[&raw[pos..]]));
    }
    Kind::Option(OptLine { name, value, quote, name_span: (name_start, name_end), value_span })
}

/// mpv would read something else without them.
fn needs_quotes(v: &str) -> bool {
    v.is_empty() || v.contains(['#', '\n']) || v.starts_with(['"', '\'', '%']) || v.trim() != v
}

/// Write a value with the given preferred quoting, switching style when needed.
pub fn quote_value(v: &str, prefer: Quote) -> String {
    let needs = needs_quotes(v);
    let style = match prefer {
        Quote::Double if !v.contains('"') => Quote::Double,
        Quote::Single if !v.contains('\'') => Quote::Single,
        Quote::Fixed => Quote::Fixed,
        _ if !needs => Quote::None,
        _ if !v.contains('"') => Quote::Double,
        _ if !v.contains('\'') => Quote::Single,
        _ => Quote::Fixed,
    };
    match style {
        Quote::None => v.to_owned(),
        Quote::Double => format!("\"{v}\""),
        Quote::Single => format!("'{v}'"),
        Quote::Fixed => format!("%{}%{v}", v.len()),
    }
}

impl ConfDoc {
    pub fn parse(text: &str) -> ConfDoc {
        let mut profile: Option<String> = None;
        let lines = split_lines(text)
            .into_iter()
            .map(|(raw, eol)| {
                let kind = parse_line(&raw);
                if let Kind::Profile(p) = &kind {
                    profile = if p == "default" { None } else { Some(p.clone()) };
                }
                Line { raw, eol, kind, profile: profile.clone() }
            })
            .collect();
        ConfDoc { lines }
    }

    pub fn text(&self) -> String {
        self.lines.iter().map(|l| format!("{}{}", l.raw, l.eol)).collect()
    }

    pub fn eol(&self) -> &'static str {
        dominant_eol(self.lines.iter().map(|l| l.eol.as_str()))
    }

    fn reparse(&mut self) {
        let mut profile: Option<String> = None;
        for l in &mut self.lines {
            l.kind = parse_line(&l.raw);
            if let Kind::Profile(p) = &l.kind {
                profile = if p == "default" { None } else { Some(p.clone()) };
            }
            l.profile = profile.clone();
        }
    }

    pub fn option(&self, i: usize) -> Option<&OptLine> {
        match &self.lines.get(i)?.kind {
            Kind::Option(o) => Some(o),
            _ => None,
        }
    }

    /// Option lines `(index, option)` of a profile (`None` = top level), in file order.
    pub fn options_in(&self, profile: Option<&str>) -> Vec<(usize, &OptLine)> {
        self.lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.profile.as_deref() == profile)
            .filter_map(|(i, l)| match &l.kind {
                Kind::Option(o) => Some((i, o)),
                _ => None,
            })
            .collect()
    }

    /// Profile names in file order (each once).
    pub fn profiles(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for l in &self.lines {
            if let Kind::Profile(p) = &l.kind
                && p != "default" && !out.contains(p)
            {
                out.push(p.clone());
            }
        }
        out
    }

    /// Replace the value of the option on line `i`, keeping everything else of the line.
    pub fn set_value(&mut self, i: usize, value: &str) -> bool {
        let Some(Line { raw, kind: Kind::Option(o), .. }) = self.lines.get(i) else { return false };
        let new = if o.value.is_none() {
            format!("{}={}{}", &raw[..o.name_span.1], quote_value(value, Quote::None), &raw[o.name_span.1..])
        } else {
            // (Those may have come with a blank at the end that was only on the way.)
            let quote = if needs_quotes(o.value.as_deref().unwrap_or_default()) && !needs_quotes(value) { Quote::None } else { o.quote };
            format!("{}{}{}", &raw[..o.value_span.0], quote_value(value, quote), &raw[o.value_span.1..])
        };
        self.lines[i].raw = new;
        self.reparse();
        true
    }

    /// Rewrite the option on line `i` as `name=value` (a `no-flag` or alias line set from its
    /// option's control), keeping the line's lead-in (`--`, indentation) and trailing comment.
    pub fn rewrite_option(&mut self, i: usize, name: &str, value: &str) -> bool {
        let Some(Line { raw, kind: Kind::Option(o), .. }) = self.lines.get(i) else { return false };
        let end = if o.value.is_none() { o.name_span.1 } else { o.value_span.1 };
        let new = format!("{}{name}={}{}", &raw[..o.name_span.0], quote_value(value, Quote::None), &raw[end..]);
        self.lines[i].raw = new;
        self.reparse();
        true
    }

    /// Remove line `i` (the reset × of an option).
    pub fn remove_line(&mut self, i: usize) {
        if i < self.lines.len() {
            let removed = self.lines.remove(i);
            // The new last line takes over a missing final newline.
            if i == self.lines.len() && removed.eol.is_empty()
                && let Some(last) = self.lines.last_mut()
            {
                last.eol.clear();
            }
            self.reparse();
        }
    }

    /// Insert `raw` as a new line before index `at`.
    fn insert_line(&mut self, at: usize, raw: String) {
        let eol = self.eol().to_owned();
        if at >= self.lines.len() {
            if let Some(last) = self.lines.last_mut()
                && last.eol.is_empty()
            {
                last.eol = eol.clone();
            }
            self.lines.push(Line { raw, eol, kind: Kind::Blank, profile: None });
        } else {
            self.lines.insert(at, Line { raw, eol, kind: Kind::Blank, profile: None });
        }
        self.reparse();
    }

    /// Where a new option of `profile` goes: after the block's last option line; for the top
    /// level with no options yet, before the first profile (and the comment lines directly
    /// above it); for an empty profile, right after its header.
    fn insertion_point(&self, profile: Option<&str>) -> Option<usize> {
        let first_profile = self.lines.iter().position(|l| matches!(l.kind, Kind::Profile(_))).unwrap_or(self.lines.len());
        // The top level's first block ends at the first profile (a later `[default]` block
        // is not where new options go).
        let last = self.options_in(profile).into_iter().rfind(|(i, _)| profile.is_some() || *i < first_profile);
        if let Some((i, _)) = last {
            return Some(i + 1);
        }
        match profile {
            None => {
                let Some(first) = self.lines.iter().position(|l| matches!(l.kind, Kind::Profile(_))) else {
                    // No profiles: after the last non-blank line.
                    return Some(self.lines.iter().rposition(|l| l.kind != Kind::Blank).map_or(0, |i| i + 1));
                };
                let mut at = first;
                while at > 0 && self.lines[at - 1].kind == Kind::Comment {
                    at -= 1;
                }
                Some(at)
            }
            Some(p) => self.lines.iter().rposition(|l| l.kind == Kind::Profile(p.to_owned())).map(|i| i + 1),
        }
    }

    /// Append `name=value` (`None` = bare flag) to a block. Returns the new line's index.
    pub fn add_option(&mut self, profile: Option<&str>, name: &str, value: Option<&str>) -> Option<usize> {
        let at = self.insertion_point(profile)?;
        let raw = match value {
            Some(v) => format!("{name}={}", quote_value(v, Quote::None)),
            None => name.to_owned(),
        };
        self.insert_line(at, raw);
        Some(at.min(self.lines.len() - 1))
    }

    /// Set an option of a block: the last line setting it is changed, else a line is added.
    pub fn set_option(&mut self, profile: Option<&str>, name: &str, value: &str) -> Option<usize> {
        let found = self.options_in(profile).iter().rev().find(|(_, o)| o.name == name).map(|(i, _)| *i);
        match found {
            Some(i) => {
                self.set_value(i, value);
                Some(i)
            }
            None => self.add_option(profile, name, Some(value)),
        }
    }

    /// Append a `[name]` profile at the end of the file (after a blank line).
    pub fn add_profile(&mut self, name: &str) -> usize {
        if self.lines.iter().any(|l| l.kind != Kind::Blank) && self.lines.last().is_some_and(|l| l.kind != Kind::Blank) {
            self.insert_line(self.lines.len(), String::new());
        }
        self.insert_line(self.lines.len(), format!("[{name}]"));
        self.lines.len() - 1
    }

    /// Line range `[header, end)` of a profile's (first) block.
    pub fn profile_range(&self, name: &str) -> Option<(usize, usize)> {
        let start = self.lines.iter().position(|l| l.kind == Kind::Profile(name.to_owned()))?;
        let end = self.lines[start + 1..].iter().position(|l| matches!(l.kind, Kind::Profile(_))).map_or(self.lines.len(), |e| start + 1 + e);
        Some((start, end))
    }

    /// Remove every block of a profile (header to the next header), with the blank line above.
    pub fn delete_profile(&mut self, name: &str) {
        while let Some((s, e)) = self.profile_range(name) {
            // Trailing blank lines of the block stay as the separator before the next profile.
            // Comments right above that one are about it.
            let mut end = e;
            while e < self.lines.len() && end > s + 1 && self.lines[end - 1].kind == Kind::Comment {
                end -= 1;
            }
            while end > s + 1 && self.lines[end - 1].kind == Kind::Blank {
                end -= 1;
            }
            self.lines.drain(s..end);
            // One blank line separates blocks: drop the one above the removed header when the
            // removed block left another blank line (or the end of the file) behind it.
            if s > 0 && self.lines[s - 1].kind == Kind::Blank && self.lines.get(s).is_none_or(|l| l.kind == Kind::Blank) {
                self.lines.remove(s - 1);
            }
            self.reparse();
        }
    }

    /// Rename a profile header (every block with that name).
    pub fn rename_profile(&mut self, from: &str, to: &str) {
        for l in &mut self.lines {
            if l.kind == Kind::Profile(from.to_owned()) {
                let indent = l.raw.len() - l.raw.trim_start().len();
                let close = l.raw.find(']').unwrap_or(l.raw.len());
                l.raw = format!("{}[{to}{}", &l.raw[..indent], &l.raw[close..]);
            }
        }
        self.reparse();
    }

    /// Value of the last setting of `name` in a block.
    pub fn get(&self, profile: Option<&str>, name: &str) -> Option<String> {
        self.options_in(profile).iter().rev().find(|(_, o)| o.name == name).map(|(_, o)| o.value.clone().unwrap_or_else(|| "yes".into()))
    }

    /// Remove the lines setting `name` in a block.
    pub fn remove_option(&mut self, profile: Option<&str>, name: &str) {
        while let Some(i) = self.options_in(profile).iter().find(|(_, o)| o.name == name).map(|(i, _)| *i) {
            self.remove_line(i);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# my mpv.conf\r\n\r\n--hwdec=auto-safe\r\nsub-color=\"#FFFFFF\"   # white\r\nvolume = 80\r\nfullscreen\r\nsub-font='Noto Sans'\r\nscript-opts=%5%a=b,c\r\n  osd-level=1# inline\r\n[anime]\r\nprofile-desc=\"Anime\"\r\ndeband\r\n[default]\r\nmute=no";

    #[test]
    fn quotes_only_a_former_value_needed_go_with_it() {
        let mut d = ConfDoc::parse("contrast=7 # mine\nsub-font=\"Noto\"\nsub-color='#fff'");
        // As it is typed.
        for value in ["", "w", "w ", "w >", "w > 1"] {
            d.set_value(0, value);
        }
        // The user's own stay, and so does the kind of them.
        d.set_value(1, "Inter");
        d.set_value(2, "#000");
        assert_eq!(d.text(), "contrast=w > 1 # mine\nsub-font=\"Inter\"\nsub-color='#000'");
    }

    #[test]
    fn a_byte_order_mark_is_skipped_and_kept() {
        let text = "\u{feff}hwdec=auto-safe\nvolume-max=120\n";
        let mut d = ConfDoc::parse(text);
        assert_eq!(d.text(), text);
        assert_eq!(d.option(0).map(|o| (o.name.as_str(), o.value.as_deref())), Some(("hwdec", Some("auto-safe"))));
        d.set_value(0, "no");
        assert_eq!(d.text(), "\u{feff}hwdec=no\nvolume-max=120\n");
        d.rewrite_option(0, "hwdec", "auto");
        assert_eq!(d.text(), "\u{feff}hwdec=auto\nvolume-max=120\n");
    }

    #[test]
    fn a_negated_flag_is_rewritten_in_place() {
        let mut d = ConfDoc::parse("  --no-osc   # quiet\nno-border\n");
        d.rewrite_option(0, "osc", "yes");
        d.rewrite_option(1, "border", "no");
        assert_eq!(d.text(), "  --osc=yes   # quiet\nborder=no\n");
    }

    #[test]
    fn round_trip_is_byte_identical() {
        for text in [
            SAMPLE,
            &SAMPLE.replace("\r\n", "\n"),
            "",
            "\n",
            "a=b",
            "a=b\n\n\n",
            "[broken\nvalue=\"unterminated\n  # indented comment\n",
            "x=1\r\ny=2\n",
        ] {
            assert_eq!(ConfDoc::parse(text).text(), text, "round trip of {text:?}");
        }
    }

    #[test]
    fn lines_are_classified() {
        let d = ConfDoc::parse(SAMPLE);
        let kinds: Vec<&Kind> = d.lines.iter().map(|l| &l.kind).collect();
        assert_eq!(*kinds[0], Kind::Comment);
        assert_eq!(*kinds[1], Kind::Blank);
        let o = |i: usize| d.option(i).unwrap();
        assert_eq!((o(2).name.as_str(), o(2).value.as_deref()), ("hwdec", Some("auto-safe")));
        assert_eq!((o(3).value.as_deref(), o(3).quote), (Some("#FFFFFF"), Quote::Double));
        assert_eq!(o(4).value.as_deref(), Some("80"));
        assert_eq!(o(5).value, None);
        assert_eq!((o(6).value.as_deref(), o(6).quote), (Some("Noto Sans"), Quote::Single));
        assert_eq!((o(7).value.as_deref(), o(7).quote), (Some("a=b,c"), Quote::Fixed));
        assert_eq!(o(8).value.as_deref(), Some("1"));
        assert_eq!(*kinds[9], Kind::Profile("anime".into()));
        assert_eq!(d.lines[11].profile.as_deref(), Some("anime"));
        assert_eq!(d.lines[13].profile, None);
        assert_eq!(d.profiles(), vec!["anime".to_string()]);
        assert!(matches!(parse_line("a=b c"), Kind::Option(_)));
        assert!(matches!(parse_line("a=\"b\" c"), Kind::Unparsed(_)));
        assert!(matches!(parse_line("=x"), Kind::Unparsed(_)));
        // An unquoted `#` ends the value (mpv reads `sub-color=` here).
        assert_eq!(ConfDoc::parse("sub-color=#FFF").option(0).unwrap().value.as_deref(), Some(""));
    }

    #[test]
    fn a_visual_edit_changes_exactly_one_line() {
        let before = ConfDoc::parse(SAMPLE);
        for (line, value, expect) in [
            (3usize, "#000000", "sub-color=\"#000000\"   # white"),
            (4, "55", "volume = 55"),
            (5, "no", "fullscreen=no"),
            (6, "Arial Bold", "sub-font='Arial Bold'"),
            (2, "has space ", "--hwdec=\"has space \""),
            (8, "2", "  osd-level=2# inline"),
            (7, "x=1", "script-opts=%3%x=1"),
        ] {
            let mut d = before.clone();
            assert!(d.set_value(line, value));
            let changed: Vec<usize> = (0..d.lines.len()).filter(|&i| d.lines[i] != before.lines[i]).collect();
            assert_eq!(changed, vec![line], "{value}");
            assert_eq!(d.lines[line].raw, expect);
            assert_eq!(d.lines[line].eol, "\r\n");
            let reparsed = ConfDoc::parse(&d.text());
            assert_eq!(reparsed.option(line).unwrap().value.as_deref(), Some(value));
        }
    }

    #[test]
    fn options_are_added_before_the_first_profile() {
        let mut d = ConfDoc::parse(SAMPLE);
        let at = d.add_option(None, "deband", Some("yes")).unwrap();
        assert_eq!(at, 9);
        assert_eq!(d.lines[9].raw, "deband=yes");
        assert_eq!(d.lines[9].eol, "\r\n");
        assert_eq!(d.lines[10].kind, Kind::Profile("anime".into()));
        let at = d.add_option(Some("anime"), "sub-scale", Some("1.2")).unwrap();
        assert_eq!(d.lines[at - 1].raw, "deband");
        // A file of only a commented profile: the option goes above the comment.
        let mut d = ConfDoc::parse("# keep\n\n# about anime\n[anime]\nmute\n");
        d.add_option(None, "volume", Some("50"));
        assert_eq!(d.text(), "# keep\n\nvolume=50\n# about anime\n[anime]\nmute\n");
        // No trailing newline: the previous last line gets one.
        let mut d = ConfDoc::parse("a=1");
        d.add_option(None, "b", Some("x y"));
        assert_eq!(d.text(), "a=1\nb=x y\n");
        let mut d = ConfDoc::default();
        d.set_option(None, "volume", "70");
        d.set_option(None, "volume", "60");
        assert_eq!(d.text(), "volume=60\n");
    }

    #[test]
    fn profiles_are_added_renamed_and_deleted() {
        let mut d = ConfDoc::parse("a=1\n");
        d.add_profile("night");
        d.add_option(Some("night"), "volume", Some("40"));
        assert_eq!(d.text(), "a=1\n\n[night]\nvolume=40\n");
        d.add_profile("day");
        d.rename_profile("night", "late");
        assert_eq!(d.profiles(), vec!["late".to_string(), "day".to_string()]);
        d.delete_profile("late");
        assert_eq!(d.text(), "a=1\n\n[day]\n");
        d.delete_profile("day");
        assert_eq!(d.text(), "a=1\n");
        let mut d = ConfDoc::parse("x=1\n[p]\ny=2\n[default]\nz=3\n");
        d.remove_option(None, "z");
        assert_eq!(d.text(), "x=1\n[p]\ny=2\n[default]\n");
        assert_eq!(d.get(Some("p"), "y").as_deref(), Some("2"));
    }

    #[test]
    fn removing_lines_keeps_the_final_newline_state() {
        let mut d = ConfDoc::parse("a=1\nb=2");
        d.remove_line(1);
        assert_eq!(d.text(), "a=1");
        let mut d = ConfDoc::parse("a=1\nb=2\n");
        d.remove_line(0);
        assert_eq!(d.text(), "b=2\n");
    }

    #[test]
    fn a_profile_does_not_take_the_words_about_the_next_with_it() {
        let mut d = ConfDoc::parse("[a]\nx=1\n# end of a\n\n# for b\n# more\n[b]\ny=2\n");
        d.delete_profile("a");
        assert_eq!(d.text(), "\n# for b\n# more\n[b]\ny=2\n");
        let mut d = ConfDoc::parse("[a]\nx=1\n# end\n");
        d.delete_profile("a");
        assert_eq!(d.text(), "");
    }
}
