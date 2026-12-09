//! A VT/xterm terminal emulator without I/O: the parser, the primary and
//! alternate screens with a scrollback of stable line ids, selection,
//! search, and the key, mouse and paste encoders. axross-android-buddy's
//! shell draws it (docs/SHELL.md, section 2).
//!
//! A program's output can neither read nor set this computer's clipboard
//! (no OSC 52) nor make the terminal answer with its title or colours:
//! those sequences are read and dropped.

#![forbid(unsafe_code)]

pub mod color;
pub mod grid;
pub mod input;
mod parser;
pub mod search;
pub mod selection;
pub mod term;
#[cfg(test)]
mod term_tests;

pub use color::{Color, xterm_256};
pub use grid::{Attrs, Cell, Row};
pub use search::{MAX_QUERY, Match, Query, Searcher, Step};
pub use selection::{Point, SelKind};
pub use term::{CursorStyle, Modes, MouseEncoding, MouseMode, Term};
