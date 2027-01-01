//! "Search settings": the rows themselves, wherever they stand.

use media_rules::find::{self, Entry};

use super::{Kind, Page, Row, Tab};

/// Words people use for a setting that are not in its texts.
const WORDS: &[(&str, &str)] = &[
    ("dictionary:ipadic", "japanese kanji furigana words"),
    ("dictionary:sudachidict", "japanese kanji furigana words"),
    ("main.fullscreen", "fullscreen whole screen window start"),
    ("theme", "dark light colour color appearance"),
    ("colorStyle", "colour color palette"),
    ("palette", "colours palette accent theme"),
    ("pictureColours", "colours artwork poster background accent dynamic"),
    ("pictureSize", "posters covers cards bigger larger smaller zoom grid columns"),
    ("homeBanner", "spotlight large big picture top hero"),
    ("wideHome", "margins whole full screen stretch broad"),
    ("datetimelocale", "language locale region clock calendar format 12 24 hours"),
    ("viewOrder", "arrange sort libraries move"),
    ("hidePlayedInLatest", "watched recently added"),
    ("libraryPageSize", "pagination pages endless scroll"),
    ("enableBackdrops", "background pictures wallpaper"),
    ("hideSpoilers", "titles unwatched"),
    ("detailsBanner", "header picture"),
    ("playerControls", "minimal material buttons theme look"),
    ("playerControlsStay", "overlay disappear fade seconds idle"),
    ("playerControlsSize", "bigger buttons tv television touch scale"),
    ("playerLeaving", "close back escape mini picture in picture"),
    ("playerRightClick", "mouse button context pause"),
    ("playerWheel", "scroll volume seek"),
    ("skipBackLength", "rewind seek seconds arrow keys"),
    ("skipForwardLength", "seek seconds arrow keys"),
    ("resumeBack", "rewind continue seconds"),
    ("enableNextEpisodeAutoPlay", "next episode binge"),
    ("enableNextVideoInfoOverlay", "next episode up next"),
    ("upNextLead", "credits countdown seconds earlier later"),
    ("skipShown", "intro outro seconds overlay"),
    ("pictureStore", "cache disk storage space megabytes artwork posters"),
    ("clearPictures", "delete empty cache disk storage free space"),
    ("groupRejoins", "syncplay group"),
    ("groupSigns", "syncplay group"),
    ("textSize", "font size bigger smaller"),
    ("font", "typeface"),
    ("textColor", "colour color"),
    ("verticalPosition", "height higher lower"),
    ("subtitles.background_color", "box behind colour"),
    ("subtitles.background_transparency", "box behind opacity"),
    ("subtitles.player_scale", "font bigger smaller zoom"),
    ("subtitles.player_height", "position higher lower up bottom"),
    ("audio.device", "speakers headphones output"),
    ("audio.device_delay", "lip sync late bluetooth tv"),
    ("video.audio_delay.normal", "lip sync late"),
    ("video.audio_delay.24hz", "lip sync late"),
    ("video.audio_delay.25hz", "lip sync late"),
    ("video.audio_delay.50hz", "lip sync late"),
    ("audio.volume_max", "louder boost amplify"),
    ("audio.normalize", "normalize downmix distortion"),
    ("audio.night", "quiet loud compressor dynamic range drc"),
    ("audio.voices", "dialogue dialog speech centre center channel"),
    ("audio.mono", "one ear hearing channels both sides"),
    ("audio.balance", "left right side hearing ear"),
    ("audio.keep_pitch", "speed faster chipmunk voice"),
    ("audio.exclusive", "alone only program hog bit perfect wasapi pipewire"),
    ("audio.pause_when_gone", "headphones unplug disconnect bluetooth speakers device"),
    ("video.cache", "buffer memory ram megabytes"),
    ("video.cache_back", "buffer memory ram seek skip"),
    ("audio.eq_on", "equaliser eq bass treble bands tone"),
    ("audio.eq_curve", "equaliser eq preset bass treble flat"),
    ("main.enableInputRepeat", "keyboard hold"),
    ("video.refreshrate.auto_switch", "hz judder stutter frame rate"),
    ("video.hardwareDecoding", "gpu graphics card"),
];
/// More choices than this are languages, whose names say nothing about the setting.
const MOST: usize = 20;

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub tab: Tab,
    /// "Playback > Next episode".
    pub place: String,
    pub row: Row,
}

/// The rows that match every word, the best first (as [`find::find`]).
pub fn find(pages: &[Page], text: &str) -> Vec<Found> {
    let mut all = Vec::new();
    for page in pages {
        for card in &page.cards {
            // A card with the name of its page says nothing new.
            let place = if card.title == page.title { page.title.clone() } else { format!("{} > {}", page.title, card.title) };
            let rows = card.rows.iter().filter(|r| !matches!(r.kind, Kind::Look(_)));
            all.extend(rows.map(|row| Found { tab: page.tab, place: place.clone(), row: row.clone() }));
        }
    }
    let index: Vec<Entry> = all.iter().enumerate().map(|(n, found)| entry(n, found)).collect();
    let hits: Vec<usize> = find::find(&index, text).iter().filter_map(|e| e.key.parse().ok()).collect();
    hits.into_iter().map(|n| all[n].clone()).collect()
}

fn entry(n: usize, found: &Found) -> Entry {
    let row = &found.row;
    let mut words: Vec<&str> = WORDS.iter().filter(|(id, _)| *id == row.id).map(|(_, words)| *words).collect();
    match &row.kind {
        Kind::Choice { options, .. } if options.len() <= MOST => words.extend(options.iter().map(|o| o.label.as_str())),
        Kind::Order(all) => words.extend(all.iter().map(|o| o.label.as_str())),
        Kind::Button(ask) => words.push(&ask.title),
        _ => {}
    }
    Entry { page: String::new(), key: n.to_string(), label: row.label.clone(), place: found.place.clone(), help: row.help.clone(), words: words.join(" ") }
}
