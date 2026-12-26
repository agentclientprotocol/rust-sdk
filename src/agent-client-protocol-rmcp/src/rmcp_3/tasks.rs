//! Gives rmcp a place to spawn its tasks.

use std::future::Future;

/// Drives `work`, which may spawn rmcp tasks.
///
/// rmcp spawns on the caller's Tokio runtime.
#[cfg(not(all(
    target_family = "wasm",
    target_os = "unknown",
    not(target_feature = "atomics")
)))]
pub(super) fn with_rmcp_tasks<F: Future>(work: F) -> F {
    work
}

/// Drives `work`, which may spawn rmcp tasks, and those tasks.
///
/// On this target `Cargo.toml` enables rmcp's `local` feature, so rmcp spawns
/// with `tokio::task::spawn_local`. That panics outside a `LocalSet`. The
/// executor of a browser does not provide one, so each server brings its own.
/// Tasks that are still running when `work` completes are dropped.
#[cfg(all(
    target_family = "wasm",
    target_os = "unknown",
    not(target_feature = "atomics")
))]
pub(super) async fn with_rmcp_tasks<F: Future>(work: F) -> F::Output {
    tokio::task::LocalSet::new().run_until(work).await
}
