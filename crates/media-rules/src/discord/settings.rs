//! What a user chose. Kept per user of a server: whoever signs in next on the same profile starts
//! with everything off.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::facts::{Kind, Level};
use crate::ids::Who;

/// `discord.json` of the profile.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct People {
    people: BTreeMap<String, Person>,
}

impl People {
    fn key(who: &Who) -> String {
        format!("{}/{}", plain_id(&who.server), plain_id(&who.user))
    }

    pub fn get(&self, who: &Who) -> Person {
        self.people.get(&Self::key(who)).cloned().unwrap_or_default()
    }

    pub fn put(&mut self, who: &Who, person: Person) {
        self.people.insert(Self::key(who), person);
    }
}

/// Lower case, without dashes: servers write ids in both ways.
pub fn plain_id(id: &str) -> String {
    id.trim().replace('-', "").to_lowercase()
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Person {
    pub on: bool,
    /// The application of this user.
    pub id: String,
    /// Discord has said yes to it once: the three steps are done.
    pub known: bool,
    /// What Discord calls it; it told us once.
    pub app_name: String,
    /// Taken off in the player's menu, until it is put on again.
    pub hidden: bool,
    pub look: Look,
    pub left_out: LeftOut,
}

impl Person {
    /// Is there anything to do at all?
    pub fn is_set_up(&self) -> bool {
        self.on && !self.id.is_empty()
    }

    /// Another application: nothing is known about it yet.
    pub fn set_id(&mut self, id: &str) {
        if self.id != id {
            (self.id, self.known, self.app_name) = (id.to_owned(), false, String::new());
        }
    }
}

/// Libraries and items that are never shown, by id.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LeftOut {
    pub libraries: BTreeMap<String, String>,
    pub items: BTreeMap<String, String>,
}

impl LeftOut {
    pub fn has(&self, id: &str) -> bool {
        let id = plain_id(id);
        self.libraries.contains_key(&id) || self.items.contains_key(&id)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Time {
    #[default]
    Bar,
    Gone,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Picture {
    #[default]
    Poster,
    Own,
    Icon,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Paused {
    Keep,
    AtOnce,
    After5,
    #[default]
    After10,
    After30,
}

impl Paused {
    /// Seconds until the status goes.
    pub fn limit(self) -> Option<u64> {
        match self {
            Paused::Keep => None,
            Paused::AtOnce => Some(0),
            Paused::After5 => Some(300),
            Paused::After10 => Some(600),
            Paused::After30 => Some(1800),
        }
    }
}

/// What stands beside the name in the member list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Member {
    #[default]
    Title,
    Second,
    Name,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Link {
    Off,
    #[default]
    Title,
    Button,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OwnButton {
    pub text: String,
    pub address: String,
}

/// Texts the user changed; None: the original.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lines {
    pub first: Option<String>,
    pub second: Option<String>,
    pub picture: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    First,
    Second,
    Picture,
}

impl Line {
    pub fn original(self, kind: Kind) -> &'static str {
        match (self, kind) {
            (Line::First, Kind::Episode) => "{series}",
            (Line::First, Kind::Browsing) => "",
            (Line::First, _) => "{title}",
            (Line::Second, Kind::Film) => "{year} · {group}",
            (Line::Second, Kind::Episode) => "{number} · {group} · {title}",
            (Line::Second, Kind::Music | Kind::Other) => "{artist}",
            (Line::Second, Kind::LiveTv) => "{channel}",
            (Line::Picture, Kind::Music) => "{album}",
            _ => "",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    /// Only what differs from [`Look::shows`]'s defaults.
    pub kinds: BTreeMap<Kind, bool>,
    pub level: Level,
    pub time: Time,
    pub picture: Picture,
    pub own_picture: String,
    pub paused: Paused,
    pub member: Member,
    pub link: Link,
    pub buttons: [OwnButton; 2],
    /// The name at the top.
    pub name: String,
    /// Say when watching together.
    pub group: bool,
    pub texts: BTreeMap<Kind, Lines>,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            kinds: BTreeMap::new(),
            level: Level::default(),
            time: Time::default(),
            picture: Picture::default(),
            own_picture: String::new(),
            paused: Paused::default(),
            member: Member::default(),
            link: Link::default(),
            buttons: Default::default(),
            name: String::new(),
            group: true,
            texts: BTreeMap::new(),
        }
    }
}

impl Look {
    /// Everything but browsing, unless it was switched.
    pub fn shows(&self, kind: Kind) -> bool {
        self.kinds.get(&kind).copied().unwrap_or(kind != Kind::Browsing)
    }

    fn own(&self, kind: Kind, line: Line) -> Option<&String> {
        let l = self.texts.get(&kind)?;
        match line {
            Line::First => l.first.as_ref(),
            Line::Second => l.second.as_ref(),
            Line::Picture => l.picture.as_ref(),
        }
    }

    pub fn text(&self, kind: Kind, line: Line) -> &str {
        self.own(kind, line).map_or(line.original(kind), String::as_str)
    }

    pub fn is_original(&self, kind: Kind, line: Line) -> bool {
        self.own(kind, line).is_none()
    }

    /// The original text is not written down: it may become a better one.
    pub fn set_text(&mut self, kind: Kind, line: Line, text: &str) {
        let own = (text != line.original(kind)).then(|| text.to_owned());
        let l = self.texts.entry(kind).or_default();
        match line {
            Line::First => l.first = own,
            Line::Second => l.second = own,
            Line::Picture => l.picture = own,
        }
        self.texts.retain(|_, l| *l != Lines::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_is_off_until_somebody_turns_it_on() {
        let p = Person::default();
        assert!(!p.on && p.id.is_empty() && !p.is_set_up());
        assert!(!Person { on: true, ..Default::default() }.is_set_up(), "an ID is needed too");
        let l = Look::default();
        assert!(Kind::ALL.into_iter().all(|k| l.shows(k) == (k != Kind::Browsing)));
        assert_eq!((l.level, l.time, l.picture, l.paused.limit(), l.member, l.link, l.group), (Level::Everything, Time::Bar, Picture::Poster, Some(600), Member::Title, Link::Title, true));
    }

    #[test]
    fn every_user_has_their_own() {
        let who = |s: &str, u: &str| Who { server: s.into(), user: u.into() };
        let mut p = People::default();
        p.put(&who("A-1", "b"), Person { on: true, id: "1".into(), ..Default::default() });
        assert!(p.get(&who("a1", "B")).on, "dashes and capitals make no difference");
        assert_eq!(p.get(&who("a1", "child")), Person::default());
        assert_eq!(p.get(&who("other", "b")), Person::default());
        let back: People = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back, p);
    }

    #[test]
    fn a_file_of_an_older_or_newer_kurara_can_be_read() {
        let p: People = serde_json::from_str(r#"{"people":{"a/b":{"on":true,"id":"5","new":1,"look":{"kinds":{"Browsing":true},"later":[]}}}}"#).unwrap();
        let p = p.get(&Who { server: "a".into(), user: "b".into() });
        assert!(p.on && p.look.shows(Kind::Browsing) && p.look.group);
    }

    #[test]
    fn a_text_that_is_the_original_again_is_not_kept() {
        let mut l = Look::default();
        l.set_text(Kind::Film, Line::Second, "{year}");
        assert_eq!((l.text(Kind::Film, Line::Second), l.is_original(Kind::Film, Line::Second)), ("{year}", false));
        assert!(l.is_original(Kind::Episode, Line::Second));
        l.set_text(Kind::Film, Line::Second, "{year} · {group}");
        assert_eq!(l, Look::default());
        l.set_text(Kind::Film, Line::Second, "");
        assert_eq!(l.text(Kind::Film, Line::Second), "", "no second line is a choice");
    }

    #[test]
    fn every_word_of_an_original_fits_its_kind() {
        for k in Kind::ALL {
            for l in [Line::First, Line::Second, Line::Picture] {
                let p = crate::discord::pattern::Pattern::new(l.original(k));
                for w in crate::discord::pattern::Word::ALL {
                    assert!(!p.has(w) || k.words().contains(&w), "{k:?} {w:?}");
                }
            }
        }
    }
}
