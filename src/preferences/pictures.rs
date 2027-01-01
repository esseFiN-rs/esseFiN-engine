//! The pictures that are kept on the disk, among the settings.

use serde_json::Value;

use super::rows::{Group, pick, written};
use super::{Card, Choice, Kind, Tab, card_of, put};
use crate::jellyfin::pictures::{Pictures, Stored};
use crate::settings::app::{AppSettings, PICTURE_STORES};
use crate::text::Texts;

/// How much they may take.
pub const LIMIT: &str = "pictureStore";
/// What they take now, with the button [`CLEAR`].
pub const KEPT: &str = "clearPictures";
pub const CLEAR: &str = "clear";

/// What they take is in it after [`Pictures::count`], which a page calls when it opens.
pub fn card(app: &AppSettings, pictures: &Pictures, texts: &Texts) -> Card {
    card_of(group(app, pictures, texts))
}

/// Sets a value of [`card`], which holds at once, or presses its button. False: it has no such row
/// or button.
pub fn set(app: &AppSettings, pictures: &Pictures, texts: &Texts, id: &str, value: &Value) -> bool {
    put(vec![group(app, pictures, texts)], id, value)
}

const MB: u64 = 1024 * 1024;

/// As people say it: "31 MB", "1.5 GB".
fn size(bytes: u64) -> String {
    let mb = bytes.div_ceil(MB);
    if mb < 1024 { format!("{mb} MB") } else { format!("{} GB", (mb as f64 / 102.4).round() / 10.0) }
}

fn group(app: &AppSettings, pictures: &Pictures, texts: &Texts) -> Group {
    let name = |mb: u64| if mb == 0 { texts.tr("PictureStoreNone") } else { size(mb * MB) };
    let limits = PICTURE_STORES.iter().map(|mb| (mb.to_string(), name(*mb))).collect();
    let (kept, store) = (app.clone(), pictures.clone());
    let limit = pick(LIMIT, texts.tr("LabelPictureStore"), limits, &app.picture_store_mb().to_string(), move |v| {
        if let Ok(mb) = v.parse() {
            kept.set_picture_store_mb(mb);
            store.set_limit(mb);
        }
    })
    .help(texts.tr("LabelPictureStoreHelp"));

    let now = match *pictures.stored().borrow() {
        Stored { freed: Some(freed), .. } => texts.tr_args("PicturesFreed", &[&size(freed)]),
        Stored { used: Some(used), .. } => texts.tr_args("PicturesUsed", &[&size(used)]),
        // (It is still counted.)
        Stored { .. } => String::new(),
    };
    let button = Choice { value: CLEAR.into(), label: texts.tr("PicturesClear") };
    let me = pictures.clone();
    let clear = written(KEPT, texts.tr("PicturesKept"), Kind::Actions { now, buttons: vec![button] }, move |_| me.clear()).help(texts.tr("PicturesKeptHelp"));
    Group { tab: Tab::Appearance, title: texts.tr("Pictures"), note: String::new(), items: vec![limit, clear] }
}
