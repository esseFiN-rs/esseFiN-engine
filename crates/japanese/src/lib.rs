//! Japanese subtitles without a window: how kanji are read, which lines of a file are spoken, and
//! where each line and its readings go. Whoever draws them measures the text ([`layout::Measure`]).

pub mod counters;
pub mod cues;
pub mod furigana;
pub mod layout;
pub mod normalize;
pub mod shown;
pub mod style;
pub mod tokenize;

pub use furigana::{Annotated, GivenRuby, Ruby, RubySource, Token, annotate, furigana, strip_given_ruby};
pub use tokenize::{Analyzer, Kind, Morpheme, Reader};
