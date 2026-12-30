//! What is wrong in the files, line by line. Errors are not saved, warnings are: an option nobody
//! knows may belong to a newer mpv or to a script.

use std::collections::HashMap;

use super::Msg;
use super::catalog::{Catalog, Check, check_option};
use super::conf::{self, ConfDoc};
use super::inputconf::{self, InputDoc, parse_chain};
use super::keys::normalize_sequence;
use super::protected;

#[derive(Debug, Clone, PartialEq)]
pub struct Diag {
    /// 0-based line.
    pub line: usize,
    pub error: bool,
    pub msg: Msg,
}

impl Diag {
    fn err(line: usize, msg: Msg) -> Diag {
        Diag { line, error: true, msg }
    }
    fn warn(line: usize, msg: Msg) -> Diag {
        Diag { line, error: false, msg }
    }
}

/// `mpv.conf` diagnostics.
pub fn conf(doc: &ConfDoc, cat: &Catalog) -> Vec<Diag> {
    let mut out = Vec::new();
    for (i, l) in doc.lines.iter().enumerate() {
        match &l.kind {
            conf::Kind::Unparsed(m) => out.push(Diag::err(i, m.clone())),
            conf::Kind::Option(o) => {
                if protected::is_protected(&o.name) {
                    out.push(Diag::warn(i, Msg::new("MpvConfManagedIgnored", &[&o.name])));
                    continue;
                }
                if let Some(m) = protected::value_warning(&o.name, o.value.as_deref()) {
                    out.push(Diag::warn(i, m));
                    continue;
                }
                match check_option(cat, &o.name, o.value.as_deref()) {
                    Check::Ok => {}
                    Check::Warning(m) => out.push(Diag::warn(i, m)),
                    Check::Error(m) => out.push(Diag::err(i, m)),
                }
            }
            _ => {}
        }
    }
    out
}

/// Check one binding's key and command. `Err` = the first problem.
pub fn binding(cat: &Catalog, key: &str, command: &str) -> Result<(), Msg> {
    if !cat.keys.is_empty()
        && let Err(bad) = normalize_sequence(key, &|k| cat.is_key_name(k))
    {
        return Err(Msg::new("MpvConfUnknownKey", &[&bad]));
    }
    let chain = parse_chain(command)?;
    if chain.is_empty() {
        return Err(Msg::new("MpvConfErrNoCommand", &[]));
    }
    if cat.commands.is_empty() {
        return Ok(());
    }
    for c in &chain {
        let Some(info) = cat.commands.get(&c.name) else {
            return Err(Msg::new("MpvConfUnknownCommand", &[&c.name]));
        };
        let n = c.args.len();
        if n < info.min_args() {
            return Err(Msg::new("MpvConfTooFewArgs", &[&c.name, &info.min_args().to_string()]));
        }
        if let Some(max) = info.max_args().filter(|m| n > *m) {
            return Err(Msg::new("MpvConfTooManyArgs", &[&c.name, &max.to_string()]));
        }
    }
    Ok(())
}

/// What the app changes in a (valid) command: `quit` stops playback instead, `apply-profile
/// encoding` is ignored.
pub fn binding_note(command: &str) -> Option<Msg> {
    let chain = parse_chain(command).ok()?;
    if let Some(c) = chain.iter().find(|c| inputconf::QUIT_COMMANDS.contains(&c.name.as_str())) {
        return Some(Msg::new("MpvConfQuitStops", &[&c.name]));
    }
    chain
        .iter()
        .filter(|c| c.name == "apply-profile")
        .find_map(|c| c.args.first().filter(|p| protected::is_protected_profile(p)))
        .map(|p| Msg::new("MpvConfProtectedProfile", &[p]))
}

/// `input.conf` diagnostics, including keys bound twice in one section (warning).
pub fn input(doc: &InputDoc, cat: &Catalog) -> Vec<Diag> {
    let mut out = Vec::new();
    let mut seen: HashMap<(String, String), usize> = HashMap::new();
    for (i, l) in doc.lines.iter().enumerate() {
        match &l.kind {
            inputconf::Kind::Unparsed(m) => out.push(Diag::err(i, m.clone())),
            inputconf::Kind::Binding(b) => {
                if let Err(m) = binding(cat, &b.key, &b.command) {
                    out.push(Diag::err(i, m));
                    continue;
                }
                if let Some(m) = binding_note(&b.command) {
                    out.push(Diag::warn(i, m));
                    continue;
                }
                let key = normalize_sequence(&b.key, &|k| cat.is_key_name(k) || cat.keys.is_empty()).map(|v| v.join("-")).unwrap_or_else(|_| b.key.clone());
                let sec = b.section.clone().unwrap_or_else(|| "default".into());
                if let Some(first) = seen.get(&(key.clone(), sec.clone())) {
                    out.push(Diag::warn(i, Msg::new("MpvConfDuplicateKey", &[&b.key, &(first + 1).to_string()])));
                } else {
                    seen.insert((key, sec), i);
                }
            }
            _ => {}
        }
    }
    out
}

/// Lines of a script options file mpv ignores (no `=`).
pub fn script_opts(doc: &super::scriptopts::ScriptOptsDoc) -> Vec<Diag> {
    doc.lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.kind == super::scriptopts::Kind::Ignored)
        .map(|(i, _)| Diag::warn(i, Msg::new("MpvConfIgnoredLine", &[])))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::catalog::tests::fake;
    use super::super::tests::en;
    use super::*;

    fn render(d: &[Diag]) -> Vec<(usize, bool, String)> {
        d.iter().map(|d| (d.line + 1, d.error, en(&d.msg))).collect()
    }

    #[test]
    fn conf_diagnostics() {
        let doc = ConfDoc::parse("# x\nvidoe-sync=audio\nvolume=1200\nvo=gpu\n[p\nfullscreen\nsub-color=\"#FFF\nprofile=encoding\n");
        let d = render(&conf(&doc, &fake()));
        assert_eq!(
            d,
            vec![
                (2, false, "Unknown option “vidoe-sync”".to_string()),
                (3, true, "“volume” must be -1–1000".to_string()),
                (4, false, "“vo” is managed by esseFiN and ignored".to_string()),
                (5, true, "Missing ] after the profile name".to_string()),
                (7, true, "Unterminated quote".to_string()),
                (8, false, "The built-in profile encoding sets options managed by esseFiN and is ignored".to_string()),
            ]
        );
    }

    #[test]
    fn input_diagnostics() {
        let doc = InputDoc::parse("RIGHT seek 5\nNOPE seek 5\nLEFT frobnicate\nUP seek\nDOWN quit 1 2\nRIGHT seek 10\nRIGHT {x} seek 1\ng-ENTER show-text \"hi\"\nz\nq quit\nQ quit-watch-later\n");
        let d = render(&input(&doc, &fake()));
        assert_eq!(
            d,
            vec![
                (2, true, "Unknown key name “NOPE”".to_string()),
                (3, true, "Unknown command “frobnicate”".to_string()),
                (4, true, "“seek” needs at least 1 argument(s)".to_string()),
                (5, true, "“quit” takes at most 1 argument(s)".to_string()),
                (6, false, "“RIGHT” is already bound on line 1".to_string()),
                (9, true, "Unfinished key binding: the command is missing".to_string()),
                (10, false, "“quit” stops playback here: esseFiN keeps running".to_string()),
                (11, false, "“quit-watch-later” stops playback here: esseFiN keeps running".to_string()),
            ]
        );
    }
}
