//! The engine of esseFiN: everything that needs no window.
//!
//! Each service has a handle that can be cloned and sent, a snapshot of what is true now that can
//! be watched, and events for what happens once. None of them knows which toolkit draws it.

/// Jellyfin's own interface: what it sends, and the client that asks for it.
pub use jellyfin_api as api;
/// The rules of playback, texts and problems, free of any server.
pub use media_rules as rules;

pub mod dictionaries;
pub use japanese;
pub mod jellyfin;
pub mod preferences;
pub mod program;
pub mod runtime;
pub mod settings;
pub mod text;
pub mod updates;
pub mod video;
