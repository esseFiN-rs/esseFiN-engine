//! The page of one item (04-item-details.md): what its header says, what can be played with which
//! tracks, and everything listed below. Texts are made from the item when they are drawn, so that
//! a change of the language needs no request.

pub mod header;
pub mod lines;
pub mod overview;
pub mod pictures;
pub mod play;
pub mod rules;
pub mod sections;
pub mod service;
pub mod state;
pub mod tracks;

pub use service::{Details, DetailsEvent, Timing};
pub use state::{DetailsState, SeasonChoice, SeasonPicker};
