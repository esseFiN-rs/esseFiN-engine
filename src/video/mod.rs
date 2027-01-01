//! The player: one queue, mpv, and what the server hears and gives.

pub mod audio_delay;
pub mod bitrate;
pub mod core;
pub mod device_profile;
pub mod experimental;
pub mod language;
mod listen;
pub mod manager;
pub mod memories;
pub mod normalization;
pub mod own_subtitles;
pub mod play_settings;
pub mod player;
pub mod queue;
pub mod reporting;
pub mod segments;
pub mod show_memory;
#[cfg(test)]
mod stage;
pub mod still_watching;
pub mod stream;
mod subtitle_match;
pub mod subtitle_offset;
pub mod subtitle_look;
pub mod subtitle_style;
pub mod together;
pub mod track_rules;
pub mod trailers;
pub mod trickplay;
pub mod up_next;
pub mod user_mpv;
pub mod world;

pub use manager::QUIET_SECS;
