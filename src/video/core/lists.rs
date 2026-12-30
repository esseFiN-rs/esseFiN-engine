//! Lists that the user's mpv options build line by line (`glsl-shaders-append`, `vf-add`, …).

/// Key suffix of such a list (see [`group_list_changes`]).
pub const LIST_GROUP: &str = "\u{0}list";

/// Fold the lines of every list option the user changes with modifiers (`glsl-shaders-append`
/// repeated, `vf-add`, …) into one entry `<option>\0list` that lists all of that option's lines in
/// file order. Such lines only make sense together: one changed or removed line means the list
/// is rebuilt from the start, which a per-key diff cannot express.
pub fn group_list_changes(opts: &[(String, String)], modifier_base: &dyn Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    let bases: Vec<String> = opts.iter().filter_map(|(k, _)| modifier_base(k)).collect();
    let mut out: Vec<(String, String)> = Vec::new();
    for (k, v) in opts {
        let base = modifier_base(k).or_else(|| bases.contains(k).then(|| k.clone()));
        match base {
            Some(b) => {
                let key = format!("{b}{LIST_GROUP}");
                let line = format!("{k}\u{2}{v}");
                match out.iter_mut().find(|(n, _)| *n == key) {
                    Some(e) => {
                        e.1.push('\u{1}');
                        e.1.push_str(&line);
                    }
                    None => out.push((key, line)),
                }
            }
            None => out.push((k.clone(), v.clone())),
        }
    }
    out
}

/// The `(option, value)` lines of a list group.
pub fn split_list_group(v: &str) -> Vec<(String, String)> {
    v.split('\u{1}').filter_map(|l| l.split_once('\u{2}')).map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::super::{changed_options, config};
    use super::*;

    fn o(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn repeated_list_modifiers_are_applied_as_one_list() {
        let base = |k: &str| config::list_change(k).map(|(b, _)| b.to_owned());
        let first = o(&[("volume", "50"), ("glsl-shaders-append", "a.glsl"), ("glsl-shaders-append", "b.glsl")]);
        let g = group_list_changes(&first, &base);
        assert_eq!(g.len(), 2);
        assert_eq!(g[1].0, format!("glsl-shaders{LIST_GROUP}"));
        assert_eq!(split_list_group(&g[1].1), o(&[("glsl-shaders-append", "a.glsl"), ("glsl-shaders-append", "b.glsl")]));
        let mut applied = BTreeMap::new();
        assert_eq!(changed_options(&mut applied, &g).len(), 2);
        // Removing the second line or editing the first changes the group: the list is rebuilt.
        let fewer = group_list_changes(&o(&[("volume", "50"), ("glsl-shaders-append", "a.glsl")]), &base);
        let changed = changed_options(&mut applied, &fewer);
        assert_eq!(changed.len(), 1);
        assert_eq!(split_list_group(&changed[0].1), o(&[("glsl-shaders-append", "a.glsl")]));
        let edited = group_list_changes(&o(&[("volume", "50"), ("glsl-shaders-append", "c.glsl")]), &base);
        assert_eq!(changed_options(&mut applied, &edited).len(), 1);
        // A plain value of the same option joins the group, in file order.
        let mixed = group_list_changes(&o(&[("vf", "a"), ("vf-add", "b")]), &base);
        assert_eq!(mixed.len(), 1);
        assert_eq!(split_list_group(&mixed[0].1), o(&[("vf", "a"), ("vf-add", "b")]));
    }
}
