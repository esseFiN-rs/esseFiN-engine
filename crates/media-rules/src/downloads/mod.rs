//! Several download folders: which one takes a download, how room is made, and how a file is moved
//! without ever being lost. File work goes through [`moving::Files`]; [`disk`] is the real one.

pub mod choose;
pub mod disk;
pub mod folders;
pub mod found;
pub mod hours;
pub mod moving;
pub mod names;
pub mod own;
pub mod room;
pub mod second;
pub mod space;
pub mod tidy;
