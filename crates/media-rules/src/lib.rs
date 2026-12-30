//! Kurara's rules that need no window, no app context and no network, so that their tests run in
//! seconds.
//!
//! Every module of the plan (docs/superpowers/plans/2026-12-26-releases-2.3-2.4.md, "Shared
//! contracts") is listed here from the start; an empty file is filled by the package named beside it.

pub mod count; // B3
pub mod discord;
pub mod downloads; // folders, room and moving (docs/superpowers/specs/2026-12-27-download-folders.md)
pub mod find; // B1
pub mod frame; // A9
pub mod geometry; // B6
pub mod hdr; // A2
pub mod health; // the playback info panel
pub mod ids;
pub mod pictures; // B5
pub mod play; // A1
pub mod problem; // A11
pub mod retry; // A4
pub mod saves; // A10
pub mod show;
pub mod sleep; // A4
pub mod slide; // A3
pub mod spoilers; // B7
pub mod store;
pub mod tracks;
pub mod volume; // A3
