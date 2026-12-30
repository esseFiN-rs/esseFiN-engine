//! Libraries and lists: [`Library`] is the service, the other modules are its rules (what is
//! asked for, how it is sorted, filtered and shown).

pub(crate) mod changes;
pub mod drawn;
pub mod filters;
pub mod items;
pub mod jump;
pub mod list_page;
pub mod list_rows;
mod load;
pub mod menus;
pub mod multiselect;
mod place;
pub mod presentation;
pub mod query;
mod request;
pub mod sections;
pub mod service;
pub mod settings;
pub mod sort;
pub mod toolbar;
pub mod views;

pub use service::Library;
