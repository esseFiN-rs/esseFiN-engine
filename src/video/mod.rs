//! The player: one queue, mpv, and what the server hears and gives.

pub mod bitrate;
pub mod core;
pub mod device_profile;
pub mod experimental;
pub mod language;
pub mod normalization;
pub mod queue;
pub mod reporting;
pub mod segments;
#[cfg(test)]
mod stage;
pub mod still_watching;
pub mod stream;
pub mod subtitle_style;
pub mod track_rules;
pub mod trailers;
pub mod trickplay;
pub mod up_next;

/// Played this long without anybody at the controls, nothing new starts by itself.
pub const QUIET_SECS: f64 = 300.0;
