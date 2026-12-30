//! Localisation with the jellyfin-web string tables (parity X section 3) and the locale-aware
//! date, time, duration and number helpers of X section 2 (see [`format`]).
//!
//! The tables are in `strings/*.json` (from jellyfin-web `src/strings`, GPL-2.0-or-later) and are
//! embedded into the binary. Dictionaries are parsed on first use and kept.
//!
//! Resolution rules:
//! - Display language: user setting `language` → OS locale → `en-us` (X-046).
//! - Culture names are normalised like jellyfin-web (`_` → `-`, lower-case) (X-045).
//! - Per key: exact culture table → base language table → `en-us` (X-045, plan Task 3); if every
//!   table misses, the key itself is returned and the miss is logged once (X-043).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use include_dir::{Dir, include_dir};

use crate::settings::Shared;

/// Every jellyfin-web string table, embedded at compile time (X-051).
static TABLES: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/strings");

/// Culture used when nothing else resolves, and the last link of every fallback chain.
pub const FALLBACK_CULTURE: &str = "en-us";

/// Substrings that mark a culture as right-to-left (X-048, `RTL_LANGS` in jellyfin-web).
const RTL_LANGS: [&str; 4] = ["ar", "fa", "ur", "he"];

/// One parsed string table (`Key` → text).
type Dict = HashMap<String, String>;

/// Display-language choices exactly as jellyfin-web's Display settings shows them
/// (`components/displaySettings/displaySettings.template.html`, `#selectLanguage`), minus the
/// leading "Auto" option (value `""`, label `Tr.t("Auto")`), which callers add themselves.
const LANGUAGE_OPTIONS: &[(&str, &str)] = &[
    ("af", "Afrikaans"),
    ("ar", "العربية"),
    ("be-BY", "Беларуская"),
    ("bg-BG", "Български"),
    ("bn_BD", "বাংলা (বাংলাদেশ)"),
    ("ca", "Català"),
    ("cs", "Čeština"),
    ("cy", "Cymraeg"),
    ("da", "Dansk"),
    ("de", "Deutsch"),
    ("el", "Ελληνικά"),
    ("en-GB", "English (United Kingdom)"),
    ("en-US", "English"),
    ("eo", "Esperanto"),
    ("es", "Español"),
    ("es_419", "Español americano"),
    ("es-AR", "Español (Argentina)"),
    ("es_DO", "Español (Dominicana)"),
    ("es-MX", "Español (México)"),
    ("et", "Eesti"),
    ("eu", "Euskara"),
    ("fa", "فارسی"),
    ("fi", "Suomi"),
    ("fil", "Filipino"),
    ("fr", "Français"),
    ("fr-CA", "Français (Canada)"),
    ("gl", "Galego"),
    ("gsw", "Schwiizerdütsch"),
    ("he", "עִבְרִית"),
    ("hi-IN", "हिन्दी"),
    ("hr", "Hrvatski"),
    ("hu", "Magyar"),
    ("id", "Bahasa Indonesia"),
    ("is-IS", "Íslenska"),
    ("it", "Italiano"),
    ("ja", "日本語"),
    ("kk", "Qazaqşa"),
    ("ko", "한국어"),
    ("lt-LT", "Lietuvių"),
    ("lv", "Latviešu"),
    ("mk", "Македонски"),
    ("ml", "മലയാളം"),
    ("mr", "मराठी"),
    ("ms", "Bahasa Melayu"),
    ("nb", "Norsk bokmål"),
    ("ne", "नेपाली"),
    ("nl", "Nederlands"),
    ("nn", "Norsk nynorsk"),
    ("pa", "ਪੰਜਾਬੀ"),
    ("pl", "Polski"),
    ("pr", "Pirate"),
    ("pt", "Português"),
    ("pt-BR", "Português (Brasil)"),
    ("pt-PT", "Português (Portugal)"),
    ("ro", "Românește"),
    ("ru", "Русский"),
    ("sk", "Slovenčina"),
    ("sl-SI", "Slovenščina"),
    ("sq", "Shqip"),
    ("sr", "Српски"),
    ("sv", "Svenska"),
    ("ta", "தமிழ்"),
    ("te", "తెలుగు"),
    ("th", "ภาษาไทย"),
    ("tr", "Türkçe"),
    ("uk", "Українська"),
    ("ur_PK", "اُردُو"),
    ("vi", "Tiếng Việt"),
    ("zh-CN", "汉语 (简化字)"),
    ("zh-TW", "漢語 (繁体字)"),
    ("zh-HK", "廣東話 (香港)"),
];

/// Normalises a culture name like jellyfin-web `normalizeLocaleName`: the first `_` becomes `-`
/// and the result is lower-cased (`pt_BR` → `pt-br`).
pub fn normalize_locale(culture: &str) -> String {
    culture.trim().replacen('_', "-", 1).to_lowercase()
}

/// Base language of a normalised culture (`pt-br` → `pt`).
pub fn base_language(culture: &str) -> &str {
    culture.split('-').next().unwrap_or(culture)
}

/// Table key for a file stem: every `_` becomes `-`, lower-cased. File names are matched
/// case-insensitively (X-050: the registry says `bn_bd`, the file is `bn_BD.json`).
fn table_key(stem: &str) -> String {
    stem.replace('_', "-").to_lowercase()
}

/// Embedded tables by normalised key. When two files normalise to the same key (`en-us.json`
/// and `en_US.json`), the file whose stem already is the key wins.
fn table_index() -> &'static HashMap<String, (&'static str, &'static str)> {
    static INDEX: OnceLock<HashMap<String, (&'static str, &'static str)>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut index: HashMap<String, (&'static str, &'static str)> = HashMap::new();
        for file in TABLES.files() {
            let path = file.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            if stem == "index" {
                continue;
            }
            let Some(text) = file.contents_utf8() else {
                log::error!("i18n: table {stem} is not valid UTF-8");
                continue;
            };
            let key = table_key(stem);
            let exact = stem == key;
            match index.get(&key) {
                Some((existing, _)) if *existing == key && !exact => {}
                _ => {
                    index.insert(key, (stem, text));
                }
            }
        }
        index
    })
}

/// Whether an embedded table exists for the (normalised) culture.
pub fn has_table(culture: &str) -> bool {
    table_index().contains_key(&table_key(culture))
}

/// Codes of every embedded table (normalised, sorted).
pub fn available_tables() -> Vec<String> {
    let mut codes: Vec<String> = table_index().keys().cloned().collect();
    codes.sort();
    codes
}

/// Parses (once) and returns the table for `culture`. A missing or malformed table yields an
/// empty dictionary, which falls back to `en-us` per key (X-045).
fn load_dict(culture: &str) -> Arc<Dict> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Dict>>>> = OnceLock::new();
    let key = table_key(culture);
    let cache = CACHE.get_or_init(Default::default);
    let mut cache = match cache.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Some(dict) = cache.get(&key) {
        return dict.clone();
    }
    let dict = match table_index().get(&key) {
        Some((stem, text)) => match serde_json::from_str::<Dict>(text) {
            Ok(dict) => dict,
            Err(e) => {
                log::error!("i18n: failed to parse table {stem}.json: {e}");
                Dict::new()
            }
        },
        None => Dict::new(),
    };
    let dict = Arc::new(dict);
    cache.insert(key, dict.clone());
    dict
}

/// Resolves the display culture (X-046): the user's `language` setting if non-empty, else the OS
/// locale, else `en-us`. The result is normalised.
pub fn resolve_culture(user_setting: Option<&str>, os_locale: Option<&str>) -> String {
    user_setting
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| os_locale.map(clean_os_locale).filter(|s| !s.is_empty()))
        .map(normalize_locale)
        .unwrap_or_else(|| FALLBACK_CULTURE.to_string())
}

/// Strips POSIX encoding/modifier suffixes (`en_US.UTF-8@euro` → `en_US`); `C`/`POSIX` mean none.
fn clean_os_locale(locale: &str) -> &str {
    let locale = locale.trim();
    let locale = locale.split(['.', '@']).next().unwrap_or(locale);
    if locale.eq_ignore_ascii_case("c") || locale.eq_ignore_ascii_case("posix") { "" } else { locale }
}

/// The OS UI locale (stands in for `navigator.language`).
pub fn os_locale() -> Option<String> {
    sys_locale::get_locale()
}

/// Table codes consulted, in order, for `culture`: exact table (if embedded), base-language table
/// (if embedded and different), then `en-us`. `pt-BR` → `["pt-br", "pt", "en-us"]`.
pub fn dictionary_chain(culture: &str) -> Vec<String> {
    let culture = normalize_locale(culture);
    let mut chain: Vec<String> = Vec::with_capacity(3);
    let mut push = |code: String| {
        if has_table(&code) && !chain.contains(&code) {
            chain.push(code);
        }
    };
    push(table_key(&culture));
    push(table_key(base_language(&culture)));
    push(FALLBACK_CULTURE.to_string());
    chain
}

/// The culture whose table is actually displayed: `culture` when a table for it (or its base
/// language) is embedded, else `en-us`. Only English ships (builder decision), so the server is
/// asked for the language the UI really shows.
pub fn effective_culture(culture: &str) -> String {
    let culture = normalize_locale(culture);
    if has_table(&table_key(&culture)) || has_table(&table_key(base_language(&culture))) {
        culture
    } else {
        FALLBACK_CULTURE.to_string()
    }
}

/// Whether the culture is right-to-left, using jellyfin-web's substring test (X-048).
pub fn is_rtl_culture(culture: &str) -> bool {
    let culture = culture.to_lowercase();
    RTL_LANGS.iter().any(|l| culture.contains(l))
}

/// Request languages for the API client (X-049): `[culture, base]`, e.g. `["pt-br", "pt"]`.
pub fn request_languages(culture: &str) -> Vec<String> {
    let culture = normalize_locale(culture);
    let base = base_language(&culture).to_string();
    if !base.is_empty() && base != culture { vec![culture, base] } else { vec![culture] }
}

/// Strips a jellyfin-web module prefix (`core#Key` → `Key`, X-044).
fn strip_module(key: &str) -> &str {
    let mut parts = key.split('#');
    match (parts.next(), parts.next()) {
        (Some(_), Some(k)) => k,
        _ => key,
    }
}

/// First non-empty value for `key` along the chain (jellyfin-web treats `""` as missing).
fn lookup_chain<'a>(chain: &'a [Arc<Dict>], key: &str) -> Option<&'a str> {
    chain
        .iter()
        .find_map(|dict| dict.get(key).map(String::as_str).filter(|v| !v.is_empty()))
}

/// Replaces `{0}`, `{1}`, … with `args` in order, every occurrence, exactly like jellyfin-web
/// `globalize.translate` (sequential `replaceAll`, no plural rules — X-043, X-052).
pub fn format_positional<S: AsRef<str>>(template: &str, args: &[S]) -> String {
    let mut out = template.to_string();
    for (i, arg) in args.iter().enumerate() {
        out = out.replace(&format!("{{{i}}}"), arg.as_ref());
    }
    out
}

struct State {
    user_language: Option<String>,
    user_datetime_locale: Option<String>,
    os_locale: Option<String>,
    culture: String,
    datetime_culture: String,
    chain: Vec<Arc<Dict>>,
}

impl State {
    fn recompute(&mut self) {
        self.culture = resolve_culture(self.user_language.as_deref(), self.os_locale.as_deref());
        // X-035: an empty `datetimelocale` means "same as display language".
        self.datetime_culture = self
            .user_datetime_locale
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(normalize_locale)
            .unwrap_or_else(|| self.culture.clone());
        self.chain = dictionary_chain(&self.culture).iter().map(|c| load_dict(c)).collect();
        // X-047/X-049: the API client asks the server for strings in the language shown.
        jellyfin_api::set_accept_language(&request_languages(&effective_culture(&self.culture)).join(", "));
    }
}

/// The `en-us` string of `key` whatever the display language (copy-to-clipboard reports are
/// always English). Returns the key itself when it is missing.
pub fn english(key: &str) -> String {
    let key = strip_module(key);
    lookup_chain(&[load_dict(FALLBACK_CULTURE)], key).map(str::to_string).unwrap_or_else(|| key.to_string())
}

/// Whether there is a text for `key`. For a program's tests: a missing one shows as its key.
pub fn is_known(key: &str) -> bool {
    lookup_chain(&[load_dict(FALLBACK_CULTURE)], strip_module(key)).is_some()
}

/// The texts in the language of the user. Whoever changes the language draws again what shows them.
pub struct Texts {
    state: Shared<State>,
    reported_missing: Shared<HashSet<String>>,
}

impl Texts {
    /// Creates the service. `lang` is the user's `language` setting (`None`/empty = automatic,
    /// i.e. the OS locale, then `en-us`).
    pub fn new(lang: Option<&str>) -> Self {
        Self::with_os_locale(lang, os_locale().as_deref())
    }

    /// Like [`Texts::new`] with an explicit OS locale (deterministic; used by tests).
    pub fn with_os_locale(lang: Option<&str>, os_locale: Option<&str>) -> Self {
        let mut state = State {
            user_language: lang.map(str::to_string),
            user_datetime_locale: None,
            os_locale: os_locale.map(str::to_string),
            culture: String::new(),
            datetime_culture: String::new(),
            chain: Vec::new(),
        };
        state.recompute();
        log::info!("i18n: display language {}", state.culture);
        Texts { state: Shared::new(state), reported_missing: Shared::default() }
    }

    /// Changes the user's display-language setting (`""` = automatic).
    pub fn set_language(&self, code: &str) {
        let mut st = self.state.lock();
        let code = code.trim();
        st.user_language = (!code.is_empty()).then(|| code.to_string());
        st.recompute();
        log::info!("i18n: display language {}", st.culture);
    }

    /// Changes the user's `datetimelocale` setting (`""` = same as display language, X-035).
    pub fn set_datetime_locale(&self, code: &str) {
        let mut st = self.state.lock();
        let code = code.trim();
        st.user_datetime_locale = (!code.is_empty()).then(|| code.to_string());
        st.recompute();
    }

    /// Current normalised display culture, e.g. `en-us`, `pt-br`.
    pub fn language(&self) -> String {
        self.state.lock().culture.clone()
    }

    /// Current normalised date/time culture (drives [`format`] helpers, X-035).
    pub fn datetime_locale(&self) -> String {
        self.state.lock().datetime_culture.clone()
    }

    /// Whether the display culture is right-to-left (X-048).
    pub fn is_rtl(&self) -> bool {
        is_rtl_culture(&self.state.lock().culture)
    }

    /// Request languages for the API client (X-049), e.g. `["pt-br", "pt"]`.
    pub fn request_languages(&self) -> Vec<String> {
        request_languages(&self.state.lock().culture)
    }

    /// `Accept-Language` header value for the API client (X-047), e.g. `pt-br, pt`.
    pub fn accept_language(&self) -> String {
        self.request_languages().join(", ")
    }

    /// Translates `key` (optionally `module#Key`). Returns the key itself when no table has it.
    pub fn tr(&self, key: &str) -> String {
        let key = strip_module(key);
        if let Some(v) = lookup_chain(&self.state.lock().chain, key) {
            return v.to_string();
        }
        if self.reported_missing.lock().insert(key.to_string()) {
            log::error!("i18n: translation key is missing from dictionary: {key}");
        }
        key.to_string()
    }

    /// Translates `key` and substitutes `{0}`, `{1}`, … with `args` (X-043). Numeric arguments
    /// should be pre-formatted with [`Texts::format_number`].
    pub fn tr_args(&self, key: &str, args: &[&str]) -> String {
        format_positional(&self.tr(key), args)
    }

    /// Formats a number in the display culture (jellyfin-web passes numeric translate arguments
    /// through `toLocaleString(currentCulture)`).
    pub fn format_number(&self, value: f64) -> String {
        format::format_decimal(value, &self.state.lock().culture)
    }

    /// Display-language choices as `(code, native display name)`, in jellyfin-web's order.
    /// The "Auto" choice (code `""`) is not included.
    ///
    /// Only languages with an embedded table are offered; the app ships English only
    /// (user decision), so this is `[("en-us", "English")]` unless more tables are added.
    pub fn languages(&self) -> Vec<(String, String)> {
        LANGUAGE_OPTIONS
            .iter()
            .filter(|(c, _)| table_index().contains_key(&c.to_ascii_lowercase().replace('_', "-")))
            .map(|(c, n)| (c.to_string(), n.to_string()))
            .collect()
    }

    /// Date/time-locale choices (Display settings `selectDateTimeLocale`): the language list
    /// without `eu`, as in jellyfin-web. The "Auto" choice is not included.
    pub fn datetime_locales(&self) -> Vec<(String, String)> {
        LANGUAGE_OPTIONS
            .iter()
            .filter(|(c, _)| *c != "eu")
            .map(|(c, n)| (c.to_string(), n.to_string()))
            .collect()
    }
}

/// Locale-aware formatting helpers (parity X section 2), as pure functions.
///
/// jellyfin-web relies on the browser's `Intl` (ICU/CLDR). These helpers reproduce the CLDR
/// results for the languages jellyfin-web ships, from a compact per-locale table: digits,
/// decimal/grouping separators, percent pattern, 12/24-hour clock and short-date pattern.
/// Locales outside the table use the base language, then `en-US` conventions.
pub mod format {
    use chrono::{DateTime, Datelike, FixedOffset, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Utc};

    /// .NET ticks per second (100 ns units).
    pub const TICKS_PER_SECOND: i64 = 10_000_000;
    /// Ticks per minute.
    pub const TICKS_PER_MINUTE: i64 = 60 * TICKS_PER_SECOND;
    /// Ticks per hour.
    pub const TICKS_PER_HOUR: i64 = 60 * TICKS_PER_MINUTE;

    /// Digit systems used by CLDR default numbering for shipped languages.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Digits {
        Latin,
        Arab,
        ArabExt,
        Beng,
        Deva,
    }

    impl Digits {
        fn zero(self) -> char {
            match self {
                Digits::Latin => '0',
                Digits::Arab => '\u{0660}',
                Digits::ArabExt => '\u{06F0}',
                Digits::Beng => '\u{09E6}',
                Digits::Deva => '\u{0966}',
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum DateOrder {
        Mdy,
        Dmy,
        Ymd,
    }

    #[derive(Clone, Copy, Debug)]
    struct LocaleData {
        digits: Digits,
        decimal: &'static str,
        group: &'static str,
        /// Minimum integer digits before grouping applies (CLDR minimumGroupingDigits + 3).
        min_group_digits: usize,
        /// Indian grouping (12,34,567).
        indian: bool,
        pct_prefix: &'static str,
        pct_suffix: &'static str,
        h12: bool,
        pad_hour: bool,
        time_sep: &'static str,
        am: &'static str,
        pm: &'static str,
        /// AM/PM marker before the time (ko, zh-TW, ta).
        marker_before: bool,
        /// Separator between time and marker ("" for zh).
        marker_space: &'static str,
        date_order: DateOrder,
        date_sep: &'static str,
        pad_date: bool,
        date_suffix: &'static str,
        /// Between date and time in `toLocaleString()`.
        datetime_sep: &'static str,
    }

    const EN: LocaleData = LocaleData {
        digits: Digits::Latin,
        decimal: ".",
        group: ",",
        min_group_digits: 4,
        indian: false,
        pct_prefix: "",
        pct_suffix: "%",
        h12: true,
        pad_hour: false,
        time_sep: ":",
        am: "AM",
        pm: "PM",
        marker_before: false,
        marker_space: " ",
        date_order: DateOrder::Mdy,
        date_sep: "/",
        pad_date: false,
        date_suffix: "",
        datetime_sep: ", ",
    };

    /// Common European 24-hour base: `1.234,5`, `14:05`, `5.12.2026`.
    const EU: LocaleData = LocaleData {
        decimal: ",",
        group: ".",
        h12: false,
        pad_hour: true,
        date_order: DateOrder::Dmy,
        date_sep: ".",
        pct_suffix: "\u{a0}%",
        ..EN
    };

    /// Like [`EU`] with a no-break-space group separator (`1 234,5`).
    const EU_SPACE: LocaleData = LocaleData { group: "\u{a0}", ..EU };

    const INDIC: LocaleData = LocaleData { indian: true, date_order: DateOrder::Dmy, ..EN };

    fn exact(code: &str) -> Option<LocaleData> {
        Some(match code {
            "en-gb" => LocaleData { h12: false, pad_hour: true, date_order: DateOrder::Dmy, pad_date: true, ..EN },
            "en-us" | "en" => EN,
            "es-mx" | "es-419" | "es-do" | "es-us" => LocaleData {
                pct_suffix: "\u{a0}%",
                am: "a.m.",
                pm: "p.m.",
                date_order: DateOrder::Dmy,
                ..EN
            },
            "es-ar" => LocaleData { date_sep: "/", ..EU },
            "fr-ca" => LocaleData {
                group: "\u{a0}",
                time_sep: "\u{a0}h\u{a0}",
                date_order: DateOrder::Ymd,
                date_sep: "-",
                pad_date: true,
                ..EU
            },
            "pt-br" => LocaleData { pct_suffix: "%", date_sep: "/", pad_date: true, ..EU },
            "zh-tw" => LocaleData {
                am: "上午",
                pm: "下午",
                marker_before: true,
                marker_space: "",
                date_order: DateOrder::Ymd,
                datetime_sep: " ",
                ..EN
            },
            "zh-hk" => LocaleData {
                am: "上午",
                pm: "下午",
                marker_before: true,
                marker_space: "",
                date_order: DateOrder::Dmy,
                datetime_sep: " ",
                ..EN
            },
            "de-ch" | "gsw" => LocaleData { decimal: ".", group: "\u{2019}", pct_suffix: "%", pad_date: true, ..EU },
            _ => return None,
        })
    }

    fn base(lang: &str) -> Option<LocaleData> {
        Some(match lang {
            "en" | "fil" | "pr" => EN,
            "cy" => LocaleData { h12: false, pad_hour: true, date_order: DateOrder::Dmy, pad_date: true, ..EN },
            "de" | "ro" => LocaleData { pad_date: lang == "ro", ..EU },
            "es" | "gl" => LocaleData { min_group_digits: 5, date_sep: "/", ..EU },
            "it" => LocaleData { pct_suffix: "%", date_sep: "/", ..EU },
            "ca" => LocaleData { date_sep: "/", ..EU },
            "pt" => LocaleData { group: "\u{a0}", min_group_digits: 5, pct_suffix: "%", date_sep: "/", pad_date: true, ..EU },
            "fr" => LocaleData { group: "\u{202f}", pct_suffix: "\u{202f}%", date_sep: "/", pad_date: true, ..EU },
            "nl" => LocaleData { pct_suffix: "%", date_sep: "-", ..EU },
            "da" => LocaleData { time_sep: ".", ..EU },
            "id" => LocaleData { pct_suffix: "%", time_sep: ".", date_sep: "/", ..EU },
            "sv" => LocaleData { date_order: DateOrder::Ymd, date_sep: "-", pad_date: true, ..EU_SPACE },
            "lt" => LocaleData { date_order: DateOrder::Ymd, date_sep: "-", pad_date: true, ..EU_SPACE },
            "af" | "eo" => LocaleData { date_order: DateOrder::Ymd, date_sep: "-", pad_date: true, pct_suffix: "%", ..EU_SPACE },
            "nb" | "nn" | "no" => EU_SPACE,
            "fi" => LocaleData { time_sep: ".", pad_hour: false, ..EU_SPACE },
            "et" => LocaleData { pct_suffix: "%", ..EU_SPACE },
            "pl" => LocaleData { min_group_digits: 5, pct_suffix: "%", pad_date: true, ..EU_SPACE },
            "cs" | "sk" => LocaleData { date_sep: ". ", ..EU_SPACE },
            "ru" | "uk" | "be" | "kk" => LocaleData { pad_date: true, ..EU_SPACE },
            "bg" => LocaleData { date_suffix: "\u{a0}г.", ..EU_SPACE },
            "lv" => LocaleData { pct_suffix: "%", pad_date: true, date_suffix: ".", ..EU_SPACE },
            "hu" => LocaleData {
                pct_suffix: "%",
                date_order: DateOrder::Ymd,
                date_sep: ". ",
                pad_date: true,
                date_suffix: ".",
                ..EU_SPACE
            },
            "hr" => LocaleData { date_sep: ". ", pad_date: true, date_suffix: ".", ..EU },
            "sl" => LocaleData { date_sep: ". ", ..EU },
            "sr" | "mk" => LocaleData { pct_suffix: "%", date_suffix: ".", ..EU },
            "is" => LocaleData { pct_suffix: "%", ..EU },
            "tr" => LocaleData { pct_prefix: "%", pct_suffix: "", pad_date: true, ..EU },
            "el" => LocaleData { pct_suffix: "%", h12: true, pad_hour: false, am: "π.μ.", pm: "μ.μ.", date_sep: "/", ..EU },
            "eu" => LocaleData { pct_prefix: "%\u{a0}", pct_suffix: "", date_order: DateOrder::Ymd, date_sep: "/", ..EU },
            "sq" => LocaleData {
                pct_suffix: "%",
                h12: true,
                pad_hour: false,
                am: "e paradites",
                pm: "e pasdites",
                ..EU_SPACE
            },
            "vi" => LocaleData { pct_suffix: "%", date_sep: "/", pad_date: true, ..EU },
            "he" => LocaleData { h12: false, pad_hour: true, date_order: DateOrder::Dmy, date_sep: ".", ..EN },
            "ja" => LocaleData { h12: false, date_order: DateOrder::Ymd, datetime_sep: " ", ..EN },
            "zh" => LocaleData { h12: false, pad_hour: true, date_order: DateOrder::Ymd, datetime_sep: " ", ..EN },
            "ko" => LocaleData {
                am: "오전",
                pm: "오후",
                marker_before: true,
                date_order: DateOrder::Ymd,
                date_sep: ". ",
                date_suffix: ".",
                datetime_sep: " ",
                ..EN
            },
            "th" => LocaleData { h12: false, pad_hour: true, date_order: DateOrder::Dmy, ..EN },
            "ms" => LocaleData { am: "PG", pm: "PTG", date_order: DateOrder::Dmy, ..EN },
            "ar" => LocaleData {
                digits: Digits::Arab,
                decimal: "\u{066B}",
                group: "\u{066C}",
                pct_suffix: "\u{066A}\u{061C}",
                am: "ص",
                pm: "م",
                date_order: DateOrder::Dmy,
                date_sep: "\u{200F}/",
                datetime_sep: "\u{060C} ",
                ..EN
            },
            "fa" => LocaleData {
                digits: Digits::ArabExt,
                decimal: "\u{066B}",
                group: "\u{066C}",
                pct_suffix: "\u{066A}",
                h12: false,
                pad_hour: false,
                date_order: DateOrder::Ymd,
                datetime_sep: "\u{060C} ",
                ..EN
            },
            "ur" => LocaleData { date_order: DateOrder::Dmy, ..EN },
            "hi" | "te" | "ml" | "pa" | "gu" | "kn" => INDIC,
            "ta" => LocaleData { am: "முற்பகல்", pm: "பிற்பகல்", marker_before: true, ..INDIC },
            "bn" | "as" => LocaleData { digits: Digits::Beng, ..INDIC },
            "mr" => LocaleData { digits: Digits::Deva, am: "म.पू.", pm: "म.उ.", ..INDIC },
            "ne" => LocaleData { digits: Digits::Deva, h12: false, pad_hour: true, ..INDIC },
            _ => return None,
        })
    }

    fn locale_data(locale: &str) -> LocaleData {
        let code = super::normalize_locale(locale).replace('_', "-");
        let lang = super::base_language(&code);
        let mut data = exact(&code).or_else(|| base(lang)).unwrap_or(EN);
        // CLDR: Maghreb Arabic uses Latin digits.
        if lang == "ar" && matches!(code.as_str(), "ar-dz" | "ar-ma" | "ar-tn" | "ar-ly" | "ar-eh") {
            data.digits = Digits::Latin;
        }
        data
    }

    /// Replaces ASCII digits with the locale's native digits (`toLocaleString` digit shaping).
    pub fn localize_digits(text: &str, locale: &str) -> String {
        shape_digits(text, locale_data(locale).digits)
    }

    fn shape_digits(text: &str, digits: Digits) -> String {
        if digits == Digits::Latin {
            return text.to_string();
        }
        let zero = digits.zero() as u32;
        text.chars()
            .map(|c| match c.to_digit(10) {
                Some(d) if c.is_ascii_digit() => char::from_u32(zero + d).unwrap_or(c),
                _ => c,
            })
            .collect()
    }

    fn group_integer(int: &str, data: &LocaleData) -> String {
        if int.len() < data.min_group_digits {
            return int.to_string();
        }
        let bytes = int.as_bytes();
        let mut groups: Vec<&str> = Vec::new();
        let mut end = bytes.len();
        let mut size = 3;
        while end > size {
            groups.push(&int[end - size..end]);
            end -= size;
            if data.indian {
                size = 2;
            }
        }
        groups.push(&int[..end]);
        groups.reverse();
        groups.join(data.group)
    }

    /// Rounds half away from zero to `digits` decimals and returns the fixed-point string
    /// (JavaScript `toFixed` semantics for the values we format).
    pub fn to_fixed(value: f64, digits: usize) -> String {
        let scale = 10f64.powi(digits as i32);
        let rounded = (value * scale).round() / scale;
        let rounded = if rounded == 0.0 { 0.0 } else { rounded };
        format!("{rounded:.digits$}")
    }

    /// `value.toLocaleString(locale)` for numbers (X-038 `toDecimalString`): at most 3 fraction
    /// digits, locale grouping, decimal separator and digits.
    pub fn format_decimal(value: f64, locale: &str) -> String {
        if !value.is_finite() {
            return if value.is_nan() { "NaN".into() } else if value > 0.0 { "∞".into() } else { "-∞".into() };
        }
        let data = locale_data(locale);
        let fixed = to_fixed(value.abs(), 3);
        let (int, frac) = fixed.split_once('.').unwrap_or((&fixed, ""));
        let frac = frac.trim_end_matches('0');
        let mut out = String::new();
        if value < 0.0 && !fixed.trim_matches(['0', '.']).is_empty() {
            out.push('-');
        }
        out.push_str(&group_integer(int, &data));
        if !frac.is_empty() {
            out.push_str(data.decimal);
            out.push_str(frac);
        }
        shape_digits(&out, data.digits)
    }

    /// Integer formatted for display (`toLocaleString` of an integer).
    pub fn format_integer(value: i64, locale: &str) -> String {
        format_decimal(value as f64, locale)
    }

    /// `toPercentString(value, locale)` (X-038): percent style, no decimals; `None` → `""`.
    pub fn format_percent(value: Option<f64>, locale: &str) -> String {
        let Some(value) = value else { return String::new() };
        let data = locale_data(locale);
        let n = format_decimal((value * 100.0).round(), locale);
        format!("{}{n}{}", data.pct_prefix, data.pct_suffix)
    }

    /// Number of decimals of `value` (X-038 `decimalCount`), from its shortest representation.
    pub fn decimal_count(value: f64) -> usize {
        if value.fract() == 0.0 {
            return 0;
        }
        let s = value.to_string();
        s.split_once('.').map_or(0, |(_, f)| f.len())
    }

    /// Year without grouping (X-037), in locale digits.
    pub fn format_year(year: i32, locale: &str) -> String {
        localize_digits(&year.to_string(), locale)
    }

    /// `getReadableSize(bytes, precision)` (X-039): binary units, e.g. `1.5 GiB`, `512.0 Bytes`.
    pub fn readable_size(bytes: f64, precision: usize) -> String {
        const UNITS: [&str; 8] = ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB", "ZiB", "YiB"];
        let d = if bytes > 0.0 { (bytes.ln() / 1024f64.ln()).trunc() as i64 } else { 0 };
        let d = d.clamp(0, UNITS.len() as i64) as usize;
        let value = to_fixed(bytes / 1024f64.powi(d as i32), precision);
        if d == 0 { format!("{value} Bytes") } else { format!("{value} {}", UNITS[d - 1]) }
    }

    /// `getDisplayDuration(ticks)` (X-031): `"2h 5m"`, `"45m"`; zero minutes shows as `1m`.
    /// Unit letters are fixed English, as in jellyfin-web.
    pub fn display_duration(ticks: i64) -> String {
        let total_minutes = ((ticks as f64 / TICKS_PER_MINUTE as f64) + 0.5).floor() as i64;
        let total_minutes = if total_minutes == 0 { 1 } else { total_minutes };
        let hours = total_minutes.div_euclid(60);
        let minutes = total_minutes.rem_euclid(60);
        if hours > 0 { format!("{hours}h {minutes}m") } else { format!("{minutes}m") }
    }

    /// `getDisplayRunningTime(ticks)` (X-032): `H:MM:SS` or `M:SS`, in locale digits.
    pub fn display_running_time(ticks: i64, locale: &str) -> String {
        let ticks = ticks.max(0);
        let hours = ticks / TICKS_PER_HOUR;
        let minutes = (ticks % TICKS_PER_HOUR) / TICKS_PER_MINUTE;
        let seconds = (ticks % TICKS_PER_MINUTE) / TICKS_PER_SECOND;
        let mut out = String::new();
        if hours > 0 {
            out.push_str(&format_integer(hours, locale));
            out.push(':');
            out.push_str(&format!("{minutes:02}"));
        } else {
            out.push_str(&minutes.to_string());
        }
        out.push_str(&format!(":{seconds:02}"));
        localize_digits(&out, locale)
    }

    fn format_clock(time: NaiveTime, locale: &str, with_seconds: bool) -> String {
        let data = locale_data(locale);
        let minute = time.minute();
        let mut clock = String::new();
        let hour = time.hour();
        let shown_hour = if data.h12 {
            match hour % 12 {
                0 => 12,
                h => h,
            }
        } else {
            hour
        };
        if data.pad_hour && !data.h12 {
            clock.push_str(&format!("{shown_hour:02}"));
        } else {
            clock.push_str(&shown_hour.to_string());
        }
        clock.push_str(data.time_sep);
        clock.push_str(&format!("{minute:02}"));
        if with_seconds {
            clock.push_str(data.time_sep);
            clock.push_str(&format!("{:02}", time.second()));
        }
        let clock = shape_digits(&clock, data.digits);
        if !data.h12 {
            return clock;
        }
        let marker = if hour < 12 { data.am } else { data.pm };
        if data.marker_before {
            format!("{marker}{}{clock}", data.marker_space)
        } else {
            format!("{clock}{}{marker}", data.marker_space)
        }
    }

    /// `toLocaleTimeString(locale, {hour: 'numeric', minute: '2-digit'})` (X-033), e.g.
    /// `3:05 PM` (en-US), `15:05` (de), `오후 3:05` (ko).
    pub fn format_time(time: NaiveTime, locale: &str) -> String {
        format_clock(time, locale, false)
    }

    /// `toLocaleTimeString` with seconds (the Live TV time-of-day seek bubble, PLAY-123).
    pub fn format_time_with_seconds(time: NaiveTime, locale: &str) -> String {
        format_clock(time, locale, true)
    }

    /// Short numeric date as `toLocaleDateString(locale)` with no options (X-034), e.g.
    /// `12/5/2026` (en-US), `05/12/2026` (en-GB), `5.12.2026` (de), `2026/12/5` (ja).
    pub fn format_short_date(date: NaiveDate, locale: &str) -> String {
        let data = locale_data(locale);
        let (d, m, y) = (date.day(), date.month(), date.year());
        let (d, m) = if data.pad_date { (format!("{d:02}"), format!("{m:02}")) } else { (d.to_string(), m.to_string()) };
        let y = y.to_string();
        let parts: [&str; 3] = match data.date_order {
            DateOrder::Mdy => [&m, &d, &y],
            DateOrder::Dmy => [&d, &m, &y],
            DateOrder::Ymd => [&y, &m, &d],
        };
        shape_digits(&format!("{}{}", parts.join(data.date_sep), data.date_suffix), data.digits)
    }

    /// `toLocaleString(locale)` of a date-time (X-034 `getDisplayDateTime`): short date and time
    /// with seconds, e.g. `12/5/2026, 3:05:09 PM`.
    pub fn format_date_time(dt: NaiveDateTime, locale: &str) -> String {
        let data = locale_data(locale);
        format!("{}{}{}", format_short_date(dt.date(), locale), data.datetime_sep, format_clock(dt.time(), locale, true))
    }

    /// `getDisplayTime` (X-033) for an instant, in the local time zone.
    pub fn display_time(at: DateTime<Utc>, locale: &str) -> String {
        format_time(at.with_timezone(&Local).time(), locale)
    }

    /// `getDisplayTime` for an ISO string: parsed with `toLocal = true`; an unparseable string is
    /// returned unchanged.
    pub fn display_time_iso(s: &str, locale: &str) -> String {
        match parse_iso8601(s, true, local_offset_now()) {
            Some(at) => display_time(at, locale),
            None => s.to_string(),
        }
    }

    /// `getDisplayDateTime` for an ISO string (unparseable strings are returned unchanged).
    pub fn display_date_time_iso(s: &str, locale: &str) -> String {
        match parse_iso8601(s, true, local_offset_now()) {
            Some(at) => format_date_time(at.with_timezone(&Local).naive_local(), locale),
            None => s.to_string(),
        }
    }

    /// The local time zone's current UTC offset.
    pub fn local_offset_now() -> FixedOffset {
        *Local::now().offset()
    }

    /// `parseISO8601Date(s, toLocal)` (X-030). Finds `YYYY-MM-DDTHH:MM:SS(.fff)?(Z|±HH:MM)?`
    /// anywhere in `s`. A value with a numeric offset is converted using it. A value with `Z` or
    /// no zone is UTC, except with `to_local == false`, where its wall-clock fields are kept in
    /// the local zone `local` (Episode `PremiereDate`, so the day never shifts). Returns `None`
    /// when nothing parses (the web throws; callers log and skip the field).
    ///
    /// Note: jellyfin-web subtracts a `-hh:mm` offset instead of adding it; the server only sends
    /// `Z`, so this implementation applies offsets correctly instead.
    pub fn parse_iso8601(s: &str, to_local: bool, local: FixedOffset) -> Option<DateTime<Utc>> {
        let b = s.as_bytes();
        let digits = |from: usize, n: usize| -> Option<u32> {
            let part = b.get(from..from + n)?;
            if !part.iter().all(u8::is_ascii_digit) {
                return None;
            }
            std::str::from_utf8(part).ok()?.parse().ok()
        };
        // 0123456789012345678
        // YYYY-MM-DDTHH:MM:SS
        let start = (0..b.len()).find(|&i| {
            b.len() >= i + 19
                && digits(i, 4).is_some()
                && b[i + 4] == b'-'
                && digits(i + 5, 2).is_some()
                && b[i + 7] == b'-'
                && digits(i + 8, 2).is_some()
                && b[i + 10] == b'T'
                && digits(i + 11, 2).is_some()
                && b[i + 13] == b':'
                && digits(i + 14, 2).is_some()
                && b[i + 16] == b':'
                && digits(i + 17, 2).is_some()
        })?;
        let year = digits(start, 4)? as i32;
        let (month, day) = (digits(start + 5, 2)?, digits(start + 8, 2)?);
        let (hour, minute, second) = (digits(start + 11, 2)?, digits(start + 14, 2)?, digits(start + 17, 2)?);
        let mut pos = start + 19;
        let mut millis = 0i64;
        if b.get(pos) == Some(&b'.') && b.get(pos + 1).is_some_and(u8::is_ascii_digit) {
            let frac_start = pos;
            pos += 1;
            while b.get(pos).is_some_and(u8::is_ascii_digit) {
                pos += 1;
            }
            let frac: f64 = s.get(frac_start..pos)?.parse().ok()?;
            millis = (frac * 1000.0).round() as i64;
        }
        // JavaScript Date.UTC rolls over out-of-range fields; we reject them instead.
        let naive = NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(hour, minute, second)?
            + chrono::Duration::milliseconds(millis);
        let offset = match b.get(pos) {
            Some(&sign @ (b'+' | b'-')) => match (digits(pos + 1, 2), b.get(pos + 3), digits(pos + 4, 2)) {
                (Some(h), Some(b':'), Some(m)) => {
                    let secs = (h * 3600 + m * 60) as i32;
                    Some(if sign == b'-' { -secs } else { secs })
                }
                _ => None,
            },
            _ => None,
        };
        match offset {
            Some(secs) => {
                let tz = FixedOffset::east_opt(secs)?;
                Some(tz.from_local_datetime(&naive).single()?.with_timezone(&Utc))
            }
            None if !to_local => Some(local.from_local_datetime(&naive).single()?.with_timezone(&Utc)),
            None => Some(Utc.from_utc_datetime(&naive)),
        }
    }

    /// `toIsoDateOnlyString(date)` (X-040): `YYYY-MM-DD` of the UTC date.
    pub fn iso_date_only(at: DateTime<Utc>) -> String {
        at.format("%Y-%m-%d").to_string()
    }

    /// "Ends at" instant (X-041): `now + (runtime − position) / rate`.
    pub fn ends_at(now: DateTime<Utc>, runtime_ticks: i64, position_ticks: i64, playback_rate: f64) -> DateTime<Utc> {
        let rate = if playback_rate > 0.0 { playback_rate } else { 1.0 };
        let remaining_ms = ((runtime_ticks - position_ticks) as f64 / 10_000.0 / rate).round() as i64;
        now + chrono::Duration::milliseconds(remaining_ms)
    }

    /// date-fns locale code for a culture (X-036): full code, then base language, then `en-US`.
    pub fn date_fns_locale(culture: &str) -> &'static str {
        fn map(code: &str) -> Option<&'static str> {
            Some(match code {
                "af" => "af",
                "ar" => "ar-DZ",
                "be-by" => "be",
                "bg-bg" => "bg",
                "bn" => "bn",
                "ca" => "ca",
                "cs" => "cs",
                "cy" => "cy",
                "da" => "da",
                "de" => "de",
                "el" => "el",
                "en-gb" => "en-GB",
                "en-us" => "en-US",
                "eo" => "eo",
                "es" | "es-ar" | "es-do" | "es-mx" => "es",
                "et" => "et",
                "eu" => "eu",
                "fa" => "fa-IR",
                "fi" => "fi",
                "fr" => "fr",
                "fr-ca" => "fr-CA",
                "gl" => "gl",
                "gsw" => "de",
                "he" => "he",
                "hi-in" => "hi",
                "hr" => "hr",
                "hu" => "hu",
                "id" => "id",
                "is" => "is",
                "it" => "it",
                "ja" => "ja",
                "kk" => "kk",
                "ko" => "ko",
                "lt-lt" => "lt",
                "lv" => "lv",
                "ms" => "ms",
                "nb" => "nb",
                "nl" => "nl",
                "nn" => "nn",
                "pl" => "pl",
                "pt" | "pt-pt" => "pt",
                "pt-br" => "pt-BR",
                "ro" => "ro",
                "ru" => "ru",
                "sk" => "sk",
                "sl-si" => "sl",
                "sv" => "sv",
                "ta" => "ta",
                "th" => "th",
                "tr" => "tr",
                "uk" => "uk",
                "vi" => "vi",
                "zh-cn" => "zh-CN",
                "zh-hk" => "zh-HK",
                "zh-tw" => "zh-TW",
                _ => return None,
            })
        }
        let code = super::normalize_locale(culture).replace('_', "-");
        map(&code).or_else(|| map(super::base_language(&code))).unwrap_or("en-US")
    }

    /// Calendar months between two instants (date-fns `differenceInMonths`, `later >= earlier`).
    fn difference_in_months(later: DateTime<Utc>, earlier: DateTime<Utc>) -> i64 {
        let mut months =
            (later.year() as i64 - earlier.year() as i64) * 12 + later.month() as i64 - earlier.month() as i64;
        let later_rest = (later.day(), later.time());
        let earlier_rest = (earlier.day(), earlier.time());
        if months > 0 && later_rest < earlier_rest {
            months -= 1;
        }
        months
    }

    /// Relative time with suffix, as date-fns `formatDistance(date, base, {addSuffix: true})` in
    /// en-US (X-036): "less than a minute ago", "3 days ago", "in about 2 hours". Only the English
    /// phrasing is available (jellyfin-web's strings carry no relative-time keys).
    pub fn relative_time(date: DateTime<Utc>, base: DateTime<Utc>) -> String {
        let future = date > base;
        let (later, earlier) = if future { (date, base) } else { (base, date) };
        let seconds = (later - earlier).num_milliseconds() as f64 / 1000.0;
        let minutes = (seconds / 60.0).round() as i64;
        let plural = |n: i64, one: &str, many: &str| if n == 1 { one.to_string() } else { many.replace("{}", &n.to_string()) };
        const MIN_IN_DAY: i64 = 1440;
        const MIN_IN_MONTH: i64 = 43200;
        let text = if minutes < 2 {
            if minutes == 0 { "less than a minute".to_string() } else { "1 minute".to_string() }
        } else if minutes < 45 {
            format!("{minutes} minutes")
        } else if minutes < 90 {
            "about 1 hour".to_string()
        } else if minutes < MIN_IN_DAY {
            let hours = (minutes as f64 / 60.0).round() as i64;
            plural(hours, "about 1 hour", "about {} hours")
        } else if minutes < 2520 {
            "1 day".to_string()
        } else if minutes < MIN_IN_MONTH {
            let days = (minutes as f64 / MIN_IN_DAY as f64).round() as i64;
            plural(days, "1 day", "{} days")
        } else if minutes < MIN_IN_MONTH * 2 {
            let months = (minutes as f64 / MIN_IN_MONTH as f64).round() as i64;
            plural(months, "about 1 month", "about {} months")
        } else {
            let months = difference_in_months(later, earlier);
            if months < 12 {
                let nearest = (minutes as f64 / MIN_IN_MONTH as f64).round() as i64;
                plural(nearest, "1 month", "{} months")
            } else {
                let rem = months % 12;
                let years = months / 12;
                if rem < 3 {
                    plural(years, "about 1 year", "about {} years")
                } else if rem < 9 {
                    plural(years, "over 1 year", "over {} years")
                } else {
                    plural(years + 1, "almost 1 year", "almost {} years")
                }
            }
        };
        if future { format!("in {text}") } else { format!("{text} ago") }
    }
}

/// An overview without its markup.
pub fn plain_text(input: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in input.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    decode_entities(&out)
}

pub(crate) fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        let end = tail.find(';').filter(|e| *e <= 10);
        let Some(end) = end else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        let ent = &tail[1..end];
        let decoded = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
            }
            _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &tail[end + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::format::*;
    use super::*;
    use chrono::{FixedOffset, NaiveDate, NaiveTime, TimeZone, Utc};

    fn dict(pairs: &[(&str, &str)]) -> Arc<Dict> {
        Arc::new(pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())
    }

    #[test]
    fn a_program_can_ask_whether_there_is_a_text() {
        assert!(is_known("ButtonSignIn"));
        assert!(is_known("Home"), "also one that reads like its key");
        assert!(!is_known("ButtonNobodyWrote"));
    }

    #[test]
    fn plain_text_strips_tags() {
        assert_eq!(plain_text("<p>a &lt;b&gt;</p>"), "a <b>");
    }

    #[test]
    fn falls_back_per_key() {
        // Synthetic chain: exact → base → en-us, empty strings count as missing.
        let chain = vec![
            dict(&[("A", "exact"), ("E", "")]),
            dict(&[("A", "base"), ("B", "base")]),
            dict(&[("A", "en"), ("B", "en"), ("C", "en"), ("E", "en-e")]),
        ];
        assert_eq!(lookup_chain(&chain, "A"), Some("exact"));
        assert_eq!(lookup_chain(&chain, "B"), Some("base"));
        assert_eq!(lookup_chain(&chain, "C"), Some("en"));
        assert_eq!(lookup_chain(&chain, "E"), Some("en-e"));
        assert_eq!(lookup_chain(&chain, "D"), None);

        // Only the English table ships (user decision): any culture falls back to en-us per key;
        // an unknown key returns itself.
        let ar = Texts::with_os_locale(Some("ar"), None);
        let en = Texts::with_os_locale(None, None);
        assert_eq!(ar.tr("ButtonSignIn"), en.tr("ButtonSignIn"));
        assert_ne!(en.tr("ButtonSignIn"), "ButtonSignIn");
        assert_eq!(en.tr("NoSuchKey_xyz"), "NoSuchKey_xyz");
        assert_eq!(en.tr("core#ButtonSignIn"), en.tr("ButtonSignIn"));
    }

    #[test]
    fn formats_positional_args() {
        assert_eq!(format_positional("{0}-{1} of {2}", &["1", "20", "300"]), "1-20 of 300");
        assert_eq!(format_positional("{0} and {0}", &["x"]), "x and x");
        assert_eq!(format_positional("no args", &[] as &[&str]), "no args");
        let en = Texts::with_os_locale(Some("en-us"), None);
        let template = en.tr("ListPaging");
        assert!(template.contains("{0}"), "{template}");
        let out = en.tr_args("ListPaging", &["1", "20", "300"]);
        assert!(!out.contains('{') && out.contains("300"), "{out}");
        assert_eq!(en.tr_args("MissingKey {0}", &["x"]), "MissingKey x");
    }

    #[test]
    fn resolves_regional_variant() {
        // Only en-us ships, so every chain collapses to it.
        assert_eq!(dictionary_chain("pt-BR"), ["en-us"]);
        assert_eq!(dictionary_chain("de-DE"), ["en-us"]);
        assert_eq!(dictionary_chain("en-US"), ["en-us"]);
        assert_eq!(dictionary_chain("xx"), ["en-us"]);
        // en-us.json wins over en_US.json for the same key.
        assert_eq!(table_index()["en-us"].0, "en-us");
        assert_eq!(available_tables().len(), 1);
    }

    #[test]
    fn resolves_language_order() {
        assert_eq!(resolve_culture(Some("pt-BR"), Some("de-DE")), "pt-br");
        assert_eq!(resolve_culture(Some(""), Some("de-DE")), "de-de");
        assert_eq!(resolve_culture(None, Some("en_GB.UTF-8")), "en-gb");
        assert_eq!(resolve_culture(None, Some("C")), "en-us");
        assert_eq!(resolve_culture(None, None), "en-us");
        let i = Texts::with_os_locale(None, Some("fr-FR"));
        assert_eq!(i.language(), "fr-fr");
        assert_eq!(i.request_languages(), ["fr-fr", "fr"]);
        assert_eq!(i.accept_language(), "fr-fr, fr");
        i.set_language("ja");
        assert_eq!(i.language(), "ja");
        assert_eq!(i.datetime_locale(), "ja");
        i.set_datetime_locale("en_GB");
        assert_eq!(i.datetime_locale(), "en-gb");
        i.set_language("");
        assert_eq!(i.language(), "fr-fr");
    }

    #[test]
    fn rtl_and_language_list() {
        assert!(is_rtl_culture("ur_PK"));
        assert!(is_rtl_culture("he"));
        assert!(!is_rtl_culture("en-us"));
        let i = Texts::with_os_locale(None, None);
        let langs = i.languages();
        // English only ships; date/time locales are formatting-only and keep the full list.
        assert_eq!(langs, vec![("en-US".to_string(), "English".to_string())]);
        assert_eq!(i.datetime_locales().len(), 70);
    }

    #[test]
    fn formats_durations() {
        assert_eq!(display_duration(0), "1m");
        assert_eq!(display_duration(45 * TICKS_PER_MINUTE), "45m");
        assert_eq!(display_duration(125 * TICKS_PER_MINUTE), "2h 5m");
        assert_eq!(display_duration(60 * TICKS_PER_MINUTE), "1h 0m");
        assert_eq!(display_running_time(65 * TICKS_PER_SECOND, "en-us"), "1:05");
        assert_eq!(display_running_time(0, "en-us"), "0:00");
        assert_eq!(display_running_time(TICKS_PER_HOUR + 5 * TICKS_PER_MINUTE + 9 * TICKS_PER_SECOND, "en-us"), "1:05:09");
        assert_eq!(display_running_time(12 * TICKS_PER_MINUTE + 3 * TICKS_PER_SECOND, "de"), "12:03");
        assert_eq!(display_running_time(65 * TICKS_PER_SECOND, "ar"), "١:٠٥");
    }

    #[test]
    fn formats_numbers_and_sizes() {
        assert_eq!(format_decimal(1234.5, "en-us"), "1,234.5");
        assert_eq!(format_decimal(1234.5, "de"), "1.234,5");
        assert_eq!(format_decimal(1234.0, "es"), "1234");
        assert_eq!(format_decimal(12345.0, "es"), "12.345");
        assert_eq!(format_decimal(1234567.0, "hi-in"), "12,34,567");
        assert_eq!(format_decimal(1.23456, "en-us"), "1.235");
        assert_eq!(format_decimal(-2.5, "fr"), "-2,5");
        assert_eq!(format_decimal(1234.0, "fr"), "1\u{202f}234");
        assert_eq!(format_decimal(1234.0, "fa"), "\u{6F1}\u{66C}\u{6F2}\u{6F3}\u{6F4}");
        assert_eq!(format_percent(Some(0.5), "en-us"), "50%");
        assert_eq!(format_percent(Some(0.256), "de"), "26\u{a0}%");
        assert_eq!(format_percent(Some(0.5), "tr"), "%50");
        assert_eq!(format_percent(None, "en-us"), "");
        assert_eq!(decimal_count(1.25), 2);
        assert_eq!(decimal_count(3.0), 0);
        assert_eq!(format_year(2024, "en-us"), "2024");
        assert_eq!(format_year(2024, "ar"), "٢٠٢٤");
        assert_eq!(readable_size(1536.0 * 1024.0 * 1024.0, 1), "1.5 GiB");
        assert_eq!(readable_size(512.0, 1), "512.0 Bytes");
        assert_eq!(readable_size(0.0, 1), "0.0 Bytes");
        assert_eq!(readable_size(1024.0, 2), "1.00 KiB");
    }

    #[test]
    fn formats_times_and_dates() {
        let t = NaiveTime::from_hms_opt(15, 5, 9).unwrap();
        let morning = NaiveTime::from_hms_opt(9, 5, 0).unwrap();
        let midnight = NaiveTime::from_hms_opt(0, 30, 0).unwrap();
        assert_eq!(format_time(t, "en-us"), "3:05 PM");
        assert_eq!(format_time(midnight, "en-us"), "12:30 AM");
        assert_eq!(format_time(morning, "en-gb"), "09:05");
        assert_eq!(format_time(t, "de"), "15:05");
        assert_eq!(format_time(morning, "fi"), "9.05");
        assert_eq!(format_time(t, "ko"), "오후 3:05");
        assert_eq!(format_time(t, "zh-tw"), "下午3:05");
        assert_eq!(format_time(t, "ar"), "٣:٠٥ م");
        assert_eq!(format_time(t, "xx-yy"), "3:05 PM");
        let d = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        assert_eq!(format_short_date(d, "en-us"), "12/5/2026");
        assert_eq!(format_short_date(d, "en-gb"), "05/12/2026");
        assert_eq!(format_short_date(d, "de"), "5.12.2026");
        assert_eq!(format_short_date(d, "ja"), "2026/12/5");
        assert_eq!(format_short_date(d, "sv"), "2026-12-05");
        assert_eq!(format_short_date(d, "ko"), "2026. 12. 5.");
        assert_eq!(format_short_date(d, "nl"), "5-12-2026");
        assert_eq!(format_date_time(d.and_time(t), "en-us"), "12/5/2026, 3:05:09 PM");
        assert_eq!(format_date_time(d.and_time(t), "de"), "5.12.2026, 15:05:09");
    }

    #[test]
    fn parses_iso8601() {
        let local = FixedOffset::west_opt(5 * 3600).unwrap(); // UTC-5
        let utc = |y, mo, d, h, mi, s| Utc.with_ymd_and_hms(y, mo, d, h, mi, s).unwrap();
        assert_eq!(parse_iso8601("2024-01-05T10:00:00Z", true, local), Some(utc(2024, 1, 5, 10, 0, 0)));
        assert_eq!(parse_iso8601("2024-01-05T10:00:00", true, local), Some(utc(2024, 1, 5, 10, 0, 0)));
        // toLocal=false keeps the wall clock: midnight local = 05:00 UTC.
        assert_eq!(parse_iso8601("2024-01-05T00:00:00.0000000Z", false, local), Some(utc(2024, 1, 5, 5, 0, 0)));
        assert_eq!(parse_iso8601("2024-01-05T12:00:00+02:00", true, local), Some(utc(2024, 1, 5, 10, 0, 0)));
        let ms = parse_iso8601("2024-01-05T10:00:00.25Z", true, local).unwrap();
        assert_eq!(ms.timestamp_subsec_millis(), 250);
        assert_eq!(parse_iso8601("2024-01-05", true, local), None);
        assert_eq!(parse_iso8601("garbage", true, local), None);
        assert_eq!(display_time_iso("not a date", "en-us"), "not a date");
        assert_eq!(iso_date_only(utc(2024, 3, 9, 23, 0, 0)), "2024-03-09");
        let now = utc(2024, 1, 1, 12, 0, 0);
        assert_eq!(ends_at(now, 2 * TICKS_PER_HOUR, TICKS_PER_HOUR, 1.0), utc(2024, 1, 1, 13, 0, 0));
        assert_eq!(ends_at(now, 2 * TICKS_PER_HOUR, 0, 2.0), utc(2024, 1, 1, 13, 0, 0));
    }

    #[test]
    fn formats_relative_times() {
        let base = Utc.with_ymd_and_hms(2024, 6, 15, 12, 0, 0).unwrap();
        let ago = |secs: i64| relative_time(base - chrono::Duration::seconds(secs), base);
        assert_eq!(ago(10), "less than a minute ago");
        assert_eq!(ago(60), "1 minute ago");
        assert_eq!(ago(10 * 60), "10 minutes ago");
        assert_eq!(ago(60 * 60), "about 1 hour ago");
        assert_eq!(ago(5 * 3600), "about 5 hours ago");
        assert_eq!(ago(30 * 3600), "1 day ago");
        assert_eq!(ago(3 * 86400), "3 days ago");
        assert_eq!(ago(45 * 86400), "about 2 months ago");
        assert_eq!(ago(100 * 86400), "3 months ago");
        assert_eq!(ago(400 * 86400), "about 1 year ago");
        assert_eq!(ago(2 * 365 * 86400 + 200 * 86400), "over 2 years ago");
        assert_eq!(relative_time(base + chrono::Duration::hours(2), base), "in about 2 hours");
        assert_eq!(date_fns_locale("pt-BR"), "pt-BR");
        assert_eq!(date_fns_locale("es-MX"), "es");
        assert_eq!(date_fns_locale("de-AT"), "de");
        assert_eq!(date_fns_locale("xx"), "en-US");
    }
}
