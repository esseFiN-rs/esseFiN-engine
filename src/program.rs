//! What the program built on the engine is called, and what it runs on: said
//! to the servers and sites that are asked for something.

use crate::given::Given;

/// What a program calls itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Client {
    pub name: String,
    pub version: String,
}

pub(crate) static DEVICE: Given<String> = Given::new();
pub(crate) static CLIENT: Given<Client> = Given::new();

/// Say what kind of device this is, for the servers that ask, instead of
/// "Desktop". The phone app does this; the desktop program never does.
///
/// To be called once, before anything else of the engine is used. A Jellyfin
/// client that is already built keeps the name it was built with, and only
/// those built after a late call tell the new one.
///
/// The name goes between quotes in a header, so what cannot stand there is
/// left out of it: `"`, `\`, control characters, and letters outside ASCII,
/// with which no request could be made. With nothing left it is "Desktop".
pub fn set_device(name: &str) {
    DEVICE.set(safe(name).unwrap_or_else(|| OWN_DEVICE.to_string()));
}

/// The name that was given, or else "Desktop".
pub fn device() -> String {
    DEVICE.get().unwrap_or_else(|| OWN_DEVICE.to_string())
}

/// Say what the program is called and which version of it this is, for the
/// servers and sites that are asked for something. Without this they are told
/// `symphh` and the version of the engine, which is not the program's. (To
/// Subsonic servers it is `symphh` whatever is said here, with no version.)
///
/// To be called once, before anything else of the engine is used. A Jellyfin
/// client that is already built keeps what it was built with; every other
/// request made after a late call tells the new name and version.
///
/// Both are made safe as the name in `set_device` is. One with nothing left
/// is as if it had not been given.
pub fn set_client(name: &str, version: &str) {
    let own = own_client();
    CLIENT.set(Client { name: safe(name).unwrap_or(own.name), version: safe(version).unwrap_or(own.version) });
}

/// What was given, or else `symphh` and the engine's own version.
pub fn client() -> Client {
    CLIENT.get().unwrap_or_else(own_client)
}

/// What sites are told is asking them: `symphh/0.1.0`.
pub(crate) fn user_agent() -> String {
    let Client { name, version } = client();
    format!("{name}/{version}")
}

const OWN_DEVICE: &str = "Desktop";

fn own_client() -> Client {
    Client { name: "symphh".into(), version: env!("CARGO_PKG_VERSION").into() }
}

/// What of `text` can stand between quotes in a header, if anything can. The
/// HTTP library takes nothing but printable ASCII there: with anything else
/// in it, every request fails.
fn safe(text: &str) -> Option<String> {
    let kept: String = text.chars().filter(|c| matches!(c, ' '..='~') && !matches!(c, '"' | '\\')).collect();
    let kept = kept.trim();
    (!kept.is_empty()).then(|| kept.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_name_is_made_safe_for_a_header() {
        let _held = DEVICE.hold();
        assert_eq!(device(), "Desktop");
        for (given, used) in [
            ("Phone", "Phone"),
            ("7\" tablet", "7 tablet"),
            ("back\\slash", "backslash"),
            ("two\r\nlines\t\0\u{7f}", "twolines"),
            ("  Phone \n", "Phone"),
            // The HTTP library refuses a header with any of these in it.
            ("Aimer\u{2019}s iPhone", "Aimers iPhone"),
            ("\u{85}Pixel 9", "Pixel 9"),
            ("\" Phone \"", "Phone"),
            ("", "Desktop"),
            ("  ", "Desktop"),
            ("\"\\\n", "Desktop"),
            ("携帯", "Desktop"),
        ] {
            set_device(given);
            assert_eq!(device(), used, "{given:?}");
        }
    }

    #[test]
    fn a_programs_name_and_version_are_made_safe_for_a_header() {
        let _held = CLIENT.hold();
        let own = env!("CARGO_PKG_VERSION");
        let named = |name: &str, version: &str| Client { name: name.into(), version: version.into() };
        assert_eq!(client(), named("symphh", own));
        for (given, used) in [
            (("symphh", "0.0.12-beta"), ("symphh", "0.0.12-beta")),
            (("\"sym\\phh\"\n", " 1\r\n.2\" "), ("symphh", "1.2")),
            (("", "1.2"), ("symphh", "1.2")),
            (("other", "\"\n"), ("other", own)),
        ] {
            set_client(given.0, given.1);
            assert_eq!(client(), named(used.0, used.1), "{given:?}");
        }
    }
}
