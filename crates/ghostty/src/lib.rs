//! Vendored from OpenCode (Rune) `crates/terminal` at 9fca9b0 (MIT, see LICENSE), with the server
//! connection removed and a local PTY added (`local.rs`).
//!
//! Native Ghostty terminal core (`libghostty-vt` `v1.4.0`) and off-main-thread PTY session
//! worker for OpenCode (Rune).

// C-FFI wrapper for `libghostty-vt.a`.
#![allow(unsafe_code)]

pub mod core;
pub mod draw;
pub mod ffi;
mod ffi_fns;
mod find;
mod grapheme;
mod inbox;
mod input;
mod marks;
pub mod local;
mod publish;
pub mod pty;
mod render_extract;
mod selection;
pub mod theme;
pub mod types;

pub use core::VtCore;
pub use ffi::GhosttyKey;
pub use grapheme::Grapheme;
pub use marks::CommandMark;
pub use pty::{
    MAX_PERSIST_SCROLLBACK, PersistedTerminal, RestoreState, SessionPersistHandle, SessionStatus,
    TerminalConfig, TerminalSession,
};
pub use theme::{Rgb, TerminalTheme};
pub use types::{
    BgSpan, CellFlags, CursorShape, CursorSnapshot, FindHit, FindView, GridPoint, KeyAction, KeyInput, MouseBtn,
    MouseInput, MouseKind, RenderedCell, ScrollOp, ScrollbarSnapshot, SelectionOp, TerminalRow,
    TerminalSnapshot, UnderlineKind, VtEvent,
};

