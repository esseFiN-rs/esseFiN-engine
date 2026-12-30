//! Names of languages, as the tracks of a video have them.

/// English name of an ISO 639-2 code; the code itself when it is a rare one.
pub fn name(code: &str) -> String {
    const NAMES: [(&str, &str); 47] = [
        ("ara", "Arabic"),
        ("bul", "Bulgarian"),
        ("cat", "Catalan"),
        ("ces", "Czech"),
        ("cze", "Czech"),
        ("chi", "Chinese"),
        ("zho", "Chinese"),
        ("dan", "Danish"),
        ("deu", "German"),
        ("ger", "German"),
        ("dut", "Dutch"),
        ("nld", "Dutch"),
        ("ell", "Greek"),
        ("gre", "Greek"),
        ("eng", "English"),
        ("est", "Estonian"),
        ("fas", "Persian"),
        ("per", "Persian"),
        ("fin", "Finnish"),
        ("fra", "French"),
        ("fre", "French"),
        ("heb", "Hebrew"),
        ("hin", "Hindi"),
        ("hrv", "Croatian"),
        ("hun", "Hungarian"),
        ("ice", "Icelandic"),
        ("isl", "Icelandic"),
        ("ind", "Indonesian"),
        ("ita", "Italian"),
        ("jpn", "Japanese"),
        ("kor", "Korean"),
        ("lav", "Latvian"),
        ("lit", "Lithuanian"),
        ("nor", "Norwegian"),
        ("nob", "Norwegian"),
        ("pol", "Polish"),
        ("por", "Portuguese"),
        ("ron", "Romanian"),
        ("rum", "Romanian"),
        ("rus", "Russian"),
        ("spa", "Spanish"),
        ("srp", "Serbian"),
        ("swe", "Swedish"),
        ("tha", "Thai"),
        ("tur", "Turkish"),
        ("ukr", "Ukrainian"),
        ("vie", "Vietnamese"),
    ];
    NAMES.iter().find(|(c, _)| *c == code).map_or_else(|| code.to_owned(), |(_, n)| (*n).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_has_its_name_and_a_rare_one_its_code() {
        assert_eq!([name("jpn"), name("ger"), name("xyz")], ["Japanese", "German", "xyz"]);
    }
}
