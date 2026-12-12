//! Cleanup on termination. Windows has no SIGTERM; a console close or a
//! `taskkill` without `/F` ends a GUI process through its windows, which nsh
//! routes to the app's quit listeners. Nothing to install in this spike.

/// Accepted and dropped; noted once in the debug log.
pub fn on_terminate(cleanup: impl FnOnce() + Send + 'static) {
    drop(cleanup);
    crate::debug_log::event("app.sigterm_unavailable", serde_json::json!({ "platform": "windows" }));
}
