//! Clipboard synchronization.
//!
//! The actual sync engine lives in [`crate::session`] (see
//! `run_clipboard_watch_loop` / `handle_clipboard_envelope`), multiplexed
//! onto the same connection as the input relay via `session::run_session`.
//! This module is kept only as a documented entry point for anyone
//! looking for "the clipboard code" -- there's nothing to import from it.
