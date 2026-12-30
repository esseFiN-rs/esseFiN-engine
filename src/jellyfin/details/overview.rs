//! Descriptions (ITEM-051, ITEM-214). Servers send Markdown, HTML and both at once. This makes
//! plain Markdown of it: emphasis, links and lists, and `<u>`; headings become bold lines, and
//! pictures, quotes and rules go.

use crate::text::{self, decode_entities};

/// A description in both forms.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Overview {
    pub markdown: String,
    /// The same without any markup, for where links cannot be pressed.
    pub plain: String,
    pub has_links: bool,
}

impl Overview {
    pub fn new(from_server: &str) -> Self {
        let markdown = with_breaks(&spaced(&markdown(from_server)));
        let plain = spaced(&text::plain_text(from_server).replace("\r\n", "\n"));
        Overview { has_links: markdown.contains("]("), markdown, plain }
    }

    pub fn is_empty(&self) -> bool {
        self.plain.trim().is_empty()
    }
}

/// The value of an attribute of a tag.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let at = tag.to_ascii_lowercase().find(&format!("{name}="))?;
    let rest = &tag[at + name.len() + 1..];
    let value = match rest.chars().next()? {
        q @ ('"' | '\'') => rest[1..].split(q).next()?,
        _ => rest.split([' ', '>']).next()?,
    };
    Some(decode_entities(value))
}

/// An address that cannot end the link early.
fn address(url: &str) -> String {
    url.replace(' ', "%20").replace('(', "%28").replace(')', "%29")
}

/// Tags as Markdown; unknown ones go. A `<` that starts no tag stays one.
fn without_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut links: Vec<Option<String>> = Vec::new();
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let is_tag = tail[1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/' || c == '!');
        let (Some(end), true) = (tail.find('>'), is_tag) else {
            out.push_str("\\<");
            rest = &tail[1..];
            continue;
        };
        let tag = &tail[1..end];
        let closing = tag.starts_with('/');
        let name: String = tag.trim_start_matches('/').chars().take_while(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
        match (name.as_str(), closing) {
            ("br", _) => out.push('\n'),
            ("p" | "div", _) => out.push_str("\n\n"),
            ("b" | "strong", _) => out.push_str("**"),
            ("i" | "em", _) => out.push('*'),
            ("s" | "strike" | "del", _) => out.push_str("~~"),
            ("u", false) => out.push_str("<u>"),
            ("u", true) => out.push_str("</u>"),
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", false) => out.push_str("\n\n**"),
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", true) => out.push_str("**\n\n"),
            ("li", false) => out.push_str("\n- "),
            ("ul" | "ol", _) => out.push('\n'),
            ("a", false) => {
                let to = attribute(tag, "href").filter(|h| h.starts_with("http://") || h.starts_with("https://"));
                out.push_str(if to.is_some() { "[" } else { "" });
                links.push(to);
            }
            ("a", true) => {
                if let Some(Some(to)) = links.pop() {
                    out.push_str(&format!("]({})", address(&to)));
                }
            }
            _ => {}
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    // Links that were never closed.
    for to in links.into_iter().flatten() {
        out.push_str(&format!("]({})", address(&to)));
    }
    out
}

fn is_rule(line: &str) -> bool {
    let line: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    line.len() >= 3 && ['-', '*', '_'].iter().any(|c| line.chars().all(|l| l == *c))
}

/// Without `![…](…)`.
fn without_pictures(line: &str) -> String {
    let (mut out, mut rest) = (String::new(), line);
    while let Some(at) = rest.find("![") {
        let tail = &rest[at..];
        let end = tail.find("](").and_then(|mid| Some(mid + tail[mid..].find(')')?));
        let Some(end) = end else { break };
        out.push_str(&rest[..at]);
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

fn markdown(from_server: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut in_code = false;
    for raw in without_html(&from_server.replace("\r\n", "\n")).lines() {
        let mut line = raw.trim_start();
        if line.starts_with("```") || line.starts_with("~~~") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            lines.push(line.to_owned());
            continue;
        }
        if is_rule(line) {
            continue;
        }
        while let Some(quoted) = line.strip_prefix('>') {
            line = quoted.trim_start();
        }
        let heading = line.starts_with('#').then(|| line.trim_matches('#').trim());
        lines.push(match heading {
            Some("") => String::new(),
            Some(text) => without_pictures(&format!("**{text}**")),
            None => without_pictures(line),
        });
    }
    decode_entities(lines.join("\n").trim())
        .replace('\u{a0}', " ")
        .replace('<', "\\<")
        .replace("\\<u>", "<u>")
        .replace("\\</u>", "</u>")
        .replace("\\\\<", "\\<")
}

/// With an empty line between paragraphs. Biographies often have none: a long line that ends a
/// sentence ends a paragraph. Short lines, as in lists, stay together.
fn spaced(text: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut blank = false;
    for line in text.lines().map(str::trim_end) {
        if line.trim().is_empty() {
            blank = true;
            continue;
        }
        if let Some(before) = out.last() {
            let sentence = before.trim_end_matches(['"', '\'', ')', '\u{201d}', '*', '_']).ends_with(['.', '!', '?', ':']);
            if blank || (sentence && before.chars().count() >= 60) {
                out.push("");
            }
        }
        out.push(line);
        blank = false;
    }
    out.join("\n")
}

/// Markdown would put lines that follow each other on one line: two spaces at the end keep them.
fn with_breaks(markdown: &str) -> String {
    let lines: Vec<&str> = markdown.lines().collect();
    let stays = |i: usize| lines.get(i + 1).is_some_and(|next| !next.is_empty() && !next.starts_with("- ") && !lines[i].is_empty());
    lines.iter().enumerate().map(|(i, line)| if stays(i) { format!("{line}  ") } else { line.to_string() }).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_becomes_markdown() {
        assert_eq!(markdown("<p>One <b>two</b> <i>three</i></p><p>four<br/>five</p>"), "One **two** *three*\n\n\n\nfour\nfive");
        assert_eq!(markdown("See <a href=\"https://example.org/a (b)\">here</a> or <a href='javascript:x()'>not</a>"), "See [here](https://example.org/a%20%28b%29) or not");
        assert_eq!(markdown("<ul><li>a</li><li>b</li></ul>"), "- a\n- b");
        assert_eq!(markdown("<a href=https://example.org>open"), "[open](https://example.org)");
    }

    #[test]
    fn only_plain_markdown_is_left() {
        assert_eq!(markdown("# Title #\n> quoted\n---\nA ![pic](x.png)line"), "**Title**\nquoted\nA line");
        assert_eq!(markdown("```\n# code\n```"), "# code");
        assert_eq!(markdown("a < b &amp; c &lt;d&gt;"), "a \\< b & c \\<d>");
        assert_eq!(markdown("<u>under</u>\r\nnext"), "<u>under</u>\nnext");
    }

    #[test]
    fn paragraphs_are_set_apart() {
        let long = "Stanley Kubrick was an American film director, screenwriter and producer of note.";
        assert_eq!(spaced(&format!("{long}\nHe was born in Manhattan.\nShort line\nAnother")), format!("{long}\n\nHe was born in Manhattan.\nShort line\nAnother"));
        assert_eq!(spaced("a\n\n\n\nb"), "a\n\nb");
        assert_eq!(spaced("  \nonly\n"), "only");
        assert!(spaced(&format!("{long} \"unique among them.\"\nNext")).ends_with("\n\nNext"));
    }

    #[test]
    fn both_forms() {
        let o = Overview::new("<b>Bold</b> &amp; <a href=\"https://example.org\">link</a>");
        assert_eq!((o.markdown.as_str(), o.plain.as_str(), o.has_links), ("**Bold** & [link](https://example.org)", "Bold & link", true));
        assert!(Overview::new(" \n").is_empty() && !o.is_empty());
        // Short lines stay lines.
        assert_eq!(Overview::new("Cast:\nA\n- b\n- c\n\nd").markdown, "Cast:  \nA\n- b\n- c\n\nd");
    }
}
