//! Utilities for connecting to ACP agents and proxies.
//!
//! This module provides [`AcpAgent`], a convenient component for launching an
//! ACP agent subprocess from an [`AcpAgentConfig`], command string, or JSON
//! configuration.

use std::collections::{BTreeMap, VecDeque};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use async_process::Child;
use serde::{Deserialize, Serialize};
use std::pin::pin;

use crate::{Client, Conductor, LineDirection, Role, line_direction::DebugCallback};

const STDERR_CAPTURE_LIMIT: usize = 64 * 1024;
const STDERR_READ_BUFFER_SIZE: usize = 8 * 1024;
const STDERR_LINE_TRUNCATION_MARKER: &str = "… [stderr line truncated]";
/// How long shutdown waits for the agent to react on its own: to exit after
/// its stdin has been closed, to drain stderr, or to finish pending writes.
const SHUTDOWN_GRACE_PERIOD: Duration = Duration::from_secs(1);
/// How long an agent that ignored stdin EOF gets to exit after `SIGTERM`
/// before its process group is sent `SIGKILL`.
///
/// Two seconds is enough for a well-behaved process (including Node and
/// Python runtimes behind `npx`/`uvx`) to run its signal handlers, flush logs,
/// and exit, while keeping the worst-case shutdown of a non-cooperative agent
/// to about three seconds in total, below what an interactive client would
/// notice as a hang.
#[cfg(unix)]
const TERMINATE_GRACE_PERIOD: Duration = Duration::from_secs(2);

/// Held while an agent process starts, so that agents start one at a time.
///
/// On macOS, the standard library creates a pipe first and marks it
/// close-on-exec in a second step. A process started between the two steps
/// inherits the pipe. If that pipe is another agent's stdin, the agent cannot
/// see its stdin close until the process exits.
static SPAWN_LOCK: Mutex<()> = Mutex::new(());

/// Bounds for the graceful shutdown of a spawned agent process.
///
/// This is crate-private so tests can shorten the waits without growing the
/// public API.
#[derive(Clone, Copy, Debug)]
struct ShutdownTimeouts {
    /// How long to wait for the agent to exit after its stdin is closed.
    exit: Duration,
    /// How long to wait for the agent to exit after `SIGTERM`.
    #[cfg(unix)]
    terminate: Duration,
}

impl Default for ShutdownTimeouts {
    fn default() -> Self {
        Self {
            exit: SHUTDOWN_GRACE_PERIOD,
            #[cfg(unix)]
            terminate: TERMINATE_GRACE_PERIOD,
        }
    }
}

/// Configuration for launching an ACP agent subprocess.
///
/// This is local SDK configuration, not an ACP wire-protocol type. It contains
/// only the values used to launch the child process.
///
/// This non-exhaustive type is constructed with [`Self::new`] and customized
/// with its fluent methods. A command is required, so there is no `Default`
/// configuration. Its JSON representation is unchanged by non-exhaustiveness.
///
/// ```
/// use agent_client_protocol::{AcpAgent, AcpAgentConfig};
///
/// let agent = AcpAgent::new(
///     AcpAgentConfig::new("python")
///         .arg("agent.py")
///         .env("RUST_LOG", "debug"),
/// );
/// ```
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[non_exhaustive]
pub struct AcpAgentConfig {
    command: PathBuf,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    env: BTreeMap<String, String>,
}

impl AcpAgentConfig {
    /// Create a configuration for the given executable or command name.
    #[must_use]
    pub fn new(command: impl Into<PathBuf>) -> Self {
        Self {
            command: command.into(),
            args: Vec::new(),
            env: BTreeMap::new(),
        }
    }

    /// Append one command-line argument.
    #[must_use]
    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Append command-line arguments.
    #[must_use]
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Set one environment variable for the child process.
    #[must_use]
    pub fn env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(name.into(), value.into());
        self
    }

    /// Set environment variables for the child process.
    #[must_use]
    pub fn envs<I, K, V>(mut self, env: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        self.env.extend(
            env.into_iter()
                .map(|(name, value)| (name.into(), value.into())),
        );
        self
    }

    /// The executable path or command name.
    #[must_use]
    pub fn command(&self) -> &Path {
        &self.command
    }

    /// Command-line arguments passed to the executable.
    #[must_use]
    pub fn arguments(&self) -> &[String] {
        &self.args
    }

    /// Environment variables set for the child process.
    #[must_use]
    pub fn environment(&self) -> &BTreeMap<String, String> {
        &self.env
    }
}

/// A component representing an external ACP agent running in a separate process.
///
/// `AcpAgent` implements the [`ConnectTo`](`crate::ConnectTo`) trait for spawning and communicating with
/// external agents or proxies via stdio. It handles process spawning, stream setup, and
/// byte stream serialization automatically. This is the primary way to connect to agents
/// that run as separate executables.
///
/// The launch configuration is independent from ACP wire-schema types and can
/// be parsed from command-line strings or JSON configurations.
/// # Shutdown
///
/// When the protocol connection finishes cleanly (a `connect_with` foreground returns, or the
/// agent closes its stdout), `AcpAgent` drains pending output, closes the agent's stdin, and waits
/// briefly (one second) for the agent to exit on its own, as the ACP stdio transport
/// specifies. A nonzero exit observed during that wait is reported as an error. If the agent
/// is still running afterwards, it is terminated:
///
/// - On Unix, the spawned process group (which includes agents started through wrapper commands
///   such as `npx` and `uvx`) is sent `SIGTERM`, then `SIGKILL` if it has not exited within two
///   more seconds. Because the SDK requested this termination, the resulting exit status is not
///   reported as an error.
/// - On Windows, the process is killed.
///
/// Dropping an active connection (cancellation) cannot wait, so it kills the process
/// immediately; on Unix it sends `SIGKILL` to the whole process group.
///
/// A failed write or a request that ends the connection on stdout EOF also gives
/// the agent one second to exit. A nonzero exit takes precedence over that error.
/// A successful exit or an expired wait preserves the original error.
///
/// If reading the agent's stdout fails, for example because a line exceeds the
/// [size limit](Self::with_max_line_size), `AcpAgent` kills the process
/// immediately and returns the read error.
///
/// Nonzero process exits include a bounded stderr tail in the returned error.
/// Collection waits only for a bounded shutdown period; if stderr EOF does not
/// arrive, bytes already captured are still reported.
///
/// # Use Cases
///
/// - **External agents**: Connect to agents written in any language (Python, Node.js, Rust, etc.)
/// - **Proxy chains**: Spawn intermediate proxies that transform or intercept messages
/// - **Conductor components**: Use with the conductor to build proxy chains
/// - **Subprocess isolation**: Run potentially untrusted code in a separate process
///
/// # Examples
///
/// Parse from a command string:
/// ```
/// # use agent_client_protocol::AcpAgent;
/// # use std::str::FromStr;
/// let agent = AcpAgent::from_str("python my_agent.py --verbose").unwrap();
/// ```
///
/// Parse from JSON:
/// ```
/// # use agent_client_protocol::AcpAgent;
/// # use std::str::FromStr;
/// let agent = AcpAgent::from_str(r#"{"command": "python", "args": ["my_agent.py"], "env": {"RUST_LOG": "info"}}"#).unwrap();
/// ```
pub struct AcpAgent {
    config: AcpAgentConfig,
    debug_callback: Option<DebugCallback>,
    shutdown_timeouts: ShutdownTimeouts,
    max_line_size: NonZeroUsize,
}

impl std::fmt::Debug for AcpAgent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpAgent")
            .field("config", &self.config)
            .field(
                "debug_callback",
                &self.debug_callback.as_ref().map(|_| "..."),
            )
            .field("shutdown_timeouts", &self.shutdown_timeouts)
            .field("max_line_size", &self.max_line_size)
            .finish()
    }
}

impl AcpAgent {
    /// Create an ACP agent from its process-launch configuration.
    #[must_use]
    pub fn new(config: AcpAgentConfig) -> Self {
        Self {
            config,
            debug_callback: None,
            shutdown_timeouts: ShutdownTimeouts::default(),
            max_line_size: crate::jsonrpc::DEFAULT_MAX_LINE_SIZE,
        }
    }

    /// Get the process-launch configuration.
    #[must_use]
    pub fn config(&self) -> &AcpAgentConfig {
        &self.config
    }

    /// Convert into the process-launch configuration.
    #[must_use]
    pub fn into_config(self) -> AcpAgentConfig {
        self.config
    }

    /// Add a debug callback that will be invoked for each line sent/received.
    ///
    /// The callback receives the line content and the direction (stdin/stdout/stderr).
    /// This is useful for logging, debugging, or monitoring agent communication.
    /// Exceptionally long stderr lines are truncated to keep memory usage bounded.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use agent_client_protocol::{AcpAgent, LineDirection};
    /// # use std::str::FromStr;
    /// let agent = AcpAgent::from_str("python my_agent.py")
    ///     .unwrap()
    ///     .with_debug(|line, direction| {
    ///         eprintln!("{:?}: {}", direction, line);
    ///     });
    /// ```
    #[must_use]
    pub fn with_debug<F>(mut self, callback: F) -> Self
    where
        F: Fn(&str, LineDirection) + Send + Sync + 'static,
    {
        self.debug_callback = Some(Arc::new(callback));
        self
    }

    /// Set the maximum size, in bytes, of a line read from the agent's stdout.
    ///
    /// Each line carries one JSON-RPC message. The default limit is 64 MiB, not
    /// counting the `\n` or `\r\n` at the end of the line. A longer line ends the
    /// connection with an error and kills the agent process.
    ///
    /// # Example
    ///
    /// ```
    /// use std::num::NonZeroUsize;
    ///
    /// use agent_client_protocol::{AcpAgent, AcpAgentConfig};
    ///
    /// const MIB: usize = 1024 * 1024;
    ///
    /// let agent = AcpAgent::new(AcpAgentConfig::new("my-agent"))
    ///     .with_max_line_size(NonZeroUsize::new(128 * MIB).unwrap());
    /// ```
    #[must_use]
    pub fn with_max_line_size(mut self, bytes: NonZeroUsize) -> Self {
        self.max_line_size = bytes;
        self
    }

    /// Spawn the configured process and return its stdio streams and raw child handle.
    ///
    /// The caller owns the returned child process and is responsible for terminating it.
    /// [`crate::ConnectTo`] wraps it in a guard that tears down the process group on Unix.
    pub(crate) fn spawn_process(
        &self,
    ) -> Result<
        (
            async_process::ChildStdin,
            async_process::ChildStdout,
            async_process::ChildStderr,
            Child,
        ),
        crate::Error,
    > {
        let mut std_cmd = std::process::Command::new(&self.config.command);
        std_cmd.args(&self.config.args);
        std_cmd.envs(&self.config.env);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;

            // Make the child the leader of its own process group so
            // `ChildGuard` can terminate the entire process tree.
            // Agents are commonly distributed behind wrapper launchers
            // (`npx …`, `uvx …`): killing only the immediate child
            // orphans the real agent, which re-parents to pid 1 and
            // does not reliably exit on stdin EOF.
            std_cmd.process_group(0);
        }
        let mut cmd = async_process::Command::from(std_cmd);
        #[cfg(windows)]
        {
            use async_process::windows::CommandExt as _;

            cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        cmd.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let _spawn_guard = SPAWN_LOCK.lock().expect("spawn lock poisoned");
        let mut child = cmd.spawn().map_err(crate::Error::into_internal_error)?;

        let child_stdin = child
            .stdin
            .take()
            .ok_or_else(|| crate::util::internal_error("Failed to open stdin"))?;
        let child_stdout = child
            .stdout
            .take()
            .ok_or_else(|| crate::util::internal_error("Failed to open stdout"))?;
        let child_stderr = child
            .stderr
            .take()
            .ok_or_else(|| crate::util::internal_error("Failed to open stderr"))?;

        Ok((child_stdin, child_stdout, child_stderr, child))
    }
}

/// Sends `signal` to the process group led by `pid`.
///
/// The child was spawned as its own group leader (see `spawn_process`), so
/// this reaches grandchildren spawned by wrapper launchers (`npx → node`,
/// `uvx → python`). An error (e.g. `ESRCH`) just means the group is already
/// gone.
#[cfg(unix)]
fn signal_process_group(pid: u32, signal: rustix::process::Signal) {
    if let Some(pid) = rustix::process::Pid::from_raw(pid.cast_signed()) {
        let _result = rustix::process::kill_process_group(pid, signal);
    }
}

/// A wrapper around Child that kills the process — and, on unix, its whole
/// process group (see `spawn_process`) — when dropped.
///
/// Dropping the guard is the cancellation path and kills immediately with
/// `SIGKILL`: `Drop` is synchronous and cannot wait for the agent to react to
/// a gentler `SIGTERM`. The graceful escalation (stdin EOF, then `SIGTERM`,
/// then `SIGKILL`) lives on the async shutdown path in
/// `AgentProcess::supervise`; see `terminate_unresponsive_child`.
struct ChildGuard(Child);

impl ChildGuard {
    async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        self.0.status().await
    }

    fn terminate(&mut self) {
        // SIGKILL the child's process group first. This also covers the case
        // where the direct child already exited but its wrapper left the real
        // agent running.
        #[cfg(unix)]
        signal_process_group(self.0.id(), rustix::process::Signal::KILL);
        // Fallback for platforms without group semantics (and a no-op double
        // tap on unix).
        drop(self.0.kill());
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.terminate();
    }
}

#[derive(Default)]
struct StderrTail {
    bytes: VecDeque<u8>,
    truncated: bool,
}

impl StderrTail {
    fn push(&mut self, bytes: &[u8]) {
        if bytes.len() >= STDERR_CAPTURE_LIMIT {
            self.truncated |= !self.bytes.is_empty() || bytes.len() > STDERR_CAPTURE_LIMIT;
            self.bytes.clear();
            self.bytes
                .extend(bytes[bytes.len() - STDERR_CAPTURE_LIMIT..].iter().copied());
            return;
        }

        let overflow = self
            .bytes
            .len()
            .saturating_add(bytes.len())
            .saturating_sub(STDERR_CAPTURE_LIMIT);
        if overflow > 0 {
            self.truncated = true;
            drop(self.bytes.drain(..overflow));
        }
        self.bytes.extend(bytes.iter().copied());
    }

    fn into_string(mut self) -> String {
        let truncated = self.truncated;
        let stderr = String::from_utf8_lossy(self.bytes.make_contiguous());
        if truncated {
            format!("[stderr truncated; showing last {STDERR_CAPTURE_LIMIT} bytes]\n{stderr}")
        } else {
            stderr.into_owned()
        }
    }
}

/// Keep diagnostics accessible even when the reader has not reached EOF.
#[derive(Clone, Default)]
struct StderrCapture(Arc<Mutex<StderrTail>>);

impl StderrCapture {
    fn push(&self, bytes: &[u8]) {
        self.0
            .lock()
            .expect("stderr capture lock poisoned")
            .push(bytes);
    }

    fn take(&self) -> String {
        let tail = std::mem::take(&mut *self.0.lock().expect("stderr capture lock poisoned"));
        tail.into_string()
    }
}

#[derive(Default)]
struct StderrDebugLines {
    current: Vec<u8>,
    truncated: bool,
    pending_carriage_return: bool,
}

impl StderrDebugLines {
    fn push(&mut self, bytes: &[u8], callback: &DebugCallback) {
        for &byte in bytes {
            if self.pending_carriage_return {
                if byte == b'\n' {
                    self.pending_carriage_return = false;
                    self.emit(callback);
                    continue;
                }

                self.push_byte(b'\r');
                self.pending_carriage_return = false;
            }

            match byte {
                b'\r' => self.pending_carriage_return = true,
                b'\n' => self.emit(callback),
                byte => self.push_byte(byte),
            }
        }
    }

    fn finish(&mut self, callback: &DebugCallback) {
        if self.pending_carriage_return {
            self.push_byte(b'\r');
            self.pending_carriage_return = false;
        }
        if !self.current.is_empty() || self.truncated {
            self.emit(callback);
        }
    }

    fn push_byte(&mut self, byte: u8) {
        if self.current.len() < STDERR_CAPTURE_LIMIT {
            self.current.push(byte);
        } else {
            self.truncated = true;
        }
    }

    fn emit(&mut self, callback: &DebugCallback) {
        let line = String::from_utf8_lossy(&self.current);

        if self.truncated {
            let mut line = line.into_owned();
            line.push_str(STDERR_LINE_TRUNCATION_MARKER);
            callback(&line, LineDirection::Stderr);
        } else {
            callback(line.as_ref(), LineDirection::Stderr);
        }

        self.current.clear();
        self.truncated = false;
    }
}

async fn drain_stderr(
    mut stderr: impl futures::AsyncRead + Unpin,
    debug_callback: Option<DebugCallback>,
    capture: StderrCapture,
) -> Option<std::io::Error> {
    use futures::AsyncReadExt as _;

    let mut debug_lines = debug_callback.as_ref().map(|_| StderrDebugLines::default());
    let mut buffer = [0; STDERR_READ_BUFFER_SIZE];

    let read_error = loop {
        match stderr.read(&mut buffer).await {
            Ok(0) => break None,
            Ok(read) => {
                let bytes = &buffer[..read];
                // Release the capture lock before invoking user code or awaiting
                // another read.
                capture.push(bytes);
                if let (Some(lines), Some(callback)) =
                    (debug_lines.as_mut(), debug_callback.as_ref())
                {
                    lines.push(bytes, callback);
                }
            }
            Err(error) => break Some(error),
        }
    };

    if let (Some(lines), Some(callback)) = (debug_lines.as_mut(), debug_callback.as_ref()) {
        lines.finish(callback);
    }

    read_error
}

struct ExitedChild {
    guard: ChildGuard,
    status: std::process::ExitStatus,
    stderr_rx: futures::channel::oneshot::Receiver<()>,
    stderr_capture: StderrCapture,
}

/// Waits for the direct child process while retaining its process-group guard
/// and stderr capture and completion receiver for exit reporting.
async fn wait_for_child(
    mut guard: ChildGuard,
    stderr_rx: futures::channel::oneshot::Receiver<()>,
    stderr_capture: StderrCapture,
) -> Result<ExitedChild, crate::Error> {
    let status = guard
        .wait()
        .await
        .map_err(|e| crate::util::internal_error(format!("Failed to wait for process: {e}")))?;

    Ok(ExitedChild {
        guard,
        status,
        stderr_rx,
        stderr_capture,
    })
}

/// Reports an observed child exit, including a bounded stderr tail for a
/// nonzero status.
async fn finish_child_exit(child: ExitedChild) -> Result<(), crate::Error> {
    let ExitedChild {
        mut guard,
        status,
        stderr_rx,
        stderr_capture,
    } = child;

    // A launcher may exit while a descendant remains alive holding inherited
    // stdio. Terminate the rest of the group before waiting for stderr EOF.
    guard.terminate();

    if status.success() {
        Ok(())
    } else {
        match futures::future::select(stderr_rx, async_io::Timer::after(SHUTDOWN_GRACE_PERIOD))
            .await
        {
            futures::future::Either::Left((_, _)) => {}
            futures::future::Either::Right((_, stderr_rx)) => {
                tracing::debug!(
                    grace = ?SHUTDOWN_GRACE_PERIOD,
                    "Agent stderr remained open after process exit; reporting stderr captured so far"
                );
                drop(stderr_rx);
            }
        }
        // EOF, read error, cancellation, and timeout all retain bytes already
        // read. The completion signal controls the wait, not ownership of data.
        let stderr = stderr_capture.take();

        let message = if stderr.is_empty() {
            format!("Process exited with {status}")
        } else {
            format!("Process exited with {status}: {stderr}")
        };

        Err(crate::util::internal_error(message))
    }
}

async fn await_protocol_shutdown_after_successful_child_exit<F>(
    protocol_future: F,
    grace: Duration,
) -> Result<(), crate::Error>
where
    F: std::future::Future<Output = Result<(), crate::Error>> + Unpin,
{
    match futures::future::select(protocol_future, async_io::Timer::after(grace)).await {
        futures::future::Either::Left((result, _)) => result,
        futures::future::Either::Right((_, protocol_future)) => {
            tracing::debug!(
                ?grace,
                "Protocol transport remained open after successful agent process exit; stopping it"
            );
            drop(protocol_future);
            Ok(())
        }
    }
}

/// Terminates an agent that is still running after protocol shutdown closed
/// its stdin and the exit grace period expired.
///
/// On Unix the process group is sent `SIGTERM` and given
/// `timeouts.terminate` to exit; whatever remains is then sent `SIGKILL` by
/// the guard. Elsewhere the process is killed immediately.
///
/// The SDK requested this termination, so the resulting exit status (for
/// example `signal: 15 (SIGTERM)`) is not reported as an agent failure, just
/// as an immediate `SIGKILL` is not.
async fn terminate_unresponsive_child<F>(
    child_wait: F,
    #[cfg(unix)] child_pid: u32,
    timeouts: ShutdownTimeouts,
) -> Result<(), crate::Error>
where
    F: std::future::Future<Output = Result<ExitedChild, crate::Error>> + Unpin,
{
    #[cfg(unix)]
    {
        tracing::debug!(
            grace = ?timeouts.exit,
            "Agent process did not exit after its stdin closed; sending SIGTERM"
        );
        // `child_wait` has not observed an exit, so the child has not been
        // reaped and `child_pid` still identifies its process group.
        signal_process_group(child_pid, rustix::process::Signal::TERM);
        match futures::future::select(child_wait, async_io::Timer::after(timeouts.terminate)).await
        {
            futures::future::Either::Left((child, _)) => {
                let ExitedChild {
                    mut guard, status, ..
                } = child?;
                tracing::debug!(%status, "Agent process exited after SIGTERM");
                // A launcher may exit while a descendant ignores SIGTERM and
                // holds inherited stdio; do not leave it behind.
                guard.terminate();
            }
            futures::future::Either::Right((_, child_wait)) => {
                tracing::debug!(
                    grace = ?timeouts.terminate,
                    "Agent process did not exit after SIGTERM; sending SIGKILL"
                );
                // Dropping the guard SIGKILLs the process group.
                drop(child_wait);
            }
        }
    }
    #[cfg(not(unix))]
    {
        tracing::debug!(
            grace = ?timeouts.exit,
            "Agent process did not exit after its stdin closed; terminating it"
        );
        // Dropping the guard kills the process.
        drop(child_wait);
    }
    Ok(())
}

async fn write_line_with_shutdown_timeout<W>(
    writer: &mut W,
    line: String,
    stdout_eof_rx: &mut Option<crate::component::InputClosedSignal>,
    stdout_eof_seen: &mut bool,
    grace: Duration,
) -> std::io::Result<()>
where
    W: futures::AsyncWrite + Unpin + ?Sized,
{
    let write = Box::pin(crate::jsonrpc::write_line(writer, line));

    if *stdout_eof_seen {
        return await_write_during_shutdown(write, grace).await;
    }

    let Some(stdout_eof) = stdout_eof_rx.as_mut() else {
        return write.await;
    };

    match futures::future::select(write, stdout_eof).await {
        futures::future::Either::Left((result, _)) => result,
        futures::future::Either::Right((stdout_eof, write)) => {
            *stdout_eof_rx = None;
            if stdout_eof.is_err() {
                // Dropping the incoming stream cancels the signal. Only an
                // explicit send represents a clean EOF.
                return write.await;
            }

            *stdout_eof_seen = true;
            await_write_during_shutdown(write, grace).await
        }
    }
}

async fn await_write_during_shutdown<F>(write: F, grace: Duration) -> std::io::Result<()>
where
    F: std::future::Future<Output = std::io::Result<()>> + Unpin,
{
    match futures::future::select(write, async_io::Timer::after(grace)).await {
        futures::future::Either::Left((result, _)) => result,
        futures::future::Either::Right((_, write)) => {
            tracing::debug!(
                ?grace,
                "Pending protocol output did not drain after agent stdout closed"
            );
            drop(write);
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!(
                    "Agent closed its protocol output but pending protocol output did not drain within {grace:?}"
                ),
            ))
        }
    }
}

/// Roles that an ACP agent executable can potentially serve.
pub trait AcpAgentCounterpartRole: Role {}

impl AcpAgentCounterpartRole for Client {}

impl AcpAgentCounterpartRole for Conductor {}

impl<Counterpart: AcpAgentCounterpartRole> crate::ConnectTo<Counterpart> for AcpAgent {
    async fn connect_to(
        self,
        client: impl crate::ConnectTo<Counterpart::Counterpart>,
    ) -> Result<(), crate::Error> {
        let (channel, driver) = self.spawn_connection()?;
        driver
            .connect_line_transport::<Counterpart>(channel, client)
            .await
    }

    /// Spawns the agent and returns a driver that supports graceful finish.
    ///
    /// A finite foreground (`Builder::connect_with`) requests finish after
    /// handing off its output. The line transport then drains and closes the
    /// agent's stdin, and the driver waits for the agent to exit, escalating
    /// as described in [`AcpAgent`]'s shutdown documentation, instead of being
    /// dropped (which would kill the agent without closing stdin first).
    fn into_channel_and_future(self) -> (crate::Channel, Option<crate::ConnectionDriver>) {
        match self.spawn_connection() {
            Ok((channel, driver)) => (channel, Some(driver)),
            Err(error) => {
                let (channel, peer) = crate::Channel::duplex();
                let driver = crate::ConnectionDriver::new(async move {
                    drop(peer);
                    Err(error)
                });
                (channel, Some(driver))
            }
        }
    }
}

type AgentOutgoingLines =
    std::pin::Pin<Box<dyn futures::Sink<String, Error = std::io::Error> + Send>>;
type AgentIncomingLines =
    std::pin::Pin<Box<dyn futures::Stream<Item = std::io::Result<String>> + Send>>;

/// The parts of a spawned agent that the protocol connection does not own:
/// its stderr reader and its process-group guard.
struct AgentProcess {
    stderr_future: futures::future::BoxFuture<'static, ()>,
    child_wait: futures::future::BoxFuture<'static, Result<ExitedChild, crate::Error>>,
    #[cfg(unix)]
    child_pid: u32,
    shutdown_timeouts: ShutdownTimeouts,
    /// Whether reading the agent's stdout failed.
    stdout_failed: Arc<AtomicBool>,
}

impl AcpAgent {
    /// Spawns the agent process and supervises the line transport over its stdio.
    fn spawn_connection(self) -> Result<(crate::Channel, crate::ConnectionDriver), crate::Error> {
        use futures::future::{Either, select};
        use futures::{FutureExt as _, StreamExt};

        let (child_stdin, child_stdout, child_stderr, child) = self.spawn_process()?;

        // Completion and captured data have separate lifetimes: a shutdown
        // timeout must not discard diagnostics already read from the pipe.
        let (stderr_tx, stderr_rx) = futures::channel::oneshot::channel();
        let stderr_capture = StderrCapture::default();

        // Read stderr concurrently, optionally calling the debug callback.
        // We use futures::future::select below to race this against the protocol,
        // so this runs as part of the same task — no tokio::spawn needed.
        let debug_callback = self.debug_callback.clone();
        let capture = stderr_capture.clone();
        let stderr_future = async move {
            let read_error = drain_stderr(child_stderr, debug_callback, capture).await;
            let _ = stderr_tx.send(());

            if let Some(error) = read_error {
                tracing::warn!(
                    ?error,
                    "Failed to read process stderr; stderr will no longer be captured"
                );
            }
        };

        let shutdown_timeouts = self.shutdown_timeouts;
        #[cfg(unix)]
        let child_pid = child.id();

        // Create the guard eagerly so cancelling this connection before the
        // monitor is first polled still terminates the whole process group.
        let child_wait = wait_for_child(ChildGuard(child), stderr_rx, stderr_capture);

        // Convert stdio to line streams with optional debug inspection.
        let incoming_lines: std::pin::Pin<
            Box<dyn futures::Stream<Item = std::io::Result<String>> + Send>,
        > = if let Some(callback) = self.debug_callback.clone() {
            Box::pin(
                crate::jsonrpc::lossy_lines(child_stdout, self.max_line_size).inspect(
                    move |result| {
                        if let Ok(line) = result {
                            callback(line, LineDirection::Stdout);
                        }
                    },
                ),
            )
        } else {
            Box::pin(crate::jsonrpc::lossy_lines(
                child_stdout,
                self.max_line_size,
            ))
        };

        // The JSON-RPC transport keeps polling stdout while it drains stdin.
        // Signal physical EOF so a child that half-closes stdout and stops
        // reading cannot hold a final write open forever. Dropping this stream
        // merely cancels the signal and is not treated as EOF.
        let (stdout_eof_tx, stdout_eof_rx) = futures::channel::oneshot::channel();
        let stdout_eof_rx = stdout_eof_rx.shared();
        let mut stdout_eof_tx = Some(stdout_eof_tx);
        let stdout_failed = Arc::new(AtomicBool::new(false));
        let stdout_failed_flag = stdout_failed.clone();
        let mut incoming_lines = incoming_lines;
        let incoming_lines: AgentIncomingLines = Box::pin(futures::stream::poll_fn(move |cx| {
            let next = incoming_lines.as_mut().poll_next(cx);
            if matches!(next, std::task::Poll::Ready(Some(Err(_)))) {
                stdout_failed_flag.store(true, Ordering::Release);
            }
            if matches!(next, std::task::Poll::Ready(None))
                && let Some(stdout_eof_tx) = stdout_eof_tx.take()
            {
                let _ = stdout_eof_tx.send(());
            }
            next
        }));

        // Create a sink that writes lines (with newlines) to stdin with optional debug logging
        let outgoing_sink: AgentOutgoingLines = Box::pin(futures::sink::unfold(
            (
                child_stdin,
                self.debug_callback.clone(),
                Some(stdout_eof_rx.clone()),
                false,
            ),
            async move |(mut writer, callback, mut stdout_eof_rx, mut stdout_eof_seen),
                        line: String| {
                if let Some(callback) = callback.as_ref() {
                    callback(&line, LineDirection::Stdin);
                }
                write_line_with_shutdown_timeout(
                    &mut writer,
                    line,
                    &mut stdout_eof_rx,
                    &mut stdout_eof_seen,
                    SHUTDOWN_GRACE_PERIOD,
                )
                .await?;
                Ok::<_, std::io::Error>((writer, callback, stdout_eof_rx, stdout_eof_seen))
            },
        ));

        let (channel, driver) =
            crate::Lines::new(outgoing_sink, incoming_lines).into_channel_transport();
        let process = AgentProcess {
            stderr_future: Box::pin(stderr_future),
            child_wait: Box::pin(child_wait),
            #[cfg(unix)]
            child_pid,
            shutdown_timeouts,
            stdout_failed,
        };
        let (eof_error_tx, eof_error_rx) = futures::channel::oneshot::channel();
        let (process_done_tx, process_done_rx) = futures::channel::oneshot::channel();
        let driver = driver.map_future(|work| {
            process
                .supervise(async move {
                    match select(work, eof_error_rx).await {
                        Either::Left((result, _)) => result,
                        Either::Right((Ok(error), _)) => Err(error),
                        Either::Right((Err(_), work)) => work.await,
                    }
                })
                .inspect(move |_| {
                    let _ = process_done_tx.send(());
                })
        });
        let driver = driver.with_eof_error_report(eof_error_tx, stdout_eof_rx, async move {
            // A decorator can suspend its driver or start separate cleanup.
            // EOF only waits through the child's exit and stderr deadlines.
            let deadline = async_io::Timer::after(shutdown_timeouts.exit + SHUTDOWN_GRACE_PERIOD);
            drop(select(process_done_rx, deadline).await);
        });
        Ok((channel, driver))
    }
}

impl AgentProcess {
    /// Races the protocol connection against the agent process exiting,
    /// while draining stderr.
    async fn supervise(
        self,
        protocol_future: impl std::future::Future<Output = Result<(), crate::Error>>,
    ) -> Result<(), crate::Error> {
        let Self {
            stderr_future,
            child_wait,
            #[cfg(unix)]
            child_pid,
            shutdown_timeouts,
            stdout_failed,
        } = self;
        // Boxed (not stack-pinned) so `select` drops it on completion.
        let protocol_future = Box::pin(protocol_future);

        // Keep reading stderr while waiting for the child's exit, including
        // when a protocol write fails before the exit can be observed.
        let main_race = async {
            match futures::future::select(protocol_future, child_wait).await {
                futures::future::Either::Left((result, child_wait)) => {
                    // The agent may still be writing to the stdout that was just
                    // closed. A broken-pipe exit must not replace the read error.
                    if stdout_failed.load(Ordering::Acquire) {
                        return result;
                    }
                    // `select` has dropped the completed protocol future and,
                    // with it, the outgoing sink that owns `child_stdin`. The
                    // agent therefore sees EOF on stdin, which is the ACP
                    // stdio shutdown signal, before this grace period starts.
                    match futures::future::select(
                        child_wait,
                        async_io::Timer::after(shutdown_timeouts.exit),
                    )
                    .await
                    {
                        futures::future::Either::Left((Ok(child), _)) => {
                            finish_child_exit(child).await.and(result)
                        }
                        futures::future::Either::Left((Err(wait_error), _)) => {
                            result.and(Err(wait_error))
                        }
                        futures::future::Either::Right((_, child_wait)) => {
                            result?;
                            terminate_unresponsive_child(
                                child_wait,
                                #[cfg(unix)]
                                child_pid,
                                shutdown_timeouts,
                            )
                            .await
                        }
                    }
                }
                futures::future::Either::Right((child, protocol_future)) => {
                    finish_child_exit(child?).await?;
                    await_protocol_shutdown_after_successful_child_exit(
                        protocol_future,
                        SHUTDOWN_GRACE_PERIOD,
                    )
                    .await
                }
            }
        };

        // Run stderr collection concurrently with the main logic.
        // When main_race completes, we don't need stderr anymore.
        let main_race = pin!(main_race);
        match futures::future::select(main_race, stderr_future).await {
            futures::future::Either::Left((result, _)) => result,
            futures::future::Either::Right(((), main_race)) => main_race.await,
        }
    }
}

impl AcpAgent {
    /// Create an `AcpAgent` from an iterator of command-line arguments.
    ///
    /// Leading arguments of the form `NAME=value` are parsed as environment variables.
    /// The first non-env argument is the command, and the rest are arguments.
    ///
    /// # Errors
    ///
    /// Returns an error if there are no arguments or all arguments are
    /// environment assignments. This does not start or look up the executable.
    ///
    /// # Example
    ///
    /// ```
    /// # use agent_client_protocol::AcpAgent;
    /// let agent = AcpAgent::from_args([
    ///     "RUST_LOG=debug",
    ///     "cargo",
    ///     "run",
    ///     "-p",
    ///     "my-crate",
    /// ]).unwrap();
    /// ```
    pub fn from_args<I, T>(args: I) -> Result<Self, crate::Error>
    where
        I: IntoIterator<Item = T>,
        T: ToString,
    {
        let args: Vec<String> = args.into_iter().map(|s| s.to_string()).collect();

        if args.is_empty() {
            return Err(crate::util::internal_error("Arguments cannot be empty"));
        }

        let mut env = BTreeMap::new();
        let mut command_idx = 0;

        for (i, arg) in args.iter().enumerate() {
            if let Some((name, value)) = parse_env_var(arg) {
                env.insert(name, value);
                command_idx = i + 1;
            } else {
                break;
            }
        }

        if command_idx >= args.len() {
            return Err(crate::util::internal_error(
                "No command found (only environment variables provided)",
            ));
        }

        let command = PathBuf::from(&args[command_idx]);
        let cmd_args = args[command_idx + 1..].to_vec();

        Ok(Self::new(
            AcpAgentConfig::new(command).args(cmd_args).envs(env),
        ))
    }
}

/// Parse a string as an environment variable assignment (NAME=value).
fn parse_env_var(s: &str) -> Option<(String, String)> {
    let eq_pos = s.find('=')?;
    if eq_pos == 0 {
        return None;
    }

    let name = &s[..eq_pos];
    let value = &s[eq_pos + 1..];

    let mut chars = name.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() && first != '_' {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }

    Some((name.to_string(), value.to_string()))
}

impl FromStr for AcpAgent {
    type Err = crate::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();

        if trimmed.starts_with('{') {
            let config = serde_json::from_str(trimmed)
                .map_err(|e| crate::util::internal_error(format!("Failed to parse JSON: {e}")))?;
            return Ok(Self::new(config));
        }

        let parts = shell_words::split(trimmed)
            .map_err(|e| crate::util::internal_error(format!("Failed to parse command: {e}")))?;

        Self::from_args(parts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::{schema::ProtocolVersion, v1::schema::InitializeRequest};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn recording_debug_callback() -> (DebugCallback, Arc<Mutex<Vec<String>>>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let recorded = lines.clone();
        let callback = Arc::new(move |line: &str, direction| {
            assert_eq!(direction, LineDirection::Stderr);
            recorded.lock().unwrap().push(line.to_owned());
        });
        (callback, lines)
    }

    #[test]
    fn stderr_tail_keeps_last_bytes() {
        let initial = vec![b'a'; STDERR_CAPTURE_LIMIT];

        let mut exact = StderrTail::default();
        exact.push(&initial);
        assert_eq!(exact.into_string(), String::from_utf8(initial).unwrap());

        let mut truncated = StderrTail::default();
        truncated.push(&vec![b'a'; STDERR_CAPTURE_LIMIT]);
        truncated.push(b"the end");
        let captured = truncated.into_string();
        let (notice, tail) = captured.split_once('\n').unwrap();
        assert_eq!(
            notice,
            format!("[stderr truncated; showing last {STDERR_CAPTURE_LIMIT} bytes]")
        );
        assert_eq!(tail.len(), STDERR_CAPTURE_LIMIT);
        assert!(tail.ends_with("the end"));
    }

    #[test]
    fn stderr_debug_callback_preserves_lines() {
        let (callback, recorded) = recording_debug_callback();
        let mut lines = StderrDebugLines::default();

        lines.push(b"one\r", &callback);
        lines.push(b"\n\ntw", &callback);
        lines.push(b"o\nbad\xff\nlast\r", &callback);
        lines.finish(&callback);

        assert_eq!(
            *recorded.lock().unwrap(),
            ["one", "", "two", "bad\u{fffd}", "last\r"]
        );
    }

    #[test]
    fn stderr_debug_callback_truncates_oversized_lines() {
        let (callback, recorded) = recording_debug_callback();
        let mut lines = StderrDebugLines::default();
        let exact = vec![b'y'; STDERR_CAPTURE_LIMIT];
        let oversized = vec![b'x'; STDERR_CAPTURE_LIMIT + 1];

        lines.push(&exact, &callback);
        lines.push(b"\r\n", &callback);
        lines.push(&oversized, &callback);
        assert_eq!(lines.current.len(), STDERR_CAPTURE_LIMIT);
        assert!(lines.truncated);
        lines.push(b"\nnext\n", &callback);

        let recorded = recorded.lock().unwrap();
        assert_eq!(recorded.len(), 3);
        assert_eq!(recorded[0].len(), STDERR_CAPTURE_LIMIT);
        assert!(!recorded[0].ends_with(STDERR_LINE_TRUNCATION_MARKER));
        assert_eq!(
            recorded[1].len(),
            STDERR_CAPTURE_LIMIT + STDERR_LINE_TRUNCATION_MARKER.len()
        );
        assert!(recorded[1].ends_with(STDERR_LINE_TRUNCATION_MARKER));
        assert_eq!(recorded[2], "next");
    }

    struct ErrorAfterData {
        polls: Arc<AtomicUsize>,
    }

    impl futures::AsyncRead for ErrorAfterData {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            buffer: &mut [u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            match self.polls.fetch_add(1, Ordering::SeqCst) {
                0 => {
                    buffer[..7].copy_from_slice(b"partial");
                    std::task::Poll::Ready(Ok(7))
                }
                1 => std::task::Poll::Ready(Err(std::io::Error::other("read failed"))),
                _ => panic!("stderr reader was polled again after an error"),
            }
        }
    }

    struct HeldOpenStderr(futures::io::Cursor<Vec<u8>>);

    impl futures::AsyncRead for HeldOpenStderr {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buffer: &mut [u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            match std::pin::Pin::new(&mut self.get_mut().0).poll_read(cx, buffer) {
                // Simulate an inherited stderr pipe whose writer never closes.
                std::task::Poll::Ready(Ok(0)) => std::task::Poll::Pending,
                result => result,
            }
        }
    }

    #[test]
    fn stderr_capture_is_available_before_eof_and_outside_callback_locks() {
        use futures::FutureExt as _;

        let capture = StderrCapture::default();
        let (record, recorded) = recording_debug_callback();
        let callback: DebugCallback = Arc::new({
            let capture = capture.clone();
            move |line, direction| {
                assert!(
                    capture.0.try_lock().is_ok(),
                    "debug callbacks must not run under the capture lock"
                );
                record(line, direction);
            }
        });
        let mut drain = pin!(drain_stderr(
            HeldOpenStderr(futures::io::Cursor::new(b"diagnostic\npartial".to_vec())),
            Some(callback),
            capture.clone(),
        ));
        assert!((&mut drain).now_or_never().is_none());
        assert_eq!(capture.take(), "diagnostic\npartial");
        assert_eq!(*recorded.lock().unwrap(), ["diagnostic"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn nonzero_exit_preserves_captured_stderr_without_eof() {
        let agent = AcpAgent::from_args(["/bin/sh", "-c", "exit 17"]).unwrap();
        let (stdin, stdout, stderr, child) = agent.spawn_process().unwrap();
        drop((stdin, stdout, stderr));

        let mut bytes = vec![b'x'; STDERR_CAPTURE_LIMIT + 1024];
        bytes.extend_from_slice(b"\nACP_BUFFERED_ERROR\nunterminated");
        let (callback, recorded) = recording_debug_callback();
        let (stderr_tx, stderr_rx) = futures::channel::oneshot::channel();
        let stderr_capture = StderrCapture::default();
        let capture = stderr_capture.clone();
        let drain = Box::pin(async move {
            let _error = drain_stderr(
                HeldOpenStderr(futures::io::Cursor::new(bytes)),
                Some(callback),
                capture,
            )
            .await;
            let _ = stderr_tx.send(());
        });
        let report = async move {
            let child = wait_for_child(ChildGuard(child), stderr_rx, stderr_capture).await?;
            finish_child_exit(child).await
        };

        let error = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            match futures::future::select(pin!(report), drain).await {
                futures::future::Either::Left((result, _)) => result,
                futures::future::Either::Right(_) => panic!("stderr must remain open"),
            }
        })
        .await
        .expect("stderr reporting must remain bounded")
        .expect_err("nonzero child exit should be reported");

        assert!(
            recorded
                .lock()
                .unwrap()
                .iter()
                .any(|line| line == "ACP_BUFFERED_ERROR"),
            "the diagnostic was read before reporting the exit"
        );
        let detail = error
            .data
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .unwrap();
        assert!(detail.contains("exit status: 17"), "{error:?}");
        assert!(detail.contains("ACP_BUFFERED_ERROR"), "{error:?}");
        assert!(
            detail.contains("[stderr truncated; showing last"),
            "{error:?}"
        );
        assert!(detail.ends_with("unterminated"), "{error:?}");
        assert_eq!(
            detail.split_once('\n').unwrap().1.len(),
            STDERR_CAPTURE_LIMIT
        );
    }

    #[tokio::test]
    async fn stderr_drain_stops_after_read_error() {
        let polls = Arc::new(AtomicUsize::new(0));
        let (callback, recorded) = recording_debug_callback();
        let capture = StderrCapture::default();

        let error = drain_stderr(
            ErrorAfterData {
                polls: polls.clone(),
            },
            Some(callback),
            capture.clone(),
        )
        .await;

        assert_eq!(capture.take(), "partial");
        assert_eq!(error.unwrap().to_string(), "read failed");
        assert_eq!(polls.load(Ordering::SeqCst), 2);
        assert_eq!(*recorded.lock().unwrap(), ["partial"]);
    }

    #[tokio::test]
    async fn successful_child_exit_bounds_protocol_shutdown_cleanly() {
        let grace = std::time::Duration::from_millis(10);
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            await_protocol_shutdown_after_successful_child_exit(
                futures::future::pending::<Result<(), crate::Error>>(),
                grace,
            ),
        )
        .await
        .expect("protocol shutdown wait should be bounded")
        .expect("a successful child exit should stop the pending protocol cleanly");
    }

    #[tokio::test]
    async fn successful_child_exit_preserves_ready_protocol_error() {
        let error = await_protocol_shutdown_after_successful_child_exit(
            futures::future::ready(Err(crate::util::internal_error(
                "protocol failed during shutdown",
            ))),
            std::time::Duration::from_secs(1),
        )
        .await
        .expect_err("a ready protocol error should remain authoritative");
        let detail = error
            .data
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();

        assert!(
            detail.contains("protocol failed during shutdown"),
            "unexpected protocol error: {error:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn large_unterminated_stderr_is_fully_drained() {
        let agent = AcpAgent::from_args([
            "/bin/sh",
            "-c",
            r#"i=0; while [ "$i" -lt 4096 ]; do printf '%01024d' 0; i=$((i + 1)); done >&2; printf ACP_END >&2; exit 17"#,
        ])
        .unwrap();
        let (child_stdin, child_stdout, child_stderr, child) = agent.spawn_process().unwrap();
        drop(child_stdin);
        drop(child_stdout);
        let mut guard = ChildGuard(child);
        let capture = StderrCapture::default();

        let (read_error, status) =
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                futures::join!(
                    drain_stderr(child_stderr, None, capture.clone()),
                    guard.wait()
                )
            })
            .await
            .expect("stderr drain should not block after its retained tail is full");

        assert_eq!(status.unwrap().code(), Some(17));
        assert!(read_error.is_none());
        let captured = capture.take();
        let (notice, tail) = captured.split_once('\n').unwrap();
        assert_eq!(
            notice,
            format!("[stderr truncated; showing last {STDERR_CAPTURE_LIMIT} bytes]")
        );
        assert_eq!(tail.len(), STDERR_CAPTURE_LIMIT);
        assert!(tail.ends_with("ACP_END"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn direct_connection_preserves_client_error_before_child_exit() {
        let (nested, peer) = crate::Channel::duplex();
        drop(peer);
        let nested_eof = Client
            .v1()
            .connect_with(nested, async |cx| {
                cx.send_request(InitializeRequest::new(ProtocolVersion::V1))
                    .block_task()
                    .await
            })
            .await
            .unwrap_err();
        assert!(crate::is_incoming_transport_closed(&nested_eof));
        for expected in [
            crate::Error::request_cancelled().data("client stopped"),
            nested_eof,
        ] {
            let agent = AcpAgent::from_args(["/bin/sh", "-c", "cat >/dev/null; exit 17"]).unwrap();
            let client_error = expected.clone();
            let client = Client
                .v1()
                .with_spawned(move |_cx| async move { Err(client_error) });
            let error = crate::ConnectTo::<Client>::connect_to(agent, client)
                .await
                .unwrap_err();
            assert_eq!(error.code, expected.code);
            assert_eq!(error.data.unwrap()["data"], expected.data.unwrap());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_initialize_write_reports_agent_exit_and_stderr() {
        // A separate pipe releases the agent when the SDK attempts the
        // initialize write. Its real stdin is already closed at that point.
        let markers = ShutdownMarkers::new("initialize-write");
        let release = markers.dir.join("release");
        let (stderr_tx, mut stderr) = tokio::sync::mpsc::unbounded_channel();
        let agent = AcpAgent::from_args([
            "/bin/sh",
            "-c",
            r#"exec 0<&-
               mkfifo "$1" && exec 3<>"$1" || exit 1
               echo ready >&2
               read -r release <&3
               echo 'error: unknown flag' >&2
               exit 2"#,
            "sh",
            release.to_str().unwrap(),
        ])
        .unwrap()
        .with_debug(move |line, direction| match direction {
            LineDirection::Stdin => std::fs::write(&release, b"go\n").unwrap(),
            LineDirection::Stderr => drop(stderr_tx.send(line.to_owned())),
            LineDirection::Stdout => {}
        });
        let connection = Client.v1().connect_with(agent, async |cx| {
            assert_eq!(stderr.recv().await.as_deref(), Some("ready"));
            cx.send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await
        });
        let error = tokio::time::timeout(Duration::from_secs(5), connection)
            .await
            .expect("the failed launch should finish")
            .expect_err("initialize should fail after the agent closes stdin");

        assert_eq!(
            error.data.as_ref().and_then(serde_json::Value::as_str),
            Some("Process exited with exit status: 2: ready\nerror: unknown flag\n"),
            "{error:?}"
        );
        assert_eq!(stderr.try_recv().as_deref(), Ok("error: unknown flag"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unanswered_initialize_reports_child_failure_or_original_eof() {
        async fn initialize(cx: crate::v1::ConnectionTo<crate::Agent>) -> crate::Result<()> {
            cx.send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await?;
            Ok(())
        }

        for (direct, status) in [(false, "0"), (true, "0"), (false, "2"), (true, "2")] {
            // Both the initialize write and stdout EOF precede the child exit.
            // The child waits for the client to close stdin before exiting.
            let agent = AcpAgent::from_args([
                "/bin/sh",
                "-c",
                r#"read -r request; exec 1>&-; while read -r line; do :; done; echo 'closing' >&2; exit "$1""#,
                "sh",
                status,
            ])
            .unwrap();
            let connection = async {
                if direct {
                    crate::ConnectTo::<Client>::connect_to(
                        agent,
                        Client.v1().with_spawned(initialize),
                    )
                    .await
                } else {
                    Client.v1().connect_with(agent, initialize).await
                }
            };
            let error = tokio::time::timeout(Duration::from_secs(5), connection)
                .await
                .expect("an unanswered initialize should finish after stdout EOF")
                .expect_err("the agent never answered initialize");

            if status == "0" {
                assert!(crate::is_incoming_transport_closed(&error), "{error:?}");
            } else {
                assert_eq!(
                    error.data.as_ref().and_then(serde_json::Value::as_str),
                    Some("Process exited with exit status: 2: closing\n"),
                    "{error:?}"
                );
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agents_started_together_do_not_share_stdin() {
        let agent = AcpAgent::from_args(["/bin/sh", "-c", "cat"]).unwrap();
        let barrier = std::sync::Barrier::new(16);
        // One round can miss the race, so start several groups of agents.
        for _ in 0..10 {
            let agents = std::thread::scope(|scope| {
                let threads = [(); 16].map(|()| {
                    scope.spawn(|| {
                        barrier.wait();
                        agent.spawn_process().unwrap()
                    })
                });
                threads.map(|thread| thread.join().unwrap())
            });
            for (stdin, _, _, mut child) in agents {
                drop(stdin);
                tokio::time::timeout(Duration::from_secs(5), child.status())
                    .await
                    .expect("closing an agent's stdin should end it while other agents run")
                    .unwrap();
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn protocol_eof_still_reports_nonzero_child_exit() {
        let agent = AcpAgent::from_args([
            "/bin/sh",
            "-c",
            "exec 1>&-; cat >/dev/null; printf ACP_TEST_FAILURE_AFTER_STDOUT_EOF >&2; exit 17",
        ])
        .unwrap();

        let error = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            Client.v1().connect_to(agent),
        )
        .await
        .expect("connection should finish after the child exits")
        .expect_err("nonzero child exit after protocol EOF should be reported");
        let detail = error
            .data
            .as_ref()
            .map(serde_json::Value::to_string)
            .unwrap_or_default();

        assert!(
            detail.contains("exit status: 17"),
            "child exit status should be preserved: {error:?}"
        );
        assert!(
            detail.contains("ACP_TEST_FAILURE_AFTER_STDOUT_EOF"),
            "child stderr should be preserved: {error:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn successful_child_exit_does_not_cancel_active_foreground() {
        let agent = AcpAgent::from_args(["/bin/sh", "-c", "exit 0"]).unwrap();
        let (started_tx, started_rx) = futures::channel::oneshot::channel();
        let (closed_tx, closed_rx) = futures::channel::oneshot::channel();
        let (close_release_tx, close_release_rx) = futures::channel::oneshot::channel();
        let (release_tx, release_rx) = futures::channel::oneshot::channel();
        let connection = tokio::spawn(
            Client
                .v1()
                .on_close(async move |_cx| {
                    closed_tx.send(()).map_err(|()| {
                        crate::Error::internal_error().data("close observer dropped")
                    })?;
                    close_release_rx.await.map_err(|_| {
                        crate::Error::internal_error().data("close callback release dropped")
                    })
                })
                .connect_with(agent, async move |_cx| {
                    started_tx.send(()).map_err(|()| {
                        crate::Error::internal_error().data("foreground observer dropped")
                    })?;
                    release_rx.await.map_err(|_| {
                        crate::Error::internal_error().data("foreground release dropped")
                    })
                }),
        );

        tokio::time::timeout(std::time::Duration::from_secs(5), started_rx)
            .await
            .expect("foreground should start")
            .expect("foreground should report that it started");

        tokio::time::timeout(std::time::Duration::from_secs(5), closed_rx)
            .await
            .expect("successful child exit should close the protocol transport")
            .expect("successful child exit should invoke close callbacks");

        tokio::time::sleep(SHUTDOWN_GRACE_PERIOD + std::time::Duration::from_millis(250)).await;
        assert!(
            !connection.is_finished(),
            "successful child exit canceled active cleanup"
        );

        close_release_tx
            .send(())
            .expect("clean child exit should preserve close callbacks");
        release_tx
            .send(())
            .expect("clean child exit should preserve the foreground");
        tokio::time::timeout(std::time::Duration::from_secs(5), connection)
            .await
            .expect("released foreground should finish")
            .expect("connection task should not panic")
            .expect("successful child exit should remain a clean EOF");
    }

    #[cfg(unix)]
    struct KillOnDrop(Option<rustix::process::Pid>);

    #[cfg(unix)]
    impl KillOnDrop {
        fn disarm(&mut self) {
            self.0 = None;
        }
    }

    #[cfg(unix)]
    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            if let Some(pid) = self.0 {
                let _result = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
            }
        }
    }

    #[cfg(unix)]
    fn wrapper_agent(script: &str) -> (AcpAgent, tokio::sync::mpsc::UnboundedReceiver<String>) {
        let (pid_tx, pid_rx) = tokio::sync::mpsc::unbounded_channel();
        let agent = AcpAgent::from_args(["/bin/sh", "-c", script])
            .unwrap()
            .with_debug(move |line, direction| {
                if direction == LineDirection::Stderr {
                    drop(pid_tx.send(line.to_owned()));
                }
            });
        (agent, pid_rx)
    }

    #[cfg(unix)]
    fn process_is_running(pid: rustix::process::Pid) -> bool {
        if rustix::process::test_kill_process(pid).is_err() {
            return false;
        }

        // A killed orphan can remain as a zombie under a container PID 1 that
        // does not reap promptly. Treat zombies as exited for this test.
        match std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
        {
            Ok(output) if output.status.success() => {
                let state = String::from_utf8_lossy(&output.stdout);
                !state.trim().is_empty() && !state.trim_start().starts_with('Z')
            }
            Ok(_) => false,
            Err(_) => true,
        }
    }

    #[cfg(unix)]
    async fn reported_descendant_pid(
        connection: &mut (impl Future<Output = Result<(), crate::Error>> + Unpin),
        pid_rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>,
    ) -> rustix::process::Pid {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                tokio::select! {
                    biased;
                    line = pid_rx.recv() => {
                        let line = line.expect("wrapper stderr should remain open");
                        if let Some(pid) = line.strip_prefix("ACP_TEST_CHILD_PID=") {
                            let pid = pid.parse::<i32>().expect("valid descendant PID");
                            break rustix::process::Pid::from_raw(pid)
                                .expect("nonzero descendant PID");
                        }
                    }
                    result = &mut *connection => {
                        panic!("agent connection exited before reporting descendant PID: {result:?}");
                    }
                }
            }
        })
        .await
        .expect("wrapper should report descendant PID")
    }

    #[cfg(unix)]
    async fn assert_process_exits(pid: rustix::process::Pid) {
        let exited = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while process_is_running(pid) {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .is_ok();
        assert!(exited, "descendant process {pid} remained alive");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn protocol_eof_terminates_a_child_that_does_not_exit() {
        let (agent, mut pid_rx) =
            wrapper_agent("echo ACP_TEST_CHILD_PID=$$ >&2; exec 1>&-; while :; do sleep 30; done");
        let mut connection: futures::future::BoxFuture<'static, Result<(), crate::Error>> =
            Box::pin(Client.v1().connect_to(agent));
        let child_pid = reported_descendant_pid(&mut connection, &mut pid_rx).await;
        let mut cleanup = KillOnDrop(Some(child_pid));

        assert!(process_is_running(child_pid));
        tokio::time::timeout(std::time::Duration::from_secs(5), &mut connection)
            .await
            .expect("protocol shutdown should bound its child-exit wait")
            .expect("clean protocol shutdown should terminate a non-exiting child");
        assert_process_exits(child_pid).await;
        cleanup.disarm();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn protocol_eof_bounds_a_blocked_outgoing_drain() {
        let (agent, mut pid_rx) = wrapper_agent(
            "echo ACP_TEST_CHILD_PID=$$ >&2; exec 1>&-; sleep 30 & child=$!; wait \"$child\"",
        );
        let (channel, connection) = crate::ConnectTo::<Client>::into_channel_and_future(agent);
        let mut connection = connection.expect("AcpAgent owns its process connection");
        let crate::Channel {
            rx: _incoming,
            tx: outgoing,
        } = channel;

        let response = crate::RawJsonRpcMessage::response(
            crate::RawJsonRpcId::Number(1),
            Ok(serde_json::json!({ "payload": "x".repeat(4 * 1024 * 1024) })),
        );
        outgoing
            .unbounded_send(crate::TransportFrame::Single(response))
            .expect("response should be accepted before the connection starts");
        outgoing.close_channel();

        let child_pid = reported_descendant_pid(&mut connection, &mut pid_rx).await;
        let mut cleanup = KillOnDrop(Some(child_pid));

        let error = tokio::time::timeout(std::time::Duration::from_secs(5), &mut connection)
            .await
            .expect("stdout EOF should bound a blocked outgoing drain")
            .expect_err("an undelivered accepted response must not report success");
        let detail = error
            .data
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        assert!(
            detail.contains("pending protocol output did not drain"),
            "the error should identify the blocked outgoing drain: {error:?}"
        );

        assert_process_exits(child_pid).await;
        cleanup.disarm();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn oversized_stdout_line_is_reported_instead_of_the_broken_pipe_exit() {
        // The line does not fit in the pipe, so closing stdout kills the writer.
        let agent = AcpAgent::from_args(["head", "-c", "1000000", "/dev/zero"])
            .unwrap()
            .with_max_line_size(NonZeroUsize::new(64).unwrap());

        let error = Client.v1().connect_to(agent).await.unwrap_err();

        assert_eq!(
            error.data,
            Some("incoming line exceeds the limit of 64 bytes".into())
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_during_eof_diagnostics_kills_the_child() {
        let (mut agent, mut pid_rx) = wrapper_agent(
            "read -r request; exec 1>&-; cat >/dev/null; echo ACP_TEST_CHILD_PID=$$ >&2; exec sleep 30",
        );
        agent.shutdown_timeouts.exit = Duration::from_secs(30);
        let mut connection = Box::pin(Client.v1().connect_with(agent, async |cx| {
            cx.send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await?;
            Ok(())
        }));
        // The PID is emitted only after the supervisor closes stdin and
        // begins waiting for the child to exit.
        let pid = reported_descendant_pid(&mut connection, &mut pid_rx).await;
        let mut cleanup = KillOnDrop(Some(pid));
        drop(connection);
        assert_process_exits(pid).await;
        cleanup.disarm();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_connection_drop_kills_wrapper_descendant() {
        let (agent, mut pid_rx) = wrapper_agent(
            "sleep 30 & child=$!; echo ACP_TEST_CHILD_PID=$child >&2; wait \"$child\"",
        );
        let (_channel, connection) = crate::ConnectTo::<Client>::into_channel_and_future(agent);
        let mut connection = connection.expect("AcpAgent owns its process connection");
        let descendant_pid = reported_descendant_pid(&mut connection, &mut pid_rx).await;
        let mut cleanup = KillOnDrop(Some(descendant_pid));

        assert!(process_is_running(descendant_pid));
        drop(connection);
        assert_process_exits(descendant_pid).await;
        cleanup.disarm();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelling_process_work_kills_the_child_before_decorator_cleanup() {
        use futures::FutureExt as _;

        let (agent, mut pid_rx) = wrapper_agent("echo ACP_TEST_CHILD_PID=$$ >&2; exec sleep 30");
        let (_channel, driver) = crate::ConnectTo::<Client>::into_channel_and_future(agent);
        let mut driver = driver.unwrap();
        let pid = reported_descendant_pid(&mut driver, &mut pid_rx).await;
        let mut cleanup = KillOnDrop(Some(pid));
        let mut decorated = driver.map_future(|work| async {
            drop(work);
            futures::future::pending().await
        });
        assert!((&mut decorated).now_or_never().is_none());
        assert_process_exits(pid).await;
        cleanup.disarm();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_launcher_exit_kills_descendant_before_stderr_wait() {
        let (agent, mut pid_rx) = wrapper_agent(
            "sh -c 'trap \"\" HUP; exec sleep 30' >/dev/null & child=$!; echo ACP_TEST_CHILD_PID=$child >&2; exit 17",
        );
        let (_channel, connection) = crate::ConnectTo::<Client>::into_channel_and_future(agent);
        let mut connection = connection.expect("AcpAgent owns its process connection");
        let descendant_pid = reported_descendant_pid(&mut connection, &mut pid_rx).await;
        let mut cleanup = KillOnDrop(Some(descendant_pid));

        let result = tokio::time::timeout(std::time::Duration::from_secs(5), &mut connection)
            .await
            .expect("connection should observe the launcher exit");
        let error = result.expect_err("nonzero launcher exit should be an error");
        let detail = error
            .data
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        assert!(
            detail.contains("ACP_TEST_CHILD_PID="),
            "launcher stderr should be preserved: {error:?}"
        );
        assert_process_exits(descendant_pid).await;
        cleanup.disarm();
    }

    /// Files a shutdown-test agent script uses to report its PID and whether
    /// its `TERM` trap ran. Removed on drop.
    #[cfg(unix)]
    struct ShutdownMarkers {
        dir: PathBuf,
    }

    #[cfg(unix)]
    impl ShutdownMarkers {
        fn new(name: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "acp-shutdown-{name}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self { dir }
        }

        fn pid_path(&self) -> PathBuf {
            self.dir.join("pid")
        }

        fn term_path(&self) -> PathBuf {
            self.dir.join("term")
        }

        /// An agent running `script` as `sh -c script sh <pid file> <term file>`.
        ///
        /// Scripts install their `TERM` trap before writing the PID file, since
        /// [`shut_down_once_started`] starts shutdown as soon as that file exists.
        fn agent(&self, script: &str, timeouts: ShutdownTimeouts) -> AcpAgent {
            let mut agent = AcpAgent::from_args([
                "/bin/sh",
                "-c",
                script,
                "sh",
                self.pid_path().to_str().unwrap(),
                self.term_path().to_str().unwrap(),
            ])
            .unwrap();
            agent.shutdown_timeouts = timeouts;
            agent
        }

        fn pid(&self) -> rustix::process::Pid {
            let pid = std::fs::read_to_string(self.pid_path()).expect("agent wrote its PID");
            rustix::process::Pid::from_raw(pid.trim().parse().unwrap()).unwrap()
        }

        fn received_sigterm(&self) -> bool {
            self.term_path().exists()
        }
    }

    #[cfg(unix)]
    impl Drop for ShutdownMarkers {
        fn drop(&mut self) {
            let _result = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// Connects to `agent`, waits until its script has started (written its
    /// PID), then ends the protocol from the client side. Returns the result
    /// and how long shutdown took after the foreground returned.
    #[cfg(unix)]
    async fn shut_down_once_started(
        agent: AcpAgent,
        markers: &ShutdownMarkers,
    ) -> (Result<(), crate::Error>, Duration) {
        let pid_path = markers.pid_path();
        let (stopped_tx, stopped_rx) = futures::channel::oneshot::channel();
        let connection = Client.v1().connect_with(agent, async move |_cx| {
            while !pid_path.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let _sent = stopped_tx.send(std::time::Instant::now());
            Ok(())
        });
        let result = tokio::time::timeout(Duration::from_secs(10), connection)
            .await
            .expect("agent shutdown should be bounded");
        let stopped = stopped_rx.await.expect("the foreground ran");
        (result, stopped.elapsed())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn graceful_shutdown_child_exiting_on_stdin_eof_never_receives_sigterm() {
        let markers = ShutdownMarkers::new("eof");
        let agent = markers.agent(
            r#"trap 'echo term > "$2"' TERM; echo $$ > "$1"; cat >/dev/null; echo eof > "$1.eof"; exit 0"#,
            ShutdownTimeouts {
                exit: Duration::from_secs(5),
                terminate: Duration::from_secs(5),
            },
        );

        let (result, elapsed) = shut_down_once_started(agent, &markers).await;

        result.expect("an agent that exits on stdin EOF shuts down cleanly");
        assert!(
            elapsed < Duration::from_secs(5),
            "the agent should exit on stdin EOF, not after the grace period ({elapsed:?})"
        );
        assert!(!markers.received_sigterm(), "the agent received SIGTERM");
        assert!(
            markers.dir.join("pid.eof").exists(),
            "the agent should have read EOF on its stdin"
        );
        assert_process_exits(markers.pid()).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn graceful_shutdown_sigterms_child_ignoring_stdin_eof() {
        let markers = ShutdownMarkers::new("term");
        let agent = markers.agent(
            r#"trap 'echo term > "$2"; exit 0' TERM; echo $$ > "$1"; while :; do sleep 1; done"#,
            ShutdownTimeouts {
                exit: Duration::from_millis(200),
                terminate: Duration::from_secs(5),
            },
        );

        let (result, elapsed) = shut_down_once_started(agent, &markers).await;
        let pid = markers.pid();
        let mut cleanup = KillOnDrop(Some(pid));

        result.expect("an agent stopped by SIGTERM shuts down cleanly");
        assert!(markers.received_sigterm(), "the agent did not get SIGTERM");
        assert!(
            elapsed < Duration::from_secs(5),
            "the agent should exit on SIGTERM, not wait for SIGKILL ({elapsed:?})"
        );
        assert_process_exits(pid).await;
        cleanup.disarm();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn graceful_shutdown_sigkills_child_ignoring_sigterm() {
        let markers = ShutdownMarkers::new("kill");
        // The trap records SIGTERM without exiting. The shell runs it only when
        // the current `sleep` ends, and a `sleep` that is just starting can miss
        // the signal, so each one is much shorter than the terminate window. The
        // trap is installed before the PID is written, so shutdown cannot start
        // before it.
        let agent = markers.agent(
            r#"trap 'echo term > "$2"' TERM; echo $$ > "$1"; while :; do sleep 0.1; done"#,
            ShutdownTimeouts {
                exit: Duration::from_millis(100),
                terminate: Duration::from_secs(1),
            },
        );

        let (result, elapsed) = shut_down_once_started(agent, &markers).await;
        let pid = markers.pid();
        let mut cleanup = KillOnDrop(Some(pid));

        result.expect("an agent killed during shutdown is not an error");
        assert!(markers.received_sigterm(), "SIGTERM should precede SIGKILL");
        assert!(
            elapsed >= Duration::from_millis(1100),
            "SIGKILL should wait for the SIGTERM grace period ({elapsed:?})"
        );
        assert_process_exits(pid).await;
        cleanup.disarm();
    }

    #[test]
    fn test_parse_simple_command() {
        let agent = AcpAgent::from_str("python agent.py").unwrap();
        let config = agent.config();
        assert_eq!(config.command(), Path::new("python"));
        assert_eq!(config.arguments(), ["agent.py"]);
        assert!(config.environment().is_empty());
    }

    #[test]
    fn test_parse_environment_from_args() {
        let agent =
            AcpAgent::from_args(["RUST_LOG=debug", "NO_COLOR=1", "python", "agent.py"]).unwrap();
        let config = agent.config();

        assert_eq!(config.command(), Path::new("python"));
        assert_eq!(config.arguments(), ["agent.py"]);
        assert_eq!(
            config.environment(),
            &BTreeMap::from([
                ("NO_COLOR".to_owned(), "1".to_owned()),
                ("RUST_LOG".to_owned(), "debug".to_owned()),
            ])
        );
    }

    #[test]
    fn test_new_accepts_agent_configuration() {
        let config = AcpAgentConfig::new("/usr/bin/agent")
            .arg("--verbose")
            .env("RUST_LOG", "debug");
        let agent = AcpAgent::new(config.clone());

        assert_eq!(agent.into_config(), config);
    }

    #[test]
    fn test_parse_command_with_args() {
        let agent = AcpAgent::from_str("node server.js --port 8080 --verbose").unwrap();
        let config = agent.config();
        assert_eq!(config.command(), Path::new("node"));
        assert_eq!(
            config.arguments(),
            ["server.js", "--port", "8080", "--verbose"]
        );
        assert!(config.environment().is_empty());
    }

    #[test]
    fn test_parse_command_with_quotes() {
        let agent = AcpAgent::from_str(r#"python "my agent.py" --name "Test Agent""#).unwrap();
        let config = agent.into_config();
        assert_eq!(config.command(), Path::new("python"));
        assert_eq!(config.arguments(), ["my agent.py", "--name", "Test Agent"]);
        assert!(config.environment().is_empty());
    }

    #[test]
    fn test_parse_json_config() {
        let json = r#"{
            "command": "/usr/bin/python",
            "args": ["agent.py", "--verbose"],
            "env": {"RUST_LOG": "debug"}
        }"#;
        let agent = AcpAgent::from_str(json).unwrap();
        let config = agent.config();
        assert_eq!(config.command(), Path::new("/usr/bin/python"));
        assert_eq!(config.arguments(), ["agent.py", "--verbose"]);
        assert_eq!(
            config.environment().get("RUST_LOG").map(String::as_str),
            Some("debug")
        );
    }

    #[test]
    fn test_config_json_round_trip() {
        let config = AcpAgentConfig::new("agent")
            .args(["--mode", "fast"])
            .envs([("RUST_LOG", "debug"), ("NO_COLOR", "1")]);

        let json = serde_json::to_value(&config).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "command": "agent",
                "args": ["--mode", "fast"],
                "env": {
                    "NO_COLOR": "1",
                    "RUST_LOG": "debug"
                }
            })
        );
        assert_eq!(
            serde_json::from_value::<AcpAgentConfig>(json).unwrap(),
            config
        );
    }

    #[test]
    fn test_config_json_defaults_and_omits_empty_collections() {
        let config = serde_json::from_value::<AcpAgentConfig>(serde_json::json!({
            "command": "agent"
        }))
        .unwrap();

        assert_eq!(config.arguments(), &[] as &[String]);
        assert!(config.environment().is_empty());
        assert_eq!(
            serde_json::to_value(config).unwrap(),
            serde_json::json!({ "command": "agent" })
        );
    }

    #[test]
    fn test_reject_mcp_server_json() {
        let json = r#"{
            "type": "stdio",
            "name": "my-agent",
            "command": "/usr/bin/python",
            "args": ["agent.py"],
            "env": []
        }"#;
        let error = AcpAgent::from_str(json).unwrap_err();
        assert!(
            error
                .data
                .as_ref()
                .and_then(serde_json::Value::as_str)
                .is_some_and(|message| message.contains("unknown field")),
            "unexpected error: {error:?}"
        );
    }
}
