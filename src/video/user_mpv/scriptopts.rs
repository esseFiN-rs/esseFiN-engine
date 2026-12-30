//! `script-opts/<script>.conf`: `key=value` lines as mpv's `options.lua` reads them (no
//! trimming, no quoting; `#` only starts a comment at the beginning of a line; lines without
//! `=` are ignored by mpv).

use super::conf::{dominant_eol, split_lines};

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Blank,
    Comment,
    Pair { key: String, value: String },
    /// Ignored by mpv (no `=`).
    Ignored,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub raw: String,
    pub eol: String,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ScriptOptsDoc {
    pub lines: Vec<Line>,
}

pub fn parse_line(raw: &str) -> Kind {
    if raw.trim().is_empty() {
        Kind::Blank
    } else if raw.starts_with('#') {
        Kind::Comment
    } else if let Some((k, v)) = raw.split_once('=') {
        Kind::Pair { key: k.to_owned(), value: v.to_owned() }
    } else {
        Kind::Ignored
    }
}

impl ScriptOptsDoc {
    pub fn parse(text: &str) -> Self {
        ScriptOptsDoc { lines: split_lines(text).into_iter().map(|(raw, eol)| Line { kind: parse_line(&raw), raw, eol }).collect() }
    }

    pub fn text(&self) -> String {
        self.lines.iter().map(|l| format!("{}{}", l.raw, l.eol)).collect()
    }

    pub fn pairs(&self) -> Vec<(usize, &str, &str)> {
        self.lines
            .iter()
            .enumerate()
            .filter_map(|(i, l)| match &l.kind {
                Kind::Pair { key, value } => Some((i, key.as_str(), value.as_str())),
                _ => None,
            })
            .collect()
    }

    /// Set line `i` to `key=value`, or append it (`None`). Returns the line index.
    pub fn set(&mut self, i: Option<usize>, key: &str, value: &str) -> usize {
        let raw = format!("{key}={value}");
        match i.filter(|i| *i < self.lines.len()) {
            Some(i) => {
                self.lines[i].kind = parse_line(&raw);
                self.lines[i].raw = raw;
                i
            }
            None => {
                let eol = dominant_eol(self.lines.iter().map(|l| l.eol.as_str())).to_owned();
                if let Some(last) = self.lines.last_mut() {
                    if last.eol.is_empty() {
                        last.eol = eol.clone();
                    }
                }
                self.lines.push(Line { kind: parse_line(&raw), raw, eol });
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_edits() {
        let t = "# osc\r\nlayout=bottombar\r\n  seekbarstyle = bar\r\nnot a pair\r\nvisibility=auto";
        let mut d = ScriptOptsDoc::parse(t);
        assert_eq!(d.text(), t);
        let p = d.pairs();
        assert_eq!(p.len(), 3);
        assert_eq!((p[1].1, p[1].2), ("  seekbarstyle ", " bar"));
        assert_eq!(d.lines[3].kind, Kind::Ignored);
        d.set(Some(1), "layout", "box");
        assert_eq!(d.lines[1].raw, "layout=box");
        let i = d.set(None, "hidetimeout", "2000");
        assert_eq!(d.text(), "# osc\r\nlayout=box\r\n  seekbarstyle = bar\r\nnot a pair\r\nvisibility=auto\r\nhidetimeout=2000\r\n");
        d.remove_line(i);
        assert_eq!(d.lines.len(), 5);
    }
}
