//! Search (SHELL-102…SHELL-112, KUR-022, KUR-023): what is asked for a text, and how the answers
//! are put together.

pub mod plan;
pub mod recent;
pub mod service;

pub use plan::{Group, Scope};
pub use service::{Search, SearchState, Timing, with_key};
