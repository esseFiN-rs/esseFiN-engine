//! The home page: which rows it has, and a service that keeps them.

pub(super) mod copy;
pub mod sections;
mod service;

pub use service::{Home, HomeState, Spotlight, Timing};
