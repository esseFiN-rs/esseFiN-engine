//! Subtitle files without a window: what they are, what they say, and when their lines are said.
//!
//! - `names`: season, episode, group and language from a file name; which file goes with an episode.
//! - `open`: files and archives to UTF-8 text.
//! - `lines`: the lines of a file, and in which language they are.
//! - `voice`, `align`: where somebody speaks, and how far the lines are off.
//! - `retime`: the same file with other times.

pub mod align;
pub mod lines;
pub mod names;
pub mod open;
pub mod retime;
pub mod voice;
