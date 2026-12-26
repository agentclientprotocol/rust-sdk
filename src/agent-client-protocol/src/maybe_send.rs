//! Thread-safety bounds that apply only where futures can move between threads.
//!
//! Handlers, transports, tools and the futures the SDK drives are bounded by
//! [`MaybeSend`] and [`MaybeSync`] instead of `Send` and `Sync`. On most targets
//! those names *are* `Send` and `Sync`. On `wasm32-unknown-unknown` without
//! threads they are traits that every type implements, because the values a
//! browser gives an application, such as `wasm_bindgen::JsValue`, are `!Send`.
//!
//! WASI keeps the real bounds. So does WebAssembly with threads, which is built
//! with the `atomics` target feature. Only nightly Rust sets that `cfg`, but
//! threads need nightly Rust anyway, to rebuild the standard library.
//!
//! When adding a bound, use these names for anything that can own application
//! state, and `Send` or `Sync` for messages and marker types. A trait object
//! cannot name [`MaybeSend`], because it is not an auto trait on every target.
//! Use [`dyn_maybe_send!`] or [`dyn_maybe_send_sync!`] there.
//!
//! `agent-client-protocol-rmcp/Cargo.toml` repeats the `cfg` below.

#[cfg(not(all(
    target_family = "wasm",
    target_os = "unknown",
    not(target_feature = "atomics")
)))]
mod imp {
    // These re-export the auto traits themselves, not traits that imply them,
    // so signatures on these targets are the same as if they named `Send`.
    #[doc(no_inline)]
    pub use core::marker::{Send as MaybeSend, Sync as MaybeSync};
    // Re-export BoxFuture for implementing SDK traits that return boxed futures.
    pub use futures::future::BoxFuture;

    macro_rules! dyn_maybe_send {
        ($($bound:tt)+) => { dyn $($bound)+ + Send };
    }
    macro_rules! dyn_maybe_send_sync {
        ($($bound:tt)+) => { dyn $($bound)+ + Send + Sync };
    }
    pub(crate) use {dyn_maybe_send, dyn_maybe_send_sync};
}

#[cfg(all(
    target_family = "wasm",
    target_os = "unknown",
    not(target_feature = "atomics")
))]
mod imp {
    /// `Send` where futures can move between threads. Every type implements it
    /// on this target, which has one thread.
    ///
    /// Use it in code that is generic over SDK handlers or transports and also
    /// builds for other targets, where this name is `Send` itself.
    pub trait MaybeSend {}
    impl<T: ?Sized> MaybeSend for T {}

    /// `Sync` where values can be shared between threads. Every type
    /// implements it on this target, which has one thread.
    ///
    /// Use it in code that is generic over SDK handlers or transports and also
    /// builds for other targets, where this name is `Sync` itself.
    pub trait MaybeSync {}
    impl<T: ?Sized> MaybeSync for T {}

    /// The boxed future of SDK traits. It is not `Send` on this target, which
    /// has one thread. On other targets it is `futures::future::BoxFuture`.
    pub type BoxFuture<'a, T> = futures::future::LocalBoxFuture<'a, T>;

    macro_rules! dyn_maybe_send {
        ($($bound:tt)+) => { dyn $($bound)+ };
    }
    macro_rules! dyn_maybe_send_sync {
        ($($bound:tt)+) => { dyn $($bound)+ };
    }
    pub(crate) use {dyn_maybe_send, dyn_maybe_send_sync};
}

pub use imp::{BoxFuture, MaybeSend, MaybeSync};
pub(crate) use imp::{dyn_maybe_send, dyn_maybe_send_sync};

/// Boxes a future as this target's [`BoxFuture`].
///
/// Replaces `futures::FutureExt::boxed`, which requires `Send` on every target.
pub(crate) trait BoxMaybeSend: Future + Sized {
    fn boxed_maybe_send<'a>(self) -> BoxFuture<'a, Self::Output>
    where
        Self: MaybeSend + 'a,
    {
        Box::pin(self)
    }
}

impl<F: Future> BoxMaybeSend for F {}
