//! What stands in the field for the application ID.

/// Discord counts its time from the first second of 2015.
const DISCORD_BEGAN_MS: u64 = 1_420_070_400_000;
/// Clocks that are a little slow.
const DAY_MS: u64 = 86_400_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    Empty,
    /// It can be one; whether it is, only Discord knows.
    Id(String),
    /// Digits, not enough of them yet.
    Short,
    /// Digits, but too many, or a date that has not come yet.
    NotAnId,
    PublicKey,
    /// The application's or a bot's. It must not be kept.
    Secret,
    Other,
}

/// Reads what was typed or pasted: spaces and line breaks do not matter, and the address of the
/// application's page has the ID in it.
pub fn read(text: &str, now_ms: u64) -> Input {
    let text: String = text.chars().filter(|c| !c.is_whitespace() && !c.is_control() && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{2060}' | '\u{feff}')).collect();
    let text = from_page(&text).unwrap_or(&text);
    if text.is_empty() {
        return Input::Empty;
    }
    if text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Input::PublicKey;
    }
    if text.bytes().all(|b| b.is_ascii_digit()) {
        return match text.len() {
            0..17 => Input::Short,
            17..=20 if text.parse::<u64>().is_ok_and(|id| (id >> 22) + DISCORD_BEGAN_MS < now_ms + DAY_MS) => Input::Id(text.to_owned()),
            _ => Input::NotAnId,
        };
    }
    // A client secret has 32 letters and digits, a bot token three parts with dots. What is close to
    // them is treated the same: a secret with a letter missing is still nobody's business.
    let secret = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.');
    if text.len() >= 24 && text.bytes().all(secret) { Input::Secret } else { Input::Other }
}

/// "https://discord.com/developers/applications/1234…/information" has the ID in it.
fn from_page(text: &str) -> Option<&str> {
    let page = text.split_once("discord.com/")?.1.split_once("applications/")?.1;
    let end = page.find(|c: char| !c.is_ascii_digit()).unwrap_or(page.len());
    (end > 0).then_some(&page[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-27
    const NOW: u64 = 1_798_329_600_000;
    /// Made in 2024.
    const ID: &str = "1200000000000000000";

    #[test]
    fn an_id_with_what_a_paste_brings_along() {
        let id = Input::Id(ID.into());
        for text in [
            ID.to_owned(),
            format!("  {ID}\r\n"),
            format!("{} {}", &ID[..6], &ID[6..]),
            format!("\u{feff}{}\n{}\u{200b}", &ID[..9], &ID[9..]),
            format!("https://discord.com/developers/applications/{ID}/information"),
            format!("discord.com/developers/applications/{ID}"),
            format!("https://ptb.discord.com/developers/applications/{ID}?x=1"),
        ] {
            assert_eq!(read(&text, NOW), id, "{text:?}");
        }
        assert_eq!(read(" \n", NOW), Input::Empty);
    }

    #[test]
    fn digits_that_are_no_id() {
        assert_eq!(read("1234567890123456", NOW), Input::Short);
        assert_eq!(read("7", NOW), Input::Short);
        assert_eq!(read("12345678901234567", NOW), Input::Id("12345678901234567".into()));
        assert_eq!(read("123456789012345678901", NOW), Input::NotAnId, "21 digits");
        assert_eq!(read("99999999999999999999", NOW), Input::NotAnId, "more than an ID can hold");
        // The date in it: Discord hands out no numbers of next year.
        let next_year = ((NOW + 365 * DAY_MS - DISCORD_BEGAN_MS) << 22).to_string();
        assert_eq!(read(&next_year, NOW), Input::NotAnId);
        let today = ((NOW - DISCORD_BEGAN_MS) << 22).to_string();
        assert_eq!(read(&today, NOW), Input::Id(today.clone()));
    }

    #[test]
    fn the_other_things_on_that_page() {
        assert_eq!(read(&"0a1B".repeat(16), NOW), Input::PublicKey);
        assert_eq!(read("aB3dE6gH9jK2mN5pQ8sT1vW4yZ7bC0eF", NOW), Input::Secret);
        assert_eq!(read("aB3dE6gH9jK2mN5pQ8sT1vW4yZ7bC0e", NOW), Input::Secret, "one letter was not copied");
        let token = format!("{}.{}.{}", "x".repeat(26), "Gabc12", "y-_z".repeat(9));
        assert_eq!(read(&token, NOW), Input::Secret);
        assert_eq!(read("Kurara", NOW), Input::Other);
        assert_eq!(read("Application ID", NOW), Input::Other);
        assert_eq!(read("https://discord.com/developers/applications", NOW), Input::Other);
    }
}
