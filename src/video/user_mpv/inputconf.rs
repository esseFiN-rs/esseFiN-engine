//! `input.conf` as a line-based document, and mpv command-line parsing.
//!
//! Syntax (mpv `input.rst`, input/input.c `parse_config`):
//! `[Shift+][Ctrl+][Alt+][Meta+]<key>[-<key>…] [{<section>}] <command> ( ; <command> )* [# comment]`.
//! Leading whitespace is skipped, `#` starts a comment line, the key is the first
//! whitespace-separated word. A `#` outside quotes after the command starts the binding's comment.

use super::Msg;
use super::conf::{dominant_eol, split_lines};

#[derive(Debug, Clone, PartialEq)]
pub struct Binding {
    /// Key (or key sequence) as written.
    pub key: String,
    /// `{section}` prefix, if any.
    pub section: Option<String>,
    /// Command text (chained commands included), trimmed.
    pub command: String,
    /// Trailing `# comment` text, trimmed, without the `#`.
    pub comment: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Blank,
    Comment,
    Binding(Binding),
    Unparsed(Msg),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub raw: String,
    pub eol: String,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct InputDoc {
    pub lines: Vec<Line>,
}

/// Byte index of the first `#` outside quotes that starts a comment (at the start or after
/// whitespace).
fn comment_start(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < b.len() {
        let c = b[i];
        match quote {
            Some(q) => {
                if c == b'\\' && q == b'"' {
                    i += 1;
                } else if c == q {
                    quote = None;
                }
            }
            None => {
                if c == b'"' || c == b'\'' {
                    quote = Some(c);
                } else if c == b'#' && (i == 0 || b[i - 1].is_ascii_whitespace()) {
                    return Some(i);
                }
            }
        }
        i += 1;
    }
    None
}

pub fn parse_line(raw: &str) -> Kind {
    // A byte order mark at the start of the file is skipped, as mpv does.
    let line = raw.trim_start_matches('\u{feff}').trim_start();
    if line.is_empty() {
        return Kind::Blank;
    }
    if line.starts_with('#') {
        return Kind::Comment;
    }
    let (key, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let mut rest = rest.trim();
    if rest.is_empty() {
        return Kind::Unparsed(Msg::new("MpvConfErrNoCommand", &[]));
    }
    let mut section = None;
    if let Some(r) = rest.strip_prefix('{') {
        let Some(e) = r.find('}') else { return Kind::Unparsed(Msg::new("MpvConfErrSection", &[])) };
        section = Some(r[..e].to_owned());
        rest = r[e + 1..].trim_start();
    }
    let (command, comment) = match comment_start(rest) {
        Some(p) => (rest[..p].trim_end(), Some(rest[p + 1..].trim().to_owned())),
        None => (rest.trim_end(), None),
    };
    if command.is_empty() {
        return Kind::Unparsed(Msg::new("MpvConfErrNoCommand", &[]));
    }
    Kind::Binding(Binding { key: key.to_owned(), section, command: command.to_owned(), comment })
}

/// The text of a binding line.
pub fn format_binding(b: &Binding) -> String {
    let mut s = b.key.clone();
    if let Some(sec) = b.section.as_deref().filter(|s| !s.is_empty() && *s != "default") {
        s.push_str(&format!(" {{{sec}}}"));
    }
    s.push(' ');
    s.push_str(b.command.trim());
    if let Some(c) = b.comment.as_deref().filter(|c| !c.trim().is_empty()) {
        s.push_str(" # ");
        s.push_str(c.trim());
    }
    s
}

impl InputDoc {
    pub fn parse(text: &str) -> InputDoc {
        InputDoc { lines: split_lines(text).into_iter().map(|(raw, eol)| Line { kind: parse_line(&raw), raw, eol }).collect() }
    }

    pub fn text(&self) -> String {
        self.lines.iter().map(|l| format!("{}{}", l.raw, l.eol)).collect()
    }

    /// Binding lines `(index, binding)` in file order.
    pub fn bindings(&self) -> Vec<(usize, &Binding)> {
        self.lines
            .iter()
            .enumerate()
            .filter_map(|(i, l)| match &l.kind {
                Kind::Binding(b) => Some((i, b)),
                _ => None,
            })
            .collect()
    }

    /// Replace binding line `i` (or append when `i` is `None`). Returns the line index.
    pub fn set_binding(&mut self, i: Option<usize>, b: &Binding) -> usize {
        let raw = format_binding(b);
        match i.filter(|i| *i < self.lines.len()) {
            Some(i) => {
                // Keep the original indentation.
                let old = &self.lines[i].raw;
                let indent = &old[..super::conf::lead(old)];
                self.lines[i].raw = format!("{indent}{raw}");
                self.lines[i].kind = parse_line(&self.lines[i].raw);
                i
            }
            None => {
                let eol = dominant_eol(self.lines.iter().map(|l| l.eol.as_str())).to_owned();
                if let Some(last) = self.lines.last_mut() {
                    if last.eol.is_empty() {
                        last.eol = eol.clone();
                    }
                }
                let kind = parse_line(&raw);
                self.lines.push(Line { raw, eol, kind });
                self.lines.len() - 1
            }
        }
    }

    pub fn remove_line(&mut self, i: usize) {
        if i < self.lines.len() {
            let removed = self.lines.remove(i);
            if i == self.lines.len() && removed.eol.is_empty() {
                if let Some(last) = self.lines.last_mut() {
                    last.eol.clear();
                }
            }
        }
    }

    /// Bindings grouped by section (`default` for none), in file order, as `define-section`
    /// contents (`key command # comment` lines without the section prefix).
    pub fn sections(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for (_, b) in self.bindings() {
            let sec = b.section.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| "default".into());
            let line = format_binding(&Binding { section: None, ..b.clone() });
            match out.iter_mut().find(|(s, _)| *s == sec) {
                Some((_, c)) => {
                    c.push_str(&line);
                    c.push('\n');
                }
                None => out.push((sec, format!("{line}\n"))),
            }
        }
        out
    }
}

/// The prefixes a command may carry (input.rst "Input Command Prefixes").
pub const PREFIXES: &[&str] = &[
    "no-osd", "osd-auto", "osd-bar", "osd-msg", "osd-msg-bar", "raw", "expand-properties", "repeatable", "nonrepeatable",
    "nonscalable", "async", "sync",
];

/// Split an mpv command line into arguments: whitespace-separated, `"…"` with C escapes,
/// `'…'` verbatim, and `` `X…X` `` custom quotes. Returns `None` on an unterminated quote.
pub fn tokenize(cmd: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut chars = cmd.chars().peekable();
    loop {
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        let Some(&c) = chars.peek() else { break };
        let mut tok = String::new();
        match c {
            '"' => {
                chars.next();
                let mut closed = false;
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => match chars.next() {
                            Some('n') => tok.push('\n'),
                            Some('t') => tok.push('\t'),
                            Some(o) => tok.push(o),
                            None => return None,
                        },
                        '"' => {
                            closed = true;
                            break;
                        }
                        o => tok.push(o),
                    }
                }
                if !closed {
                    return None;
                }
            }
            '\'' => {
                chars.next();
                let mut closed = false;
                for c in chars.by_ref() {
                    if c == '\'' {
                        closed = true;
                        break;
                    }
                    tok.push(c);
                }
                if !closed {
                    return None;
                }
            }
            '`' => {
                chars.next();
                let q = chars.next()?;
                let mut closed = false;
                while let Some(c) = chars.next() {
                    if c == q && chars.peek() == Some(&'`') {
                        chars.next();
                        closed = true;
                        break;
                    }
                    tok.push(c);
                }
                if !closed {
                    return None;
                }
            }
            _ => {
                while let Some(&c) = chars.peek() {
                    if c.is_whitespace() {
                        break;
                    }
                    tok.push(c);
                    chars.next();
                }
            }
        }
        out.push(tok);
    }
    Some(out)
}

/// One command of a chain: prefixes, name and arguments.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedCommand {
    pub prefixes: Vec<String>,
    pub name: String,
    pub args: Vec<String>,
}

/// Split a command chain at `;` outside quotes.
pub fn split_chain(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = cmd.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                cur.push(c);
                if c == '\\' && q == '"' {
                    if let Some(n) = chars.next() {
                        cur.push(n);
                    }
                } else if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => {
                    quote = Some(c);
                    cur.push(c);
                }
                ';' => out.push(std::mem::take(&mut cur)),
                o => cur.push(o),
            },
        }
    }
    out.push(cur);
    out.into_iter().map(|s| s.trim().to_owned()).collect()
}

/// Parse a command chain. `Err` = message for the first part that does not parse.
pub fn parse_chain(cmd: &str) -> Result<Vec<ParsedCommand>, Msg> {
    let mut out = Vec::new();
    for part in split_chain(cmd) {
        if part.is_empty() {
            continue;
        }
        let toks = tokenize(&part).ok_or_else(|| Msg::new("MpvConfErrQuote", &[]))?;
        let mut it = toks.into_iter().peekable();
        let mut prefixes = Vec::new();
        while it.peek().is_some_and(|t| PREFIXES.contains(&t.as_str())) {
            prefixes.push(it.next().unwrap_or_default());
        }
        let Some(name) = it.next() else { return Err(Msg::new("MpvConfErrNoCommand", &[])) };
        out.push(ParsedCommand { prefixes, name, args: it.collect() });
    }
    Ok(out)
}

/// Commands that end mpv's core. The app's player core is shared by every playback, so they are
/// replaced by `stop` (the app leaves the player as with its own Stop button).
pub const QUIT_COMMANDS: &[&str] = &["quit", "quit-watch-later"];

/// A command chain the app can run safely: `quit` and `quit-watch-later` become `stop`,
/// `apply-profile` of a protected built-in profile (`encoding`, `libmpv`, …) becomes `ignore`.
/// `None` when nothing changes.
pub fn app_safe_command(cmd: &str) -> Option<String> {
    let mut changed = false;
    let parts: Vec<String> = split_chain(cmd)
        .into_iter()
        .map(|part| {
            let Some(toks) = tokenize(&part) else { return part };
            let n = toks.iter().take_while(|t| PREFIXES.contains(&t.as_str())).count();
            let Some(name) = toks.get(n) else { return part };
            let replacement = if QUIT_COMMANDS.contains(&name.as_str()) {
                "stop"
            } else if name == "apply-profile" && toks.get(n + 1).is_some_and(|p| super::protected::is_protected_profile(p)) {
                "ignore"
            } else {
                return part;
            };
            changed = true;
            toks[..n].iter().map(String::as_str).chain(std::iter::once(replacement)).collect::<Vec<_>>().join(" ")
        })
        .collect();
    changed.then(|| parts.join(" ; "))
}

impl InputDoc {
    /// The document mpv is given: every binding rewritten by [`app_safe_command`].
    pub fn app_safe(&self) -> Option<InputDoc> {
        let mut out = self.clone();
        let mut changed = false;
        for i in 0..out.lines.len() {
            if let Kind::Binding(b) = &out.lines[i].kind {
                if let Some(command) = app_safe_command(&b.command) {
                    let b = Binding { command, ..b.clone() };
                    out.set_binding(Some(i), &b);
                    changed = true;
                }
            }
        }
        changed.then_some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# my bindings\r\nRIGHT seek 5 # forward\r\nq {encode} quit 4\r\n  g-a  show-text \"#1 hi\"  # comment\r\nCtrl+x no-osd cycle sub ; show-text 'sub: ${sub}'\r\nMBTN_LEFT_DBL cycle fullscreen\r\nz\r\n{broken q quit";

    #[test]
    fn round_trip_is_byte_identical() {
        for t in [SAMPLE, &SAMPLE.replace("\r\n", "\n"), "", "a b\n", "\n\n"] {
            assert_eq!(InputDoc::parse(t).text(), t);
        }
    }

    #[test]
    fn bindings_sections_sequences_chains_and_comments() {
        let d = InputDoc::parse(SAMPLE);
        let b = d.bindings();
        assert_eq!(b.len(), 6);
        assert_eq!(*b[0].1, Binding { key: "RIGHT".into(), section: None, command: "seek 5".into(), comment: Some("forward".into()) });
        assert_eq!(b[1].1.section.as_deref(), Some("encode"));
        assert_eq!(b[1].1.command, "quit 4");
        assert_eq!(b[2].1.key, "g-a");
        assert_eq!(b[2].1.command, "show-text \"#1 hi\"");
        assert_eq!(b[2].1.comment.as_deref(), Some("comment"));
        assert_eq!(b[3].1.command, "no-osd cycle sub ; show-text 'sub: ${sub}'");
        assert!(matches!(d.lines[6].kind, Kind::Unparsed(_)));
        // `{broken` is read as the key (reported later as an unknown key name).
        assert!(matches!(&d.lines[7].kind, Kind::Binding(b) if b.key == "{broken"));
        assert!(matches!(parse_line("a {sec q"), Kind::Unparsed(_)));
        let chain = parse_chain(&b[3].1.command).unwrap();
        assert_eq!(chain[0], ParsedCommand { prefixes: vec!["no-osd".into()], name: "cycle".into(), args: vec!["sub".into()] });
        assert_eq!(chain[1], ParsedCommand { prefixes: vec![], name: "show-text".into(), args: vec!["sub: ${sub}".into()] });
        assert!(parse_chain("show-text \"oops").is_err());
        assert_eq!(tokenize(r#"a "b \"c\"" 'd e' `!f g!`"#).unwrap(), vec!["a", "b \"c\"", "d e", "f g"]);
        let s = d.sections();
        assert_eq!(s[0].0, "default");
        assert!(s[0].1.starts_with("RIGHT seek 5 # forward\n"));
        assert_eq!(s[1], ("encode".to_string(), "q quit 4\n".to_string()));
    }

    #[test]
    fn editing_and_appending_bindings() {
        let mut d = InputDoc::parse(SAMPLE);
        let before = d.clone();
        d.set_binding(Some(3), &Binding { key: "g-b".into(), section: None, command: "show-text hi".into(), comment: None });
        let changed: Vec<usize> = (0..d.lines.len()).filter(|&i| d.lines[i] != before.lines[i]).collect();
        assert_eq!(changed, vec![3]);
        assert_eq!(d.lines[3].raw, "  g-b show-text hi");
        let i = d.set_binding(None, &Binding { key: "F1".into(), section: Some("extra".into()), command: "stop".into(), comment: Some("x".into()) });
        assert_eq!(d.lines[i].raw, "F1 {extra} stop # x");
        assert_eq!(d.lines[i - 1].eol, "\r\n");
        assert_eq!(d.lines[i].eol, "\r\n");
        d.remove_line(i);
        assert_eq!(d.lines.len(), before.lines.len());
    }

    #[test]
    fn quit_commands_become_stop() {
        assert_eq!(app_safe_command("quit").as_deref(), Some("stop"));
        assert_eq!(app_safe_command("quit 4").as_deref(), Some("stop"));
        assert_eq!(app_safe_command("no-osd quit-watch-later").as_deref(), Some("no-osd stop"));
        assert_eq!(app_safe_command("show-text bye; quit").as_deref(), Some("show-text bye ; stop"));
        assert_eq!(app_safe_command("apply-profile encoding").as_deref(), Some("ignore"));
        assert_eq!(app_safe_command("apply-profile fast"), None);
        assert_eq!(app_safe_command("show-text quit"), None);
        assert_eq!(app_safe_command("seek 5"), None);
        let d = InputDoc::parse("q quit\r\n  Q {x} quit-watch-later # later\r\nRIGHT seek 5\r\n");
        let safe = d.app_safe().unwrap();
        assert_eq!(safe.text(), "q stop\r\n  Q {x} stop # later\r\nRIGHT seek 5\r\n");
        assert!(InputDoc::parse("RIGHT seek 5\n").app_safe().is_none());
    }
}
