//! Subtitle files of the server that mpv opens beside the playback.
//!
//! The server may have to read a whole film before it answers, so `sub-add` runs in the background
//! and the track is chosen once it is there.

/// Reply ids of the `sub-add` commands: this and the ones after it.
const FIRST_REPLY: u64 = 0x5342_0000_0000;

#[derive(Debug, PartialEq)]
struct File {
    reply: u64,
    url: String,
    /// It was removed again before it was there.
    gone: bool,
}

/// What to do with a file that is there now.
#[derive(Debug, PartialEq)]
pub struct Opened {
    pub url: String,
    pub main: bool,
    pub second: bool,
    pub gone: bool,
}

#[derive(Debug, Default)]
pub struct Opening {
    sent: u64,
    files: Vec<File>,
    /// The file each place waits for: the main line, the second one.
    wanted: [Option<String>; 2],
}

impl Opening {
    /// A place waits for `url`. The reply id to open the file with, unless that is under way.
    pub fn want(&mut self, second: bool, url: &str) -> Option<u64> {
        self.wanted[usize::from(second)] = Some(url.to_owned());
        if let Some(f) = self.files.iter_mut().find(|f| f.url == url) {
            f.gone = false;
            return None;
        }
        let reply = FIRST_REPLY + self.sent;
        self.sent += 1;
        self.files.push(File { reply, url: url.to_owned(), gone: false });
        Some(reply)
    }

    /// Something else was chosen for a place.
    pub fn forget(&mut self, second: bool) {
        self.wanted[usize::from(second)] = None;
    }

    /// The file goes; nobody waits for it any more.
    pub fn remove(&mut self, url: &str) {
        for f in self.files.iter_mut().filter(|f| f.url == url) {
            f.gone = true;
        }
        for w in &mut self.wanted {
            w.take_if(|w| w == url);
        }
    }

    /// mpv answered: the file is there, or could not be opened. `None`: not one of these, or of a
    /// video that is over.
    pub fn answered(&mut self, reply: u64) -> Option<Opened> {
        let at = self.files.iter().position(|f| f.reply == reply)?;
        let File { url, gone, .. } = self.files.remove(at);
        let [main, second] = [0, 1].map(|i| self.wanted[i].take_if(|w| *w == url).is_some());
        Some(Opened { url, main, second, gone })
    }

    /// Another video starts: mpv drops what it still opens for the last one.
    pub fn clear(&mut self) {
        self.files.clear();
        self.wanted = [None, None];
    }

    /// The main line still waits for its file.
    pub fn main_waits(&self) -> bool {
        self.wanted[0].is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(url: &str, main: bool, second: bool, gone: bool) -> Option<Opened> {
        Some(Opened { url: url.into(), main, second, gone })
    }

    #[test]
    fn only_the_last_choice_is_shown() {
        let mut o = Opening::default();
        let a = o.want(false, "a").unwrap();
        let b = o.want(false, "b").unwrap();
        assert!(o.main_waits());
        // The slow first one comes after the second choice.
        assert_eq!(o.answered(b), opened("b", true, false, false));
        assert!(!o.main_waits());
        assert_eq!(o.answered(a), opened("a", false, false, false));
        // "Off" meanwhile.
        let c = o.want(false, "c").unwrap();
        o.forget(false);
        assert_eq!(o.answered(c), opened("c", false, false, false));
        assert_eq!(o.answered(c), None);
    }

    #[test]
    fn a_file_is_opened_once() {
        let mut o = Opening::default();
        let a = o.want(false, "a").unwrap();
        assert_eq!(o.want(false, "a"), None);
        o.forget(false);
        assert_eq!(o.want(true, "a"), None);
        assert_eq!(o.answered(a), opened("a", false, true, false));
        // It is a track now; asked for again it would be opened again only if mpv lost it.
        assert_ne!(o.want(false, "a"), Some(a));
    }

    #[test]
    fn removed_files_and_the_last_video() {
        let mut o = Opening::default();
        let a = o.want(false, "a").unwrap();
        o.remove("a");
        assert!(!o.main_waits());
        assert_eq!(o.answered(a), opened("a", false, false, true));
        let b = o.want(false, "b").unwrap();
        o.clear();
        assert_eq!(o.answered(b), None);
        assert_ne!(o.want(false, "b"), Some(b));
    }
}
