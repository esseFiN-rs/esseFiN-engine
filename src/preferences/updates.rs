//! The version of the program among the settings, and a newer one.

use serde_json::Value;

use super::desktop::Desktop;
use super::rows::{Group, Item, written};
use super::{Card, Choice, Kind, Tab, card_of, put};
use crate::settings::desktop::{DesktopSettings, update_check_enabled};
use crate::text::Texts;
use crate::updates::{State, Updates};

/// The row of the version. Its buttons have these values; what the last two do is the program's
/// own business.
pub const VERSION: &str = "update";
pub const LOOK: &str = "look";
/// Ends the program and starts the new version.
pub const RESTART: &str = "restart";
/// Opens the page of the releases.
pub const PAGE: &str = "page";

const SWITCH: (&str, &str) = ("main", "checkForUpdates");

/// Whether to look when the program starts, and to put in what waits.
pub fn by_itself(settings: &DesktopSettings) -> bool {
    update_check_enabled() && settings.get_bool(SWITCH.0, SWITCH.1)
}

pub fn card(updates: &Updates, settings: &DesktopSettings, texts: &'static Texts) -> Card {
    card_of(group(updates, settings, texts))
}

/// Sets a value of [`card`], or presses its button [`LOOK`]. False: it has no such row or button.
pub fn set(updates: &Updates, settings: &DesktopSettings, texts: &'static Texts, id: &str, value: &Value) -> bool {
    let done = put(vec![group(updates, settings, texts)], id, value);
    // Whoever switches it on does not want to wait until the next start.
    if done && id != VERSION && by_itself(settings) {
        updates.look();
    }
    done
}

/// How far a download is: "31 of 74 MB".
pub fn amount(got: u64, size: u64, texts: &Texts) -> String {
    let mb = |bytes: u64| (bytes as f64 / 1e6).round().to_string();
    texts.tr_args("UpdateAmount", &[&mb(got), &mb(size.max(got))])
}

fn group(updates: &Updates, settings: &DesktopSettings, texts: &'static Texts) -> Group {
    let button = |value: &str, label: String| Choice { value: value.into(), label };
    let buttons = |buttons: Vec<Choice>| Kind::Actions { now: String::new(), buttons };
    let again = |key: &str| buttons(vec![button(LOOK, texts.tr(key))]);
    let state = updates.state();
    let (says, kind) = match &state {
        // (Switched off for the whole computer.)
        _ if !update_check_enabled() => (String::new(), buttons(Vec::new())),
        State::Unknown => (texts.tr("UpdateUnknown"), again("UpdateLook")),
        State::Looking => (texts.tr("UpdateLooking"), buttons(Vec::new())),
        State::Newest => (texts.tr("UpdateNewest"), again("UpdateLook")),
        State::Fetching { version, got, size } => {
            let says = texts.tr_args("UpdateFetching", &[version, &amount(*got, *size, texts)]);
            (says, Kind::Progress(state.percent().unwrap_or_default()))
        }
        State::Ready(version) => (texts.tr_args("UpdateReady", &[version]), buttons(vec![button(RESTART, texts.tr("UpdateRestart"))])),
        State::Elsewhere(version) => (texts.tr_args("UpdateElsewhere", &[version]), buttons(vec![button(PAGE, texts.tr_args("UpdateGet", &[version]))])),
        State::Failed(why) => (texts.tr_args("UpdateFailed", &[why]), again("Retry")),
    };
    let program = updates.program();
    let me = updates.clone();
    let press = move |value: &Value| {
        if value == LOOK {
            me.look();
        }
    };
    let version = written(VERSION, format!("{} {}", program.name, program.version), kind, press).help(says);
    let switch: Option<Item> = Desktop::new(settings.clone(), texts, false).one(SWITCH.0, SWITCH.1);
    Group { tab: Tab::Appearance, title: texts.tr("HeaderUpdates"), note: String::new(), items: switch.into_iter().chain([version]).collect() }
}
