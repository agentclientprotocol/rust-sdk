//! Thread-safety bounds that depend on the target.
//!
//! A value that JavaScript gives to an application, such as
//! `wasm_bindgen::JsValue`, is not `Send`. Browser code still has to use these
//! values in handlers and transports, so this module lifts the `Send` and `Sync`
//! bounds on `wasm32-unknown-unknown`. The bounds remain when that target has
//! threads, which the `atomics` target feature shows, and on WASI.
//!
//! Use [`MaybeSend`] and [`MaybeSync`] to bound anything that can own application
//! state. Keep `Send` and `Sync` for messages and marker types. In a trait object,
//! use [`dyn_maybe_send!`] or [`dyn_maybe_send_sync!`], because `dyn` accepts only
//! auto traits as extra bounds.
//!
//! `agent-client-protocol-rmcp` repeats the `cfg` below in its `Cargo.toml`.

#[cfg(not(all(
    target_family = "wasm",
    target_os = "unknown",
    not(target_feature = "atomics")
)))]
mod imp {
    pub use core::marker::{Send as MaybeSend, Sync as MaybeSync};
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
    /// Every type implements this trait on the current target.
    pub trait MaybeSend {}
    impl<T: ?Sized> MaybeSend for T {}

    /// Every type implements this trait on the current target.
    pub trait MaybeSync {}
    impl<T: ?Sized> MaybeSync for T {}

    /// The future does not have to be `Send` on the current target.
    pub type BoxFuture<'a, T> = futures::future::LocalBoxFuture<'a, T>;

    macro_rules! dyn_maybe_send {
        ($($bound:tt)+) => { dyn $($bound)+ };
    }
    macro_rules! dyn_maybe_send_sync {
        ($($bound:tt)+) => { dyn $($bound)+ };
    }
    pub(crate) use {dyn_maybe_send, dyn_maybe_send_sync};
}

pub(crate) use imp::{dyn_maybe_send, dyn_maybe_send_sync};

/// [`Send`], except in single-threaded browser WebAssembly.
///
/// On single-threaded `wasm32-unknown-unknown`, every type implements this trait.
/// On every other target, this is the standard [`Send`] trait under another name.
///
/// Use it in code that accepts handlers, transports, or futures and that also
/// builds for the browser:
///
/// ```
/// use agent_client_protocol::{Client, ConnectionTo, MaybeSend, Result};
///
/// /// Runs `task` in the background and reports when it finishes.
/// fn spawn_and_report(
///     connection: &ConnectionTo<Client>,
///     task: impl Future<Output = Result<()>> + MaybeSend + 'static,
/// ) -> Result<()> {
///     connection.spawn(async move {
///         let result = task.await;
///         println!("task finished: {result:?}");
///         result
///     })
/// }
/// ```
pub use imp::MaybeSend;

/// [`Sync`], except in single-threaded browser WebAssembly.
///
/// On single-threaded `wasm32-unknown-unknown`, every type implements this trait.
/// On every other target, this is the standard [`Sync`] trait under another name.
///
/// See [`MaybeSend`] for when to use it.
pub use imp::MaybeSync;

/// The boxed future that SDK traits return.
///
/// The future must be [`MaybeSend`]. On single-threaded `wasm32-unknown-unknown`,
/// this is [`LocalBoxFuture`](futures::future::LocalBoxFuture). On every other
/// target, it is [`futures::future::BoxFuture`].
pub use imp::BoxFuture;
