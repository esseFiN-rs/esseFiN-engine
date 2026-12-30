//! The Discord status (docs/superpowers/specs/2026-12-27-discord-status.md): what may be said about
//! what plays, how it is worded, and how often. Nothing here opens a connection.
//!
//! The way of a film to a card: [`facts`] says what is known about it, and has no place for a server,
//! a user, a path or an id; [`settings`] takes out what the user does not want to show; [`activity`]
//! makes the texts of what is left and looks over the finished message once more.

pub mod activity;
pub mod address;
pub mod facts;
pub mod flow;
pub mod id;
pub mod pace;
pub mod pattern;
pub mod settings;

pub use activity::{Activity, Silent, build, decide};
pub use address::PublicAddress;
pub use facts::{Facts, Kind, Level};
pub use flow::{Flow, Plan, Seen, Want};
pub use settings::{Look, People, Person};
