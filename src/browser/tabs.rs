//! Browser tab constants.
//!
//! Tab strip disk persistence was intentionally removed: restored URL-level
//! history cannot faithfully reconstruct CEF's navigation stack (no scroll/
//! form/JS/BFCache state, and JS history semantics are ambiguous). Until the
//! engine can persist/restore native history, tabs start fresh each run.

/// Runtime cap on open tabs (degenerate guard; WebViews are heavyweight).
pub const MAX_SAVED_TABS: usize = 25;
