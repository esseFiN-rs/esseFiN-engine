//! What is kept of earlier choices, for the player and for every page that asks: the choices for a
//! show and the subtitle files that the user added. Any thread may ask, and the answer is there at
//! once, also without mpv.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use jellyfin_api::models::{BaseItemDto, MediaStream};
use media_rules::ids::Who;
use media_rules::show::Show;
use media_rules::tracks::OwnChoice;

use super::own_subtitles::{self, Store};
use super::show_memory::{self, Book};
use crate::jellyfin::session::Session;
use crate::jellyfin::start::Remembered;
use crate::settings::desktop::DesktopSettings;
use crate::text::Texts;

/// Belongs to one player; its copies share everything. The next player brings its own.
#[derive(Clone)]
pub struct Memories(Arc<Kept>);

struct Kept {
    session: Arc<Session>,
    settings: DesktopSettings,
    texts: &'static Texts,
    /// Where this user's choices and files are kept. They are opened when somebody asks first.
    folder: PathBuf,
    own: OnceLock<Store>,
    book: OnceLock<Book>,
}

impl Memories {
    pub(super) fn new(session: Arc<Session>, settings: DesktopSettings, texts: &'static Texts, folder: PathBuf) -> Self {
        Self(Arc::new(Kept { session, settings, texts, folder, own: OnceLock::new(), book: OnceLock::new() }))
    }

    pub(crate) fn session(&self) -> &Arc<Session> {
        &self.0.session
    }

    pub(crate) fn settings(&self) -> &DesktopSettings {
        &self.0.settings
    }

    pub(crate) fn texts(&self) -> &'static Texts {
        self.0.texts
    }

    pub(crate) fn folder(&self) -> &Path {
        &self.0.folder
    }

    /// Subtitle files the user added.
    pub(super) fn own(&self) -> &Store {
        self.0.own.get_or_init(|| Store::open(self.0.folder.join("subtitles")))
    }

    pub(super) fn book(&self) -> &Book {
        self.0.book.get_or_init(|| Book::open(self.0.folder.join("shows.json")))
    }

    /// Whose values are kept and read.
    pub(super) fn who(&self) -> Option<Who> {
        let who = Who { server: self.0.session.server.id.clone(), user: self.0.session.user_id() };
        Some(who).filter(|w| !w.server.is_empty() && !w.user.is_empty())
    }

    /// Writes what is not on the disk yet.
    pub(super) fn flush(&self) {
        if let Some(book) = self.0.book.get() {
            book.flush();
        }
        if let Some(own) = self.0.own.get() {
            own.flush();
        }
    }

    /// For how many shows something is remembered, of all users.
    pub fn shows(&self) -> usize {
        self.book().count()
    }

    /// "Forget All Shows". What plays stays as it is.
    pub fn forget_shows(&self) {
        self.book().forget_all();
    }

    /// How many subtitle files were added, and their bytes.
    /// [`Player::remove_added_subtitles`](super::player::Player::remove_added_subtitles) removes them.
    pub fn added_files(&self) -> (usize, u64) {
        self.own().usage()
    }
}

impl Remembered for Memories {
    fn show(&self, item: &BaseItemDto) -> Option<Show> {
        show_memory::load(self, item)
    }

    fn own(&self, item: &BaseItemDto, source: Option<&str>) -> OwnChoice {
        own_subtitles::choice(self, item, source)
    }

    fn own_tracks(&self, item: &BaseItemDto, source: Option<&str>) -> Vec<MediaStream> {
        own_subtitles::streams(self, item, source)
    }

    fn subtitle_picked(&self, item: &BaseItemDto, source: Option<&str>, index: i32) {
        own_subtitles::chosen(self, item, source, index);
    }
}
