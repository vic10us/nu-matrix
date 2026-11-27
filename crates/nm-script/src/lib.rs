//! Text command language.

pub mod exec;
pub mod lex;
pub mod parse;

pub use exec::{Interpreter, Outcome};
