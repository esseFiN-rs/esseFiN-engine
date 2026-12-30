//! Who and what a stored value belongs to.

use jellyfin_api::models::{BaseItemDto, BaseItemKind};
use serde::{Deserialize, Serialize};

/// A user of a server.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Who {
    pub server: String,
    pub user: String,
}

/// "<server>/<user>/<id>", lower case, ids without dashes. Written to disk as this text.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Key(String);

impl Key {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// An id as it stands in a key. None for a missing one, and for the empty GUID that .NET writes
/// in its place.
fn plain(id: &str) -> Option<String> {
    let id = id.trim().replace('-', "").to_lowercase();
    (!id.is_empty() && id.bytes().any(|b| b != b'0')).then_some(id)
}

fn key(who: &Who, id: &str) -> Option<Key> {
    Some(Key(format!("{}/{}/{}", plain(&who.server)?, plain(&who.user)?, plain(id)?)))
}

pub fn item_key(who: &Who, item: &BaseItemDto) -> Option<Key> {
    key(who, item.id.as_deref()?)
}

/// The season of an episode, or the season itself; without a season id "<series>:s<number>".
pub fn season_key(who: &Who, item: &BaseItemDto) -> Option<Key> {
    let season = item.r#type == Some(BaseItemKind::Season);
    let (id, number) = if season { (&item.id, item.index_number) } else { (&item.season_id, item.parent_index_number) };
    if let Some(k) = id.as_deref().and_then(|id| key(who, id)) {
        return Some(k);
    }
    let series = key(who, item.series_id.as_deref()?)?;
    Some(Key(format!("{series}:s{}", number?)))
}

/// The series of an episode or season, or the series itself. None for films.
pub fn show_key(who: &Who, item: &BaseItemDto) -> Option<Key> {
    let id = if item.r#type == Some(BaseItemKind::Series) { &item.id } else { &item.series_id };
    key(who, id.as_deref()?)
}

/// A subtitle track of an item: a file added in Kurara, or one of the server's. The server's
/// indexes move when a file is added next to the video, so theirs carry the language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamKey {
    Own(u32),
    Server { index: i32, lang: String },
}

/// "<item key>|<source>|own:17" or "<item key>|<source>|3:jpn"; "und" for an unknown language.
pub fn offset_key(item: &Key, source: &str, stream: &StreamKey) -> String {
    let source = source.trim().replace('-', "").to_lowercase();
    match stream {
        StreamKey::Own(n) => format!("{item}|{source}|own:{n}"),
        StreamKey::Server { index, lang } => {
            let lang = crate::ids::lang(lang);
            format!("{item}|{source}|{index}:{}", if lang.is_empty() { "und" } else { &lang })
        }
    }
}

/// The ways to write a language; the first of each group is the one that is kept (ISO 639-2/B, as
/// Jellyfin and Matroska write it). Stored keys hold it, so an entry must not change any more.
const LANGUAGES: &str = "jpn ja jp; eng en; spa es; fre fr fra; ger de deu; chi zh zho; kor ko; ita it; por pt; rus ru; \
    ara ar; heb he iw; tha th; vie vi; ind id; hin hi; tur tr; pol pl; ukr uk; hun hu; swe sv; dan da; fin fi; \
    nor no nb nob; nno nn; dut nl nld; cze cs ces; slo sk slk; slv sl; gre el ell; rum ro ron; bul bg; hrv hr; srp sr; \
    bos bs; mac mk mkd; alb sq sqi; est et; lav lv; lit lt; ice is isl; gle ga; wel cy cym; baq eu eus; cat ca; glg gl; \
    bel be; geo ka kat; arm hy hye; aze az; kaz kk; uzb uz; mon mn; per fa fas; urd ur; ben bn; pan pa; guj gu; mar mr; \
    tam ta; tel te; kan kn; mal ml; sin si; nep ne; bur my mya; khm km; lao lo; tib bo bod; may ms msa; tgl tl; jav jv; \
    mao mi mri; afr af; swa sw; amh am; epo eo; lat la";

/// A language tag as it is stored and compared: lower case, and one spelling for the languages
/// that servers and files write in several ways (de, deu, ger). A region stays. Empty: unknown.
pub fn lang(tag: &str) -> String {
    let tag = tag.trim().to_lowercase().replace('_', "-");
    let (base, region) = tag.split_once('-').unwrap_or((&tag, ""));
    if matches!(base, "" | "und" | "unk" | "undetermined") {
        return String::new();
    }
    let group = LANGUAGES.split(';').find(|g| g.split_whitespace().any(|t| t == base));
    let base = group.and_then(|g| g.split_whitespace().next()).unwrap_or(base);
    if region.is_empty() { base.to_owned() } else { format!("{base}-{region}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn who() -> Who {
        Who { server: "F00DFEED-F00D-FEED-F00D-FEEDF00DFEED".into(), user: "0A".into() }
    }

    fn item(kind: BaseItemKind, id: &str) -> BaseItemDto {
        BaseItemDto { id: Some(id.into()), r#type: Some(kind), ..Default::default() }
    }

    #[test]
    fn dashes_and_capitals_make_no_difference() {
        let a = item_key(&who(), &item(BaseItemKind::Movie, "AB-12")).unwrap();
        let plain = Who { server: "f00dfeedf00dfeedf00dfeedf00dfeed".into(), user: "0a".into() };
        assert_eq!(a.as_str(), "f00dfeedf00dfeedf00dfeedf00dfeed/0a/ab12");
        assert_eq!(Some(a), item_key(&plain, &item(BaseItemKind::Movie, "ab12")));
    }

    #[test]
    fn a_part_that_is_missing_gives_no_key() {
        assert_eq!(item_key(&who(), &BaseItemDto::default()), None);
        assert_eq!(item_key(&who(), &item(BaseItemKind::Movie, "00000000-0000-0000-0000-000000000000")), None);
        assert_eq!(item_key(&Who { user: String::new(), ..who() }, &item(BaseItemKind::Movie, "ab")), None);
    }

    #[test]
    fn a_show_is_found_from_the_episode_the_season_and_itself() {
        let of = |i: &BaseItemDto| show_key(&who(), i).map(|k| k.to_string());
        let want = Some("f00dfeedf00dfeedf00dfeedf00dfeed/0a/c1".to_owned());
        assert_eq!(of(&item(BaseItemKind::Series, "C1")), want);
        assert_eq!(of(&BaseItemDto { series_id: Some("C1".into()), ..item(BaseItemKind::Season, "D1") }), want);
        assert_eq!(of(&BaseItemDto { series_id: Some("c1".into()), ..item(BaseItemKind::Episode, "E1") }), want);
        assert_eq!(of(&item(BaseItemKind::Movie, "E1")), None);
    }

    #[test]
    fn a_season_without_an_id_goes_by_series_and_number() {
        let of = |i: &BaseItemDto| season_key(&who(), i).map(|k| k.as_str().rsplit('/').next().unwrap().to_owned());
        let e = BaseItemDto { series_id: Some("C1".into()), parent_index_number: Some(2), ..item(BaseItemKind::Episode, "E1") };
        assert_eq!(of(&BaseItemDto { season_id: Some("D-1".into()), ..e.clone() }).as_deref(), Some("d1"));
        assert_eq!(of(&e).as_deref(), Some("c1:s2"));
        assert_eq!(of(&item(BaseItemKind::Season, "D1")).as_deref(), Some("d1"));
        assert_eq!(of(&BaseItemDto { parent_index_number: None, ..e }), None);
        assert_eq!(of(&item(BaseItemKind::Movie, "E1")), None);
    }

    #[test]
    fn offsets_name_the_source_and_the_track() {
        let k = item_key(&who(), &item(BaseItemKind::Episode, "E1")).unwrap();
        let server = |lang: &str| offset_key(&k, "S-1", &StreamKey::Server { index: 3, lang: lang.into() });
        assert_eq!(offset_key(&k, "S-1", &StreamKey::Own(17)), format!("{k}|s1|own:17"));
        assert_eq!(server("jpn"), format!("{k}|s1|3:jpn"));
        assert_eq!(server("JA"), server("jpn"));
        assert_eq!(server(""), format!("{k}|s1|3:und"));
    }

    #[test]
    fn a_key_is_plain_text_on_disk_and_as_a_map_key() {
        let k = item_key(&who(), &item(BaseItemKind::Movie, "ab")).unwrap();
        let map = std::collections::BTreeMap::from([(k.clone(), 1)]);
        let text = serde_json::to_string(&map).unwrap();
        assert_eq!(text, format!("{{\"{k}\":1}}"));
        assert_eq!(serde_json::from_str::<std::collections::BTreeMap<Key, i32>>(&text).unwrap(), map);
    }

    #[test]
    fn languages_have_one_spelling() {
        assert_eq!(lang("DEU"), lang("de"));
        assert_eq!(lang("pt_BR"), "por-br");
        assert_ne!(lang("zh-Hans"), lang("zh-Hant"));
        assert_eq!(lang(" und "), "");
        assert_eq!(lang("tlh"), "tlh");
        assert_eq!(lang("en-"), "eng");
        let all: Vec<_> = LANGUAGES.split([';', ' ']).filter(|t| !t.is_empty()).collect();
        assert_eq!(all.len(), all.iter().collect::<std::collections::BTreeSet<_>>().len(), "a spelling stands once");
        // The three-letter code that has no second form, too: files write either.
        for (short, long) in [("bg", "bul"), ("hr", "hrv"), ("ca", "cat"), ("ta", "tam"), ("et", "est")] {
            assert_eq!(lang(short), long);
        }
    }
}
