//! The dictionaries for Japanese among the settings.

use serde_json::Value;

use super::rows::{Group, Item, written};
use super::{Card, Choice, Kind, Tab, card_of, put};
use crate::dictionaries::{Dictionaries, Dictionary, State};
use crate::text::Texts;

/// How large it is, and what sets it apart.
pub fn about(dictionary: Dictionary, texts: &Texts) -> String {
    let pin = dictionary.pin();
    let sizes = texts.tr_args("DictionarySizes", &[&(pin.bytes / 1_000_000).to_string(), &pin.on_disk_mb.to_string()]);
    let words = texts.tr(match dictionary {
        Dictionary::Ipadic => "DictionaryIpadicHelp",
        Dictionary::Sudachi => "DictionarySudachiHelp",
    });
    format!("{words} {sizes}")
}

pub fn card(all: &Dictionaries, texts: &Texts) -> Card {
    card_of(group(all, texts))
}

/// Presses one of the buttons of [`card`]. False: it has no such button now.
pub fn set(all: &Dictionaries, texts: &Texts, id: &str, value: &Value) -> bool {
    put(vec![group(all, texts)], id, value)
}

fn group(all: &Dictionaries, texts: &Texts) -> Group {
    let button = |value: &str, key: &str| Choice { value: value.into(), label: texts.tr(key) };
    let kind = |now: String, buttons: Vec<Choice>| Kind::Actions { now, buttons };
    let in_use = || texts.tr("DictionaryInUse");
    let (none, me) = (all.in_use().is_none(), all.clone());
    let none = if none { kind(in_use(), Vec::new()) } else { kind(String::new(), vec![button("use", "TlSetupUse")]) };
    let mut items: Vec<Item> = vec![written("dictionary:none", texts.tr("DictionaryNone"), none, move |_| me.use_one(None)).help(texts.tr("DictionaryNoneHelp"))];
    for (dictionary, state) in all.states().iter() {
        let (dictionary, me) = (*dictionary, all.clone());
        let mut help = about(dictionary, texts);
        let kind = match state {
            State::Missing => kind(String::new(), vec![button("get", "Download")]),
            State::Downloading(percent) => kind(format!("{percent} %"), vec![button("cancel", "ButtonCancel")]),
            State::Failed(why) => {
                help = texts.tr_args("DictionaryFailed", &[why]);
                kind(String::new(), vec![button("get", "Retry"), button("cancel", "ButtonCancel")])
            }
            State::Installed => kind(String::new(), vec![button("use", "TlSetupUse"), button("remove", "ButtonRemove")]),
            State::InUse => kind(in_use(), vec![button("remove", "ButtonRemove")]),
        };
        let press = move |value: &Value| match value.as_str() {
            Some("get") => me.get(dictionary),
            Some("cancel") => me.cancel(dictionary),
            Some("use") => me.use_one(Some(dictionary)),
            Some("remove") => me.remove(dictionary),
            _ => {}
        };
        let id = format!("dictionary:{}", dictionary.name().to_lowercase());
        items.push(written(&id, dictionary.name().to_owned(), kind, press).help(help));
    }
    Group { tab: Tab::Subtitles, title: texts.tr("HeaderJapaneseDictionary"), note: texts.tr("JapaneseDictionaryHelp"), items }
}
