//! Which entries the menu of an item has, in their order, and what each of them is called.

use chrono::{DateTime, Utc};
use jellyfin_api::models::{BaseItemDto, BaseItemKind as K, CollectionType, MediaType, UserPolicy};
use media_rules::play::saved_position;

use crate::jellyfin::items;
use crate::jellyfin::start::Start;
use crate::text::format;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    /// "Play", or on from where the user stopped.
    Resume,
    PlayFromBeginning,
    PlayAllFromHere,
    MarkPlayed,
    MarkUnplayed,
    MarkEarlier,
    Favorite,
    Unfavorite,
    GoToSeries,
    GoToSeason,
    /// Shows the title and the picture of an episode that is hidden.
    Reveal,
    RemoveFromResume,
    /// The tracks that are remembered for this show.
    ForgetShow,
    StopPlayback,
    ClearQueue,
    Queue,
    QueueNext,
    Shuffle,
    InstantMix,
    /// Begins to select several items.
    Select,
    AddToCollection,
    AddToPlaylist,
    CancelTimer,
    CancelSeriesTimer,
    DownloadAll,
    Download,
    CopyStream,
    HideDiscord,
    ShowDiscord,
    Delete,
    EditPlaylist,
    Edit,
    EditImages,
    EditSubtitles,
    EditLyrics,
    Identify,
    MoreMediaInfo,
    Record,
    Refresh,
    RemoveFromPlaylist,
    MoveToTop,
    MoveToBottom,
    RemoveFromCollection,
    Share,
    Album,
    Artist,
    Lyrics,
}

impl Action {
    /// The stage it comes with. None: it is there. (What the editors do is counted to the fifth
    /// stage, with the metadata editors.)
    fn stage(self, item: &BaseItemDto) -> Option<u8> {
        use Action::*;
        match self {
            // Nothing here opens books yet.
            Resume | PlayFromBeginning if item.r#type == Some(K::Book) => Some(4),
            Download | DownloadAll => Some(2),
            Record | CancelTimer | CancelSeriesTimer => Some(4),
            AddToCollection | AddToPlaylist | EditPlaylist | Edit | EditImages | EditSubtitles | EditLyrics | Identify | HideDiscord | ShowDiscord => Some(5),
            _ => None,
        }
    }

    /// The others are off without the server.
    fn works_offline(self) -> bool {
        use Action::*;
        matches!(
            self,
            Resume | PlayFromBeginning | PlayAllFromHere | MarkPlayed | MarkUnplayed | Favorite | Unfavorite | GoToSeries | GoToSeason | Reveal | ForgetShow
                | StopPlayback | ClearQueue | Queue | QueueNext | Shuffle | Select | HideDiscord | ShowDiscord | Album | Artist | Lyrics
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Ready,
    /// Off, with "NeedsServer" at its side.
    NeedsServer,
    /// It comes with this stage. It is listed so that nobody forgets it.
    Later(u8),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub action: Action,
    pub text_key: &'static str,
    /// The name of a Material icon.
    pub icon: &'static str,
    pub state: State,
    /// What is left of the film or episode, or for "ResumeAt" where it goes on.
    pub ticks: Option<i64>,
}

impl Entry {
    fn new(action: Action, text_key: &'static str, icon: &'static str) -> Self {
        Entry { action, text_key, icon, state: State::Ready, ticks: None }
    }

    pub fn text(&self, tr_args: &dyn Fn(&str, &[&str]) -> String, locale: &str) -> String {
        let at = self.ticks.filter(|_| self.text_key == "ResumeAt").map(|t| format::display_running_time(t, locale));
        sentence_case(&tr_args(self.text_key, &[at.as_deref().unwrap_or_default()]), locale)
    }

    /// Stands at its right.
    pub fn aside(&self, tr_args: &dyn Fn(&str, &[&str]) -> String) -> Option<String> {
        match (self.state, self.ticks) {
            (State::NeedsServer, _) => Some(tr_args("NeedsServer", &[])),
            (_, Some(left)) if self.text_key != "ResumeAt" => Some(tr_args("TimeLeftValue", &[&format::display_duration(left)])),
            _ => None,
        }
    }
}

/// The texts of the server's web pages have capitals ("Copy Stream URL"), a menu has not ("Copy
/// stream URL"). Other languages stay as they are.
pub fn sentence_case(text: &str, locale: &str) -> String {
    if !locale.to_ascii_lowercase().starts_with("en") {
        return text.to_owned();
    }
    let word = |(i, w): (usize, &str)| {
        let mut chars = w.chars();
        let capital = chars.next().is_some_and(char::is_uppercase) && !chars.as_str().is_empty() && chars.all(char::is_lowercase);
        if i > 0 && capital && w != "Discord" { w.to_lowercase() } else { w.to_owned() }
    };
    text.split(' ').enumerate().map(word).collect::<Vec<_>>().join(" ")
}

/// Where the menu was opened, and what it leaves out there.
#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    pub play: bool,
    /// The list it stands in, from this item on.
    pub from_here: Option<Start>,
    pub queue: bool,
    pub shuffle: bool,
    pub instant_mix: bool,
    pub playlist: bool,
    pub cancel_timer: bool,
    pub record: bool,
    pub edit: bool,
    pub edit_images: bool,
    pub edit_subtitles: bool,
    pub identify: bool,
    pub delete: bool,
    pub share: bool,
    pub media_info: bool,
    pub album: bool,
    pub artist: bool,
    pub stop_playback: bool,
    pub clear_queue: bool,
    /// Several items can be selected here.
    pub select: bool,
    pub playlist_entry: Option<PlaylistEntry>,
    /// The collection it was opened from.
    pub collection: Option<String>,
    /// The item is really a timer.
    pub timer: Option<Timer>,
    /// Watched, favourite and the way to the series. (The page of the item has buttons for them.)
    pub everyday: bool,
    /// The card is in "Continue watching".
    pub in_resume: bool,
    /// The version that is picked on the page of the item.
    pub version: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timer {
    One,
    Series,
}

/// An item of a playlist that the user may change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistEntry {
    pub playlist: String,
    /// Its place, from 0.
    pub index: usize,
    pub count: usize,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            play: true,
            from_here: None,
            queue: true,
            shuffle: true,
            instant_mix: true,
            playlist: true,
            cancel_timer: true,
            record: true,
            edit: true,
            edit_images: true,
            edit_subtitles: true,
            identify: true,
            delete: true,
            share: false,
            media_info: true,
            album: true,
            artist: true,
            stop_playback: false,
            clear_queue: false,
            select: false,
            playlist_entry: None,
            collection: None,
            timer: None,
            everyday: true,
            in_resume: false,
            version: None,
        }
    }
}

impl Options {
    /// "More" on the page of an item.
    pub fn details(version: Option<String>) -> Self {
        Options { play: false, cancel_timer: false, record: false, shuffle: false, instant_mix: false, share: true, everyday: false, version, ..Default::default() }
    }
}

/// How things stand while the menu is opened.
#[derive(Debug, Clone, Default)]
pub struct Env {
    /// The player has something.
    pub playing: bool,
    pub tv: bool,
    /// The server cannot be reached.
    pub offline: bool,
    /// Tracks are remembered for this show.
    pub remembered: bool,
    /// Whether it is left out of the Discord status. None: that is off, or it is nothing that is shown there.
    pub discord: Option<bool>,
    /// This computer can share things.
    pub sharing: bool,
    /// The program has the dialog for collections and playlists ([`Menu::adding`](super::Menu::adding)).
    pub adds: bool,
}

/// What the session knows about the user and the item.
pub(super) struct Known<'a> {
    pub policy: Option<&'a UserPolicy>,
    /// An episode whose title and picture are hidden.
    pub hidden: bool,
    /// The item is a playlist that the user may change, or the server has not said it in time.
    pub may_edit: bool,
    pub now: DateTime<Utc>,
}

/// The player can take it into its queue.
pub(crate) fn can_queue(item: &BaseItemDto, playing: bool) -> bool {
    playing && (is_music(item) || matches!(item.media_type, Some(MediaType::Audio | MediaType::Video)))
}

fn is_music(item: &BaseItemDto) -> bool {
    matches!(item.r#type, Some(K::MusicAlbum | K::MusicArtist | K::MusicGenre))
}

/// The entries in groups, with a line between them. No group is empty.
pub(super) fn groups(item: &BaseItemDto, o: &Options, env: &Env, known: &Known) -> Vec<Vec<Entry>> {
    use Action::*;
    let p = known.policy;
    let kind = item.r#type.as_ref().filter(|_| o.timer.is_none());
    let is = |k: K| kind == Some(&k);
    let folder = item.is_folder == Some(true);
    let marks = item.user_data.as_ref();
    let e = Entry::new;

    let mut play = Vec::new();
    if items::can_play(item, known.now) && item.media_type != Some(MediaType::Photo) {
        if o.play {
            let at = saved_position(item).filter(|_| !is(K::Program));
            let text = if at.is_some() { "ButtonResume" } else if is(K::Book) { "ReadBook" } else { "Play" };
            let left = at.map(|at| item.run_time_ticks.unwrap_or(0) - at).filter(|left| *left > 0);
            play.push(Entry { ticks: left, ..e(Resume, text, "play_arrow") });
            if at.is_some() {
                play.push(e(PlayFromBeginning, "PlayFromBeginning", "replay"));
            }
        }
        if o.from_here.is_some() && !is(K::Program) && !is(K::TvChannel) {
            play.push(e(PlayAllFromHere, "PlayAllFromHere", "play_arrow"));
        }
    }

    let mut everyday = Vec::new();
    let episode = item.r#type == Some(K::Episode);
    let ordinary = o.everyday && o.timer.is_none();
    if ordinary && items::can_mark_played(item) {
        everyday.push(if marks.and_then(|u| u.played) == Some(true) { e(MarkUnplayed, "MarkUnplayed", "close") } else { e(MarkPlayed, "MarkPlayed", "check") });
    }
    if episode && item.series_id.is_some() && item.parent_index_number != Some(0) {
        everyday.push(e(MarkEarlier, "MarkEarlierPlayed", "done_all"));
    }
    if ordinary && items::can_rate(item) {
        let on = marks.and_then(|u| u.is_favorite) == Some(true);
        everyday.push(if on { e(Unfavorite, "RemoveFromFavorites", "favorite") } else { e(Favorite, "AddToFavorites", "favorite_border") });
    }
    if o.everyday && episode {
        everyday.extend(item.series_id.is_some().then(|| e(GoToSeries, "GoToSeries", "tv")));
        everyday.extend(item.season_id.is_some().then(|| e(GoToSeason, "GoToSeason", "video_library")));
    }
    if known.hidden {
        everyday.push(e(Reveal, "SpoilerShow", "visibility"));
    }
    if o.in_resume && saved_position(item).is_some() {
        everyday.push(e(RemoveFromResume, "RemoveFromResume", "remove_circle_outline"));
    }
    if env.remembered {
        everyday.push(e(ForgetShow, "ShowForgetChoices", "undo"));
    }

    let mut player = Vec::new();
    if env.playing && o.stop_playback {
        player.push(e(StopPlayback, "StopPlayback", "stop"));
    }
    if env.playing && o.clear_queue {
        player.push(e(ClearQueue, "ClearQueue", "clear_all"));
    }
    if can_queue(item, env.playing) && o.queue {
        player.push(e(Queue, "AddToPlayQueue", "playlist_add"));
        player.push(e(QueueNext, "PlayNext", "playlist_play"));
    }
    let several = folder || matches!(item.r#type, Some(K::MusicArtist | K::MusicGenre));
    if several && item.collection_type != Some(CollectionType::Livetv) && o.shuffle {
        player.push(e(Shuffle, "Shuffle", "shuffle"));
    }
    if (item.media_type == Some(MediaType::Audio) || is_music(item)) && o.instant_mix && !items::is_local(item) {
        player.push(e(InstantMix, "InstantMix", "explore"));
    }

    let mut keep = Vec::new();
    if !env.tv {
        if o.select {
            keep.push(e(Select, "Select", "library_add_check"));
        }
        if items::can_add_to_collection(item, p) && o.timer.is_none() {
            keep.push(e(AddToCollection, "AddToCollection", "playlist_add"));
        }
        if items::supports_adding_to_playlist(item) && o.timer.is_none() && o.playlist {
            keep.push(e(AddToPlaylist, "AddToPlaylist", "playlist_add"));
        }
    }
    let manages_tv = p.and_then(|p| p.enable_live_tv_management) == Some(true);
    let records = is(K::Recording) && item.status.as_deref() == Some("InProgress");
    if (o.timer == Some(Timer::One) || records) && manages_tv && o.cancel_timer {
        keep.push(e(CancelTimer, "CancelRecording", "cancel"));
    }
    if o.timer == Some(Timer::Series) && manages_tv && o.cancel_timer {
        keep.push(e(CancelSeriesTimer, "CancelSeries", "cancel"));
    }
    let whole = matches!(item.r#type, Some(K::BoxSet | K::MusicAlbum | K::Season | K::Series | K::Playlist | K::MusicArtist));
    if whole && p.and_then(|p| p.enable_content_downloading) == Some(true) {
        keep.push(e(DownloadAll, "DownloadAll", "file_download"));
    }
    if item.can_download == Some(true) && !folder {
        keep.push(e(Download, "Download", "file_download"));
        if item.r#type != Some(K::Book) {
            keep.push(e(CopyStream, "CopyStreamURL", "content_copy"));
        }
    }
    match env.discord {
        Some(false) => keep.push(e(HideDiscord, "DiscordHide", "visibility_off")),
        Some(true) => keep.push(e(ShowDiscord, "DiscordShowAgain", "visibility")),
        None => {}
    }
    if item.can_delete == Some(true) && o.delete {
        let text = match item.r#type {
            Some(K::Series) => "DeleteSeries",
            Some(K::Episode) => "DeleteEpisode",
            Some(K::Playlist | K::BoxSet) => "Delete",
            _ => "DeleteMedia",
        };
        keep.push(e(Delete, text, "delete"));
    }

    let mut change = Vec::new();
    if item.r#type == Some(K::Playlist) && known.may_edit {
        change.push(e(EditPlaylist, "Edit", "edit"));
    }
    if items::can_edit(item, p) && o.timer.is_none() && o.edit {
        change.push(e(Edit, "EditMetadata", "edit"));
    }
    if items::can_edit_images(item, p) && o.timer.is_none() && o.edit_images {
        change.push(e(EditImages, "EditImages", "image"));
    }
    if items::can_edit_subtitles(item, p) && o.edit_subtitles {
        change.push(e(EditSubtitles, "EditSubtitles", "closed_caption"));
    }
    if items::can_edit_lyrics(item, p) {
        change.push(e(EditLyrics, "EditLyrics", "lyrics"));
    }
    if o.identify && items::can_identify(item, p) {
        change.push(e(Identify, "Identify", "edit"));
    }
    // (Films and episodes always have it: what is missing is asked for then.)
    if (item.media_sources.is_some() || matches!(item.r#type, Some(K::Movie | K::Episode))) && o.media_info {
        change.push(e(MoreMediaInfo, "MoreMediaInfo", "info"));
    }
    if is(K::Program) && o.record {
        change.push(e(Record, if item.timer_id.is_some() { "ManageRecording" } else { "Record" }, "fiber_manual_record"));
    }
    if items::can_refresh_metadata(item, p) && o.timer.is_none() {
        change.push(e(Refresh, "RefreshMetadata", "refresh"));
    }
    if let (Some(entry), true) = (&o.playlist_entry, item.playlist_item_id.is_some()) {
        change.push(e(RemoveFromPlaylist, "RemoveFromPlaylist", "playlist_remove"));
        if entry.index > 0 {
            change.push(e(MoveToTop, "MoveToTop", "vertical_align_top"));
        }
        if entry.index + 1 < entry.count {
            change.push(e(MoveToBottom, "MoveToBottom", "vertical_align_bottom"));
        }
    }
    if o.collection.is_some() {
        change.push(e(RemoveFromCollection, "RemoveFromCollection", "remove_circle_outline"));
    }
    if !env.tv && o.share && items::can_share(item, p, env.sharing) {
        change.push(e(Share, "Share", "share"));
    }
    if o.album && item.album_id.is_some() && item.media_type != Some(MediaType::Photo) {
        change.push(e(Album, "ViewAlbum", "album"));
    }
    if o.artist && item.album_artists.as_ref().is_some_and(|a| !a.is_empty()) {
        change.push(e(Artist, "ViewAlbumArtist", "person"));
    }
    if item.has_lyrics == Some(true) {
        change.push(e(Lyrics, "ViewLyrics", "lyrics"));
    }

    // A line follows what is done every day. Without any of it there is one group.
    let first = if everyday.is_empty() {
        play.append(&mut player);
        play
    } else {
        play.append(&mut everyday);
        play
    };
    let mut groups = vec![first, player, keep, change];
    groups.retain(|g| !g.is_empty());
    for entry in groups.iter_mut().flatten() {
        let there = env.adds && matches!(entry.action, AddToCollection | AddToPlaylist);
        entry.state = match entry.action.stage(item).filter(|_| !there) {
            Some(stage) => State::Later(stage),
            None if env.offline && !entry.action.works_offline() => State::NeedsServer,
            None => State::Ready,
        };
    }
    groups
}

/// The small menu at the play button of a card (ITEM-114).
pub fn play_menu(item: &BaseItemDto, playing: bool) -> Vec<Entry> {
    let mut menu = match saved_position(item) {
        at @ Some(_) => vec![
            Entry { ticks: at, ..Entry::new(Action::Resume, "ResumeAt", "replay") },
            Entry::new(Action::PlayFromBeginning, "PlayFromBeginning", "play_arrow"),
        ],
        None => vec![Entry::new(Action::Resume, "Play", "play_arrow")],
    };
    if playing {
        menu.push(Entry::new(Action::Queue, "AddToPlayQueue", "playlist_add"));
    }
    menu
}

#[cfg(test)]
mod tests {
    use jellyfin_api::models::{MediaSourceInfo, NameGuidPair, UserItemDataDto};

    use super::Action::*;
    use super::*;

    const MIN: i64 = 600_000_000;

    fn admin() -> UserPolicy {
        UserPolicy { is_administrator: Some(true), enable_content_downloading: Some(true), enable_live_tv_management: Some(true), ..Default::default() }
    }

    fn known(policy: Option<&UserPolicy>) -> Known<'_> {
        Known { policy, hidden: false, may_edit: false, now: DateTime::from_timestamp(1_800_000_000, 0).unwrap() }
    }

    fn menu(item: &BaseItemDto, o: &Options, env: &Env) -> Vec<Vec<Entry>> {
        groups(item, o, env, &known(Some(&admin())))
    }

    fn actions(menu: &[Vec<Entry>]) -> Vec<Vec<Action>> {
        menu.iter().map(|g| g.iter().map(|e| e.action).collect()).collect()
    }

    fn entry(menu: &[Vec<Entry>], action: Action) -> Option<Entry> {
        menu.iter().flatten().find(|e| e.action == action).cloned()
    }

    fn movie() -> BaseItemDto {
        BaseItemDto {
            id: Some("m".into()),
            r#type: Some(K::Movie),
            media_type: Some(MediaType::Video),
            can_delete: Some(true),
            can_download: Some(true),
            media_sources: Some(vec![MediaSourceInfo::default()]),
            ..Default::default()
        }
    }

    fn episode(season: i32, at: i64, played: bool, favorite: bool) -> BaseItemDto {
        BaseItemDto {
            id: Some("e".into()),
            r#type: Some(K::Episode),
            media_type: Some(MediaType::Video),
            series_id: Some("s".into()),
            season_id: Some("s1".into()),
            parent_index_number: Some(season),
            index_number: Some(5),
            run_time_ticks: Some(24 * MIN),
            user_data: Some(UserItemDataDto { playback_position_ticks: Some(at), played: Some(played), is_favorite: Some(favorite), ..Default::default() }),
            ..Default::default()
        }
    }

    fn series() -> BaseItemDto {
        BaseItemDto { id: Some("s".into()), r#type: Some(K::Series), is_folder: Some(true), can_delete: Some(true), ..Default::default() }
    }

    #[test]
    fn a_film_for_an_administrator() {
        let o = Options { from_here: Some(Start::from(movie())), ..Default::default() };
        let m = menu(&movie(), &o, &Env::default());
        assert_eq!(actions(&m), [
            vec![Resume, PlayAllFromHere, MarkPlayed],
            vec![AddToCollection, AddToPlaylist, Download, CopyStream, Delete],
            vec![Edit, EditImages, EditSubtitles, Identify, MoreMediaInfo, Refresh],
        ]);
        assert_eq!(entry(&m, Delete).unwrap().text_key, "DeleteMedia");
    }

    #[test]
    fn what_comes_later_is_listed_as_such() {
        let m = menu(&movie(), &Options::default(), &Env { offline: true, ..Default::default() });
        let of = |a| entry(&m, a).unwrap().state;
        assert_eq!((of(Download), of(Edit), of(AddToPlaylist)), (State::Later(2), State::Later(5), State::Later(5)));
        assert_eq!((of(Resume), of(MarkPlayed), of(Delete), of(Refresh)), (State::Ready, State::Ready, State::NeedsServer, State::NeedsServer));
        assert_eq!(entry(&m, Delete).unwrap().aside(&|k, _| k.into()).as_deref(), Some("NeedsServer"));
        // A program that has the dialog for it says so.
        let adds = |offline| entry(&menu(&movie(), &Options::default(), &Env { adds: true, offline, ..Default::default() }), AddToPlaylist).unwrap().state;
        assert_eq!((adds(false), adds(true)), (State::Ready, State::NeedsServer));
        let program = BaseItemDto { r#type: Some(K::Program), ..Default::default() };
        assert_eq!(entry(&menu(&program, &Options::default(), &Env::default()), Record).unwrap().state, State::Later(4));
    }

    #[test]
    fn marks_and_the_place_decide_what_is_offered() {
        let of = |item: &BaseItemDto, in_resume| actions(&groups(item, &Options { in_resume, ..Default::default() }, &Env::default(), &known(None))).remove(0);
        assert_eq!(of(&episode(1, 0, false, false), false), [Resume, MarkPlayed, MarkEarlier, Favorite, GoToSeries, GoToSeason]);
        assert_eq!(of(&episode(1, 10 * MIN, false, true), true), [Resume, PlayFromBeginning, MarkPlayed, MarkEarlier, Unfavorite, GoToSeries, GoToSeason, RemoveFromResume]);
        // Nothing is before a special.
        assert_eq!(of(&episode(0, 0, true, false), true), [Resume, MarkUnplayed, Favorite, GoToSeries, GoToSeason]);
        // The page of the item has buttons for the rest.
        let page = groups(&episode(1, 0, false, false), &Options::details(None), &Env::default(), &known(None));
        assert_eq!(actions(&page)[0], [MarkEarlier]);
    }

    #[test]
    fn the_time_left_stands_at_the_side() {
        let m = menu(&episode(1, 10 * MIN, false, false), &Options::default(), &Env::default());
        let tr = |k: &str, a: &[&str]| if k == "TimeLeftValue" { format!("{} left", a[0]) } else { k.into() };
        assert_eq!((m[0][0].text_key, m[0][0].aside(&tr).as_deref()), ("ButtonResume", Some("14m left")));
        assert_eq!(m[0][1].aside(&tr), None);
    }

    #[test]
    fn a_hidden_episode_can_be_shown() {
        let env = Env { offline: true, ..Default::default() };
        let m = groups(&episode(1, 0, false, false), &Options::default(), &env, &Known { hidden: true, ..known(None) });
        assert_eq!(entry(&m, Reveal).map(|e| e.state), Some(State::Ready));
    }

    #[test]
    fn a_show_that_is_remembered_can_be_forgotten() {
        let of = |env: Env| entry(&menu(&series(), &Options::details(None), &env), ForgetShow).map(|e| e.state);
        assert_eq!(of(Env::default()), None);
        assert_eq!(of(Env { remembered: true, offline: true, ..Default::default() }), Some(State::Ready), "it is on this computer");
    }

    #[test]
    fn discord_only_while_it_is_on() {
        let of = |discord| {
            let m = menu(&series(), &Options::details(None), &Env { discord, ..Default::default() });
            m.into_iter().flatten().map(|e| e.action).filter(|a| [HideDiscord, ShowDiscord, DownloadAll, AddToCollection].contains(a)).collect::<Vec<_>>()
        };
        assert_eq!(of(None), [AddToCollection, DownloadAll]);
        assert_eq!((of(Some(false)), of(Some(true))), (vec![AddToCollection, DownloadAll, HideDiscord], vec![AddToCollection, DownloadAll, ShowDiscord]));
    }

    #[test]
    fn the_queue_needs_a_player() {
        let of = |playing| actions(&menu(&movie(), &Options::details(None), &Env { playing, ..Default::default() })).remove(0);
        assert_eq!(of(true), [Queue, QueueNext]);
        assert!(!of(false).contains(&Resume) && !of(false).contains(&Queue));
        let kind = |k, media| can_queue(&BaseItemDto { r#type: Some(k), media_type: media, ..Default::default() }, true);
        assert!(kind(K::MusicAlbum, None) && !kind(K::Book, Some(MediaType::Book)));
        let o = Options { stop_playback: true, clear_queue: true, ..Options::details(None) };
        assert_eq!(actions(&menu(&movie(), &o, &Env { playing: true, ..Default::default() }))[0], [StopPlayback, ClearQueue, Queue, QueueNext]);
    }

    #[test]
    fn a_song_for_a_plain_user() {
        let song = BaseItemDto {
            id: Some("s".into()),
            r#type: Some(K::Audio),
            media_type: Some(MediaType::Audio),
            album_id: Some("a".into()),
            album_artists: Some(vec![NameGuidPair { name: Some("X".into()), id: Some("x".into()) }]),
            has_lyrics: Some(true),
            ..Default::default()
        };
        let m = groups(&song, &Options::default(), &Env::default(), &known(None));
        assert_eq!(actions(&m), [vec![Resume, InstantMix], vec![AddToPlaylist], vec![Album, Artist, Lyrics]]);
    }

    #[test]
    fn entries_of_playlists_and_collections() {
        let item = BaseItemDto { playlist_item_id: Some("e1".into()), ..movie() };
        let at = |index| {
            let entry = Some(PlaylistEntry { playlist: "p".into(), index, count: 3 });
            let m = menu(&item, &Options { playlist_entry: entry, collection: Some("c".into()), ..Options::details(None) }, &Env::default());
            m.into_iter().flatten().map(|e| e.action).filter(|a| [RemoveFromPlaylist, MoveToTop, MoveToBottom, RemoveFromCollection, Share].contains(a)).collect::<Vec<_>>()
        };
        assert_eq!(at(0), [RemoveFromPlaylist, MoveToBottom, RemoveFromCollection]);
        assert_eq!(at(1), [RemoveFromPlaylist, MoveToTop, MoveToBottom, RemoveFromCollection]);
        assert_eq!(at(2), [RemoveFromPlaylist, MoveToTop, RemoveFromCollection]);
        let playlist = BaseItemDto { r#type: Some(K::Playlist), ..Default::default() };
        let edit = |may_edit| entry(&groups(&playlist, &Options::default(), &Env::default(), &Known { may_edit, ..known(None) }), EditPlaylist).is_some();
        assert!(edit(true) && !edit(false));
    }

    #[test]
    fn timers_and_recordings() {
        let timer = BaseItemDto { id: Some("t".into()), ..Default::default() };
        let of = |timer_kind| actions(&menu(&timer, &Options { timer: Some(timer_kind), ..Default::default() }, &Env::default()));
        assert_eq!((of(Timer::One), of(Timer::Series)), (vec![vec![CancelTimer]], vec![vec![CancelSeriesTimer]]));
        let running = BaseItemDto { r#type: Some(K::Recording), status: Some("InProgress".into()), ..movie() };
        assert!(entry(&menu(&running, &Options::default(), &Env::default()), CancelTimer).is_some());
    }

    #[test]
    fn a_whole_series() {
        let m = menu(&series(), &Options::default(), &Env::default());
        assert_eq!(entry(&m, Delete).unwrap().text_key, "DeleteSeries");
        assert!(entry(&m, DownloadAll).is_some() && entry(&m, Shuffle).is_some() && entry(&m, Download).is_none());
    }

    #[test]
    fn the_menu_of_the_play_button() {
        let of = |at, playing| play_menu(&episode(1, at, false, false), playing);
        assert_eq!(of(0, false).iter().map(|e| e.action).collect::<Vec<_>>(), [Resume]);
        let m = of(10 * MIN, true);
        assert_eq!(m.iter().map(|e| e.action).collect::<Vec<_>>(), [Resume, PlayFromBeginning, Queue]);
        let tr = |_: &str, a: &[&str]| format!("Resume from {}", a[0]);
        assert_eq!((m[0].text(&tr, "en-us"), m[0].aside(&tr)), ("Resume from 10:00".into(), None));
    }

    #[test]
    fn english_texts_without_capitals() {
        let of = |text| sentence_case(text, "en-US");
        assert_eq!((of("Copy Stream URL"), of("Delete Episode"), of("Add to SyncPlay")), ("Copy stream URL".into(), "Delete episode".into(), "Add to SyncPlay".into()));
        assert_eq!((of("Don't show on Discord"), sentence_case("Medien Löschen", "de")), ("Don't show on Discord".into(), "Medien Löschen".into()));
    }
}
