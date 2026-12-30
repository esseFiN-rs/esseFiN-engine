//! The last searches of a user that led somewhere (KUR-023). They are kept on this device only
//! and deleted when the user signs out.

use crate::jellyfin::session::Session;

const KEY: &str = "recentSearches";
const MOST: usize = 8;

/// The list with `text` in front: once each (upper and lower case are the same), eight at most.
fn with(mut list: Vec<String>, text: &str) -> Vec<String> {
    let text = text.trim();
    if text.is_empty() {
        return list;
    }
    let key = text.to_lowercase();
    list.retain(|t| t.to_lowercase() != key);
    list.insert(0, text.to_owned());
    list.truncate(MOST);
    list
}

fn parse(json: Option<&str>) -> Vec<String> {
    json.and_then(|j| serde_json::from_str(j).ok()).unwrap_or_default()
}

/// The newest first.
pub fn list(session: &Session) -> Vec<String> {
    parse(session.settings.app().get(KEY, Some(&session.user_id())).as_deref())
}

fn save(session: &Session, list: &[String]) {
    let json = (!list.is_empty()).then(|| serde_json::to_string(list).unwrap_or_default());
    session.settings.app().set(KEY, json.as_deref(), Some(&session.user_id()));
}

pub fn add(session: &Session, text: &str) {
    save(session, &with(list(session), text));
}

pub fn remove(session: &Session, text: &str) {
    save(session, &list(session).into_iter().filter(|t| t != text).collect::<Vec<_>>());
}

pub fn clear(session: &Session) {
    save(session, &[]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eight_once_each() {
        let list = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(with(list(&["b", "Frieren"]), " frieren "), ["frieren", "b"]);
        assert_eq!(with(list(&["a"]), "  "), ["a"]);
        let nine = (0..9).fold(Vec::new(), |l, i| with(l, &i.to_string()));
        assert_eq!(nine, ["8", "7", "6", "5", "4", "3", "2", "1"]);
        assert_eq!(parse(Some(&serde_json::to_string(&nine).unwrap())), nine);
        assert!(parse(None).is_empty() && parse(Some("{broken")).is_empty());
    }
}
