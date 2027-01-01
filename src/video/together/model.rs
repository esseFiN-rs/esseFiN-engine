//! What the server says to a group (its SyncPlay), in our words.

use chrono::{DateTime, SecondsFormat, Utc};
use jellyfin_api::models::SyncPlayUserAccessType;
use serde_json::Value;

const TICKS: i64 = 10_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub state: GroupState,
    /// Names, one for each player: somebody with two is there twice.
    pub people: Vec<String>,
    /// By the server's clock, as every time here.
    pub updated_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum GroupState {
    #[default]
    Idle,
    Waiting,
    Paused,
    Playing,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub item: String,
    /// Its own in the queue: one item may be there twice.
    pub id: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Queue {
    pub entries: Vec<Entry>,
    /// None: nothing of it plays.
    pub at: Option<usize>,
    pub start_ms: i64,
    pub updated_ms: i64,
    /// Somebody started something else, not only the next one.
    pub new: bool,
}

impl Queue {
    pub fn current(&self) -> Option<&Entry> {
        self.entries.get(self.at?)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandKind {
    Play,
    Pause,
    Stop,
    Seek,
}

/// What everybody does at one moment.
#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    pub kind: CommandKind,
    pub at_ms: i64,
    pub position_ms: i64,
    /// For this entry of the queue.
    pub entry: String,
    pub sent_ms: i64,
}

impl Command {
    /// The same one, maybe sent again: then the server gives it a new time of sending.
    pub fn is_same(&self, other: &Self) -> bool {
        (self.kind, self.at_ms, self.position_ms, &self.entry) == (other.kind, other.at_ms, other.position_ms, &other.entry)
    }
}

/// What this account may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Access {
    #[default]
    None,
    Join,
    CreateAndJoin,
}

impl From<Option<&SyncPlayUserAccessType>> for Access {
    fn from(given: Option<&SyncPlayUserAccessType>) -> Self {
        match given {
            Some(SyncPlayUserAccessType::CreateAndJoinGroups) => Self::CreateAndJoin,
            Some(SyncPlayUserAccessType::JoinGroups) => Self::Join,
            _ => Self::None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Joined(Group),
    Left,
    /// The server does not have this player in a group.
    NotInGroup,
    GroupGone,
    /// Somebody may not see something in the group's queue.
    NoAccess,
    PersonJoined(String),
    PersonLeft(String),
    State(GroupState),
    Queue(Queue),
    Command(Command),
}

/// Ids come with and without dashes.
pub fn plain(id: &str) -> String {
    id.replace('-', "").to_ascii_lowercase()
}

/// A time as the server writes it, in ms since 1970.
pub fn ms(time: &str) -> Option<i64> {
    let zoned = DateTime::parse_from_rfc3339(time).map(|t| t.timestamp_millis());
    // (Without a zone it is the server's own way of writing UTC.)
    zoned.or_else(|_| time.parse::<chrono::NaiveDateTime>().map(|t| t.and_utc().timestamp_millis())).ok()
}

pub fn time(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms).unwrap_or_default().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn ticks(ms: i64) -> i64 {
    ms * TICKS
}

fn text(v: &Value, key: &str) -> Option<String> {
    v[key].as_str().map(str::to_owned)
}

fn state(name: Option<&str>) -> Option<GroupState> {
    Some(match name? {
        "Idle" => GroupState::Idle,
        "Waiting" => GroupState::Waiting,
        "Paused" => GroupState::Paused,
        "Playing" => GroupState::Playing,
        _ => return None,
    })
}

impl Group {
    pub fn of(v: &Value) -> Option<Self> {
        Some(Self {
            id: plain(v["GroupId"].as_str()?),
            name: text(v, "GroupName").unwrap_or_default(),
            state: state(v["State"].as_str()).unwrap_or_default(),
            people: v["Participants"].as_array().into_iter().flatten().filter_map(|n| n.as_str().map(str::to_owned)).collect(),
            updated_ms: v["LastUpdatedAt"].as_str().and_then(ms).unwrap_or(0),
        })
    }
}

fn queue(v: &Value) -> Option<Queue> {
    let entries: Vec<Entry> = v["Playlist"]
        .as_array()?
        .iter()
        .filter_map(|e| Some(Entry { item: plain(e["ItemId"].as_str()?), id: plain(e["PlaylistItemId"].as_str()?) }))
        .collect();
    let at = v["PlayingItemIndex"].as_i64().and_then(|n| usize::try_from(n).ok()).filter(|n| *n < entries.len());
    Some(Queue {
        entries,
        at,
        start_ms: v["StartPositionTicks"].as_i64().unwrap_or(0) / TICKS,
        updated_ms: ms(v["LastUpdate"].as_str()?)?,
        new: v["Reason"] == "NewPlaylist",
    })
}

fn command(v: &Value) -> Option<Command> {
    let kind = match v["Command"].as_str()? {
        "Unpause" => CommandKind::Play,
        "Pause" => CommandKind::Pause,
        "Stop" => CommandKind::Stop,
        "Seek" => CommandKind::Seek,
        _ => return None,
    };
    Some(Command {
        kind,
        at_ms: ms(v["When"].as_str()?)?,
        position_ms: v["PositionTicks"].as_i64().unwrap_or(0) / TICKS,
        entry: plain(v["PlaylistItemId"].as_str().unwrap_or_default()),
        sent_ms: ms(v["EmittedAt"].as_str()?)?,
    })
}

impl Event {
    /// What a message of the web socket says to a group. None: it is about something else.
    pub fn of(message: &Value) -> Option<Self> {
        let data = &message["Data"];
        match message["MessageType"].as_str()? {
            "SyncPlayCommand" => command(data).map(Self::Command),
            "SyncPlayGroupUpdate" => {
                let (inner, name) = (&data["Data"], || data["Data"].as_str().unwrap_or_default().to_owned());
                Some(match data["Type"].as_str()? {
                    "GroupJoined" => Self::Joined(Group::of(inner)?),
                    "GroupLeft" => Self::Left,
                    "NotInGroup" => Self::NotInGroup,
                    "GroupDoesNotExist" => Self::GroupGone,
                    "LibraryAccessDenied" => Self::NoAccess,
                    "UserJoined" => Self::PersonJoined(name()),
                    "UserLeft" => Self::PersonLeft(name()),
                    "StateUpdate" => Self::State(state(inner["State"].as_str())?),
                    "PlayQueue" => Self::Queue(queue(inner)?),
                    _ => return None,
                })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use jellyfin_api::models::{GroupStateType, GroupUpdateType, SendCommandType};
    use serde_json::json;

    use super::*;

    /// 2026-12-30T18:00:00.250Z.
    const AT: i64 = 1_798_653_600_250;
    const ENTRY: &str = "00000000-0000-0000-0000-0000000000bb";

    fn update(kind: &str, data: Value) -> Option<Event> {
        Event::of(&json!({ "MessageType": "SyncPlayGroupUpdate", "Data": { "GroupId": ENTRY, "Type": kind, "Data": data } }))
    }

    fn sent(name: &str) -> Option<Event> {
        Event::of(&json!({ "MessageType": "SyncPlayCommand", "Data": {
            "GroupId": ENTRY, "PlaylistItemId": ENTRY, "When": "2026-12-30T18:00:00.2500000Z", "PositionTicks": 50_000_000,
            "Command": name, "EmittedAt": "2026-12-30T18:00:00.0000000Z",
        } }))
    }

    fn group() -> Value {
        json!({ "GroupId": "00000000-0000-0000-0000-0000000000AA", "GroupName": "Movie night", "State": "Playing",
            "Participants": ["Ann", "Sam"], "LastUpdatedAt": "2026-12-30T18:00:00.2500000Z" })
    }

    fn list(reason: &str, at: i64) -> Value {
        json!({ "Reason": reason, "LastUpdate": "2026-12-30T18:00:00.2500000Z", "Playlist": [{ "ItemId": "CC", "PlaylistItemId": ENTRY }],
            "PlayingItemIndex": at, "StartPositionTicks": 50_000_000, "IsPlaying": true, "ShuffleMode": "Sorted", "RepeatMode": "RepeatNone" })
    }

    #[test]
    fn a_command_has_its_moment_place_and_entry() {
        let expected = Command { kind: CommandKind::Play, at_ms: AT, position_ms: 5_000, entry: plain(ENTRY), sent_ms: AT - 250 };
        assert_eq!(sent("Unpause"), Some(Event::Command(expected)));
        // All the server knows.
        assert!(SendCommandType::ALL.iter().all(|kind| sent(kind.as_str()).is_some()));
    }

    #[test]
    fn every_update_of_a_group_is_understood() {
        for kind in GroupUpdateType::ALL {
            let data = match kind {
                GroupUpdateType::GroupJoined => group(),
                GroupUpdateType::StateUpdate => json!({ "State": "Waiting", "Reason": "Buffer" }),
                GroupUpdateType::PlayQueue => list("NewPlaylist", 0),
                _ => json!("Ann"),
            };
            assert!(update(kind.as_str(), data).is_some(), "{kind:?}");
        }
        for s in GroupStateType::ALL {
            assert!(state(Some(s.as_str())).is_some(), "{s:?}");
        }
    }

    #[test]
    fn joining_tells_the_group() {
        let expected = Group { id: format!("{:032x}", 0xaa), name: "Movie night".into(), state: GroupState::Playing, people: vec!["Ann".into(), "Sam".into()], updated_ms: AT };
        assert_eq!(update("GroupJoined", group()), Some(Event::Joined(expected)));
        assert_eq!(update("UserLeft", json!("Ann")), Some(Event::PersonLeft("Ann".into())));
    }

    #[test]
    fn a_queue_says_what_plays_and_whether_it_is_new() {
        let expected = Queue { entries: vec![Entry { item: "cc".into(), id: plain(ENTRY) }], at: Some(0), start_ms: 5_000, updated_ms: AT, new: true };
        assert_eq!(update("PlayQueue", list("NewPlaylist", 0)), Some(Event::Queue(expected.clone())));
        // After the last one nothing plays.
        assert_eq!(update("PlayQueue", list("NextItem", -1)), Some(Event::Queue(Queue { new: false, at: None, ..expected })));
    }

    #[test]
    fn times_go_there_and_back() {
        assert_eq!(ms(&time(AT)), Some(AT));
        assert_eq!((ms("2026-12-30T18:00:00.25"), ms("2026-12-30T19:00:00.25+01:00"), ms("soon")), (Some(AT), Some(AT), None));
    }
}
