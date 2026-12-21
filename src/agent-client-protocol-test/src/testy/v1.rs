//! The protocol v1 Testy agent.

use super::{TestyCommand, TestyScenario, parse_command};
use agent_client_protocol::v1::{ConnectionTo, Responder, SentRequest};

use agent_client_protocol::v1::schema::{
    AgentAuthCapabilities, AgentCapabilities, AudioContent, AuthMethod, AuthMethodAgent,
    AuthenticateRequest, AuthenticateResponse, AvailableCommand, AvailableCommandInput,
    AvailableCommandsUpdate, CancelNotification, CloseSessionRequest, CloseSessionResponse,
    ConfigOptionUpdate, ContentBlock, ContentChunk, Cost, CreateTerminalRequest, CurrentModeUpdate,
    DeleteSessionRequest, DeleteSessionResponse, Diff, EmbeddedResource, EmbeddedResourceResource,
    HttpHeader, ImageContent, InitialSessionConfigOption, InitializeRequest, InitializeResponse,
    ListSessionsRequest, ListSessionsResponse, LoadSessionRequest, LoadSessionResponse,
    LogoutCapabilities, LogoutRequest, LogoutResponse, McpCapabilities, McpServer, MessageId,
    NewSessionRequest, NewSessionResponse, PermissionOption, PermissionOptionKind, Plan, PlanEntry,
    PlanEntryPriority, PlanEntryStatus, PromptCapabilities, PromptRequest, PromptResponse,
    ReadTextFileRequest, RequestPermissionRequest, ResourceLink, ResumeSessionRequest,
    ResumeSessionResponse, SessionAdditionalDirectoriesCapabilities, SessionCapabilities,
    SessionCloseCapabilities, SessionConfigId, SessionConfigOption, SessionConfigSelectOption,
    SessionConfigValueId, SessionDeleteCapabilities, SessionId, SessionInfo, SessionInfoUpdate,
    SessionListCapabilities, SessionMode, SessionModeId, SessionModeState, SessionNotification,
    SessionOptionsCapabilities, SessionOptionsRequest, SessionOptionsResponse,
    SessionResumeCapabilities, SessionUpdate, SetSessionConfigOptionRequest,
    SetSessionConfigOptionResponse, SetSessionModeRequest, SetSessionModeResponse, StopReason,
    Terminal, TerminalId, TerminalOutputRequest, TextContent, TextResourceContents, ToolCall,
    ToolCallContent, ToolCallLocation, ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields,
    ToolKind, UnstructuredCommandInput, UsageUpdate, WriteTextFileRequest,
};
use agent_client_protocol::v1::schema::{
    CompleteElicitationNotification, CreateElicitationRequest, ElicitationAction,
    ElicitationCapabilities, ElicitationFormMode, ElicitationRequestScope, ElicitationSchema,
    ElicitationSessionScope, ElicitationUrlMode, MultiSelectPropertySchema, RequestId,
    StringPropertySchema,
};
use agent_client_protocol::{Agent, Client, ConnectTo, JsonRpcRequest};
use anyhow::Result;
use std::collections::{BTreeMap, HashMap, HashSet, hash_map::Entry};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

const TESTY_AGENT_AUTH_METHOD_ID: &str = "testy-agent-auth";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionLifecycle {
    Active,
    Closed,
    /// Retain cancellation state until the last active prompt finishes.
    Deleting,
}

/// Session data retained for previews and restores.
#[derive(Clone, Debug)]
struct SessionData {
    cwd: PathBuf,
    additional_directories: Vec<PathBuf>,
    mcp_servers: Vec<McpServer>,
    current_mode_id: SessionModeId,
    verbosity: SessionConfigValueId,
    title: String,
    updated_at: String,
    cancelled: bool,
    pending_cancel_status: bool,
    lifecycle: SessionLifecycle,
    active_prompts: u64,
}

#[derive(Debug)]
struct TestyState {
    sessions: HashMap<SessionId, SessionData>,
    next_session_id: u64,
    next_message_id: u64,
    next_tool_call_id: u64,
    authenticated_methods: HashSet<String>,
    client_elicitation_capabilities: Option<ElicitationCapabilities>,
}

impl TestyState {
    fn active_session_mut(&mut self, id: &SessionId) -> Option<&mut SessionData> {
        self.sessions
            .get_mut(id)
            .filter(|session| session.lifecycle == SessionLifecycle::Active)
    }
}

impl Default for TestyState {
    fn default() -> Self {
        Self {
            sessions: HashMap::new(),
            next_session_id: 1,
            next_message_id: 1,
            next_tool_call_id: 1,
            authenticated_methods: HashSet::new(),
            client_elicitation_capabilities: None,
        }
    }
}

/// A deterministic ACP v1 Agent for testing Clients.
///
/// Connect with [`Client.v1()`](Client::v1) and send a [`TestyCommand`] as
/// prompt text. Testy also recognizes short commands such as `full` and
/// `callbacks`. Other text runs [`TestyCommand::Greet`].
///
/// Send a [`SessionOptionsRequest`] to preview the mode and `verbosity`
/// without opening a session. Closing a session preserves its settings
/// for later previews, loads and resumes. Deleting it clears them.
#[derive(Clone, Debug)]
pub struct Testy {
    state: Arc<Mutex<TestyState>>,
    cancel_notify: Arc<Notify>,
}

impl Testy {
    /// Creates a v1 test agent with no sessions or authenticated methods.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(TestyState::default())),
            cancel_notify: Arc::new(Notify::new()),
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, TestyState> {
        self.state.lock().expect("testy state lock poisoned")
    }

    fn session_options(
        &self,
        request: SessionOptionsRequest,
    ) -> Result<SessionOptionsResponse, agent_client_protocol::Error> {
        validate_workspace_paths(&request.cwd, &request.additional_directories)?;
        let Some(id) = request.session_id else {
            return Ok(SessionData::new(request.cwd).options());
        };
        let state = self.lock_state();
        let session = state
            .sessions
            .get(&id)
            .ok_or_else(|| session_not_found(&id))?;
        session.ensure_restorable(&id, &request.cwd)?;
        Ok(session.options())
    }

    // Tests can load or resume a chosen ID without creating a session first.
    // Only those requests and session/new create entries. A preview never does.
    fn open_session(
        &self,
        session_id: Option<SessionId>,
        cwd: PathBuf,
        additional_directories: Vec<PathBuf>,
        mcp_servers: Vec<McpServer>,
        config_options: &[InitialSessionConfigOption],
    ) -> Result<(SessionId, SessionOptionsResponse), agent_client_protocol::Error> {
        validate_workspace_paths(&cwd, &additional_directories)?;
        // Reject duplicates before allocating an ID or changing a saved session.
        let mut seen_ids = HashSet::new();
        let mut verbosity = None;
        for option in config_options {
            if !seen_ids.insert(&option.config_id) {
                return Err(invalid_params(format!(
                    "duplicate config option `{}`",
                    option.config_id
                )));
            }
            if is_supported_config_id(&option.config_id) {
                verbosity = option
                    .value
                    .as_value_id()
                    .filter(|id| is_supported_verbosity(id));
            }
        }

        let mut state = self.lock_state();
        let session_id = session_id.unwrap_or_else(|| {
            loop {
                let id = SessionId::new(format!("testy-session-{}", state.next_session_id));
                state.next_session_id += 1;
                if !state.sessions.contains_key(&id) {
                    break id;
                }
            }
        });
        let session = match state.sessions.entry(session_id.clone()) {
            Entry::Vacant(entry) => entry.insert(SessionData::new(cwd)),
            Entry::Occupied(entry) => {
                let session = entry.into_mut();
                session.ensure_restorable(&session_id, &cwd)?;
                session.lifecycle = SessionLifecycle::Active;
                session
            }
        };
        session.additional_directories = additional_directories;
        session.mcp_servers = mcp_servers;
        if let Some(value) = verbosity {
            session.verbosity = value.clone();
        }
        Ok((session_id, session.options()))
    }

    fn next_message_id(&self, prefix: &str) -> MessageId {
        let mut state = self.lock_state();
        let message_id = MessageId::new(format!("{prefix}-{}", state.next_message_id));
        state.next_message_id += 1;
        message_id
    }

    fn next_tool_call_id(&self, prefix: &str) -> String {
        let mut state = self.lock_state();
        let tool_call_id = format!("{prefix}-{}", state.next_tool_call_id);
        state.next_tool_call_id += 1;
        tool_call_id
    }

    fn get_session(
        &self,
        session_id: &SessionId,
    ) -> Result<SessionData, agent_client_protocol::Error> {
        self.lock_state()
            .sessions
            .get(session_id)
            .cloned()
            .ok_or_else(|| session_not_found(session_id))
    }

    fn begin_prompt(&self, session_id: &SessionId) -> Result<(), agent_client_protocol::Error> {
        let mut state = self.lock_state();
        let session = state
            .active_session_mut(session_id)
            .ok_or_else(|| session_not_found(session_id))?;
        session.active_prompts += 1;
        Ok(())
    }

    fn finish_prompt(&self, session_id: &SessionId, stop_reason: StopReason) -> StopReason {
        let mut state = self.lock_state();
        let Some(session) = state.sessions.get_mut(session_id) else {
            return StopReason::Cancelled;
        };
        let cancelled = session.cancelled || session.lifecycle != SessionLifecycle::Active;
        session.active_prompts = session.active_prompts.saturating_sub(1);
        if session.active_prompts == 0 {
            session.cancelled = false;
            if session.lifecycle == SessionLifecycle::Deleting {
                state.sessions.remove(session_id);
            }
        }
        if cancelled {
            StopReason::Cancelled
        } else {
            stop_reason
        }
    }

    fn get_mcp_servers(&self, session_id: &SessionId) -> Option<Vec<McpServer>> {
        self.lock_state()
            .sessions
            .get(session_id)
            .map(|session| session.mcp_servers.clone())
    }

    fn mark_cancelled(&self, session_id: &SessionId) {
        let mut state = self.lock_state();
        let Some(session) = state.active_session_mut(session_id) else {
            return;
        };
        if session.active_prompts == 0 {
            session.pending_cancel_status = true;
            return;
        }
        session.cancelled = true;
        drop(state);
        self.cancel_notify.notify_waiters();
    }

    fn is_cancelled(&self, session_id: &SessionId) -> bool {
        self.lock_state()
            .sessions
            .get(session_id)
            .is_some_and(|session| {
                session.cancelled || session.lifecycle != SessionLifecycle::Active
            })
    }

    fn take_cancelled(&self, session_id: &SessionId) -> bool {
        let mut state = self.lock_state();
        let Some(session) = state.sessions.get_mut(session_id) else {
            return false;
        };
        let cancelled = session.cancelled || session.pending_cancel_status;
        session.pending_cancel_status = false;
        if session.active_prompts <= 1 {
            session.cancelled = false;
        }
        cancelled
    }

    async fn wait_for_cancelled(&self, session_id: &SessionId) {
        let notified = self.cancel_notify.notified();
        tokio::pin!(notified);
        loop {
            notified.as_mut().enable();
            if self.is_cancelled(session_id) {
                return;
            }
            notified.as_mut().await;
            notified.set(self.cancel_notify.notified());
        }
    }

    fn agent_capabilities() -> AgentCapabilities {
        AgentCapabilities::new()
            .load_session(true)
            .prompt_capabilities(
                PromptCapabilities::new()
                    .image(true)
                    .audio(true)
                    .embedded_context(true),
            )
            .mcp_capabilities(McpCapabilities::new().http(true))
            .session_capabilities(
                SessionCapabilities::new()
                    .list(SessionListCapabilities::new())
                    .options(SessionOptionsCapabilities::new())
                    .delete(SessionDeleteCapabilities::new())
                    .additional_directories(SessionAdditionalDirectoriesCapabilities::new())
                    .resume(SessionResumeCapabilities::new())
                    .close(SessionCloseCapabilities::new()),
            )
            .auth(AgentAuthCapabilities::new().logout(LogoutCapabilities::new()))
    }

    fn auth_methods() -> Vec<AuthMethod> {
        vec![AuthMethod::Agent(
            AuthMethodAgent::new(TESTY_AGENT_AUTH_METHOD_ID, "Testy agent auth")
                .description("Deterministic no-op authentication for ACP client testing"),
        )]
    }

    fn handle_initialize(
        &self,
        request: InitializeRequest,
        responder: Responder<InitializeResponse>,
    ) -> Result<(), agent_client_protocol::Error> {
        self.lock_state()
            .client_elicitation_capabilities
            .clone_from(&request.client_capabilities.elicitation);

        responder.respond(
            InitializeResponse::new(request.protocol_version)
                .agent_capabilities(Testy::agent_capabilities())
                .auth_methods(Testy::auth_methods()),
        )
    }

    fn client_supports_form_elicitation(&self) -> bool {
        self.lock_state()
            .client_elicitation_capabilities
            .as_ref()
            .is_some_and(ElicitationCapabilities::supports_form)
    }

    fn client_supports_url_elicitation(&self) -> bool {
        self.lock_state()
            .client_elicitation_capabilities
            .as_ref()
            .is_some_and(ElicitationCapabilities::supports_url)
    }

    fn handle_authenticate(
        &self,
        request: AuthenticateRequest,
        responder: Responder<AuthenticateResponse>,
    ) -> Result<(), agent_client_protocol::Error> {
        let method_id = request.method_id.to_string();
        if method_id != TESTY_AGENT_AUTH_METHOD_ID {
            return responder.respond_with_error(invalid_params(format!(
                "unsupported auth method `{method_id}`; supported methods: {TESTY_AGENT_AUTH_METHOD_ID}",
            )));
        }
        self.lock_state().authenticated_methods.insert(method_id);
        responder.respond(AuthenticateResponse::new())
    }

    fn handle_logout(
        &self,
        responder: Responder<LogoutResponse>,
    ) -> Result<(), agent_client_protocol::Error> {
        self.lock_state().authenticated_methods.clear();
        responder.respond(LogoutResponse::new())
    }

    fn handle_list_sessions(
        &self,
        request: ListSessionsRequest,
        responder: Responder<ListSessionsResponse>,
    ) -> Result<(), agent_client_protocol::Error> {
        // Testy lists active sessions in one page and never issues a
        // `nextCursor`, so any cursor a client sends is invalid.
        if let Some(cursor) = &request.cursor {
            return responder.respond_with_error(invalid_params(format!(
                "invalid session/list cursor `{cursor}`"
            )));
        }
        let mut sessions = self
            .lock_state()
            .sessions
            .iter()
            .filter(|(_, session)| {
                session.lifecycle == SessionLifecycle::Active
                    && request.cwd.as_ref().is_none_or(|cwd| cwd == &session.cwd)
            })
            .map(|(session_id, session)| {
                SessionInfo::new(session_id.clone(), session.cwd.clone())
                    .additional_directories(session.additional_directories.clone())
                    .title(session.title.clone())
                    .updated_at(session.updated_at.clone())
            })
            .collect::<Vec<_>>();
        sessions.sort_by(|left, right| left.session_id.0.cmp(&right.session_id.0));
        responder.respond(ListSessionsResponse::new(sessions))
    }

    fn handle_delete_session(
        &self,
        request: DeleteSessionRequest,
        responder: Responder<DeleteSessionResponse>,
    ) -> Result<(), agent_client_protocol::Error> {
        let mut state = self.lock_state();
        if let Some(session) = state.sessions.get_mut(&request.session_id) {
            if session.active_prompts == 0 {
                state.sessions.remove(&request.session_id);
            } else {
                session.lifecycle = SessionLifecycle::Deleting;
                self.cancel_notify.notify_waiters();
            }
        }
        responder.respond(DeleteSessionResponse::new())
    }

    fn handle_close_session(
        &self,
        request: CloseSessionRequest,
        responder: Responder<CloseSessionResponse>,
    ) -> Result<(), agent_client_protocol::Error> {
        if let Some(session) = self.lock_state().active_session_mut(&request.session_id) {
            // Keep the mode and verbosity for previews and later restores.
            session.lifecycle = SessionLifecycle::Closed;
            session.mcp_servers.clear();
            session.pending_cancel_status = false;
            session.cancelled = session.active_prompts > 0;
            self.cancel_notify.notify_waiters();
        }
        responder.respond(CloseSessionResponse::new())
    }

    fn handle_set_mode(
        &self,
        request: SetSessionModeRequest,
        responder: Responder<SetSessionModeResponse>,
    ) -> Result<(), agent_client_protocol::Error> {
        if !is_supported_mode_id(&request.mode_id) {
            return responder.respond_with_error(invalid_params(format!(
                "unsupported mode `{}`; supported modes: chat, plan",
                request.mode_id
            )));
        }

        let mut state = self.lock_state();
        let Some(session) = state.active_session_mut(&request.session_id) else {
            return responder.respond_with_error(session_not_found(&request.session_id));
        };
        session.current_mode_id = request.mode_id;
        responder.respond(SetSessionModeResponse::new())
    }

    fn handle_set_config_option(
        &self,
        request: SetSessionConfigOptionRequest,
        responder: Responder<SetSessionConfigOptionResponse>,
    ) -> Result<(), agent_client_protocol::Error> {
        if !is_supported_config_id(&request.config_id) {
            return responder.respond_with_error(invalid_params(format!(
                "unsupported config option `{}`; supported config options: verbosity",
                request.config_id
            )));
        }

        let Some(selected_value) = request.value.as_value_id() else {
            return responder.respond_with_error(invalid_params("verbosity requires a value ID"));
        };
        if !is_supported_verbosity(selected_value) {
            return responder.respond_with_error(invalid_params(format!(
                "unsupported verbosity value `{selected_value}`; supported values: brief, normal, verbose",
            )));
        }

        let config_options = {
            let mut state = self.lock_state();
            let Some(session) = state.active_session_mut(&request.session_id) else {
                return responder.respond_with_error(session_not_found(&request.session_id));
            };
            session.verbosity = selected_value.clone();
            session.config_options()
        };
        responder.respond(SetSessionConfigOptionResponse::new(config_options))
    }

    async fn process_prompt(
        &self,
        request: PromptRequest,
        responder: Responder<PromptResponse>,
        connection: ConnectionTo<Client>,
    ) -> Result<(), agent_client_protocol::Error> {
        let session_id = request.session_id.clone();
        let input_text = extract_text_from_prompt(&request.prompt);

        let command = parse_command(&input_text);

        let prompt_result: Result<(String, StopReason), agent_client_protocol::Error> =
            match command {
                TestyCommand::Help => Ok((help_text(), StopReason::EndTurn)),

                TestyCommand::Greet => Ok(("Hello, world!".to_string(), StopReason::EndTurn)),

                TestyCommand::Echo { message } => Ok((message, StopReason::EndTurn)),

                TestyCommand::RunScenario { scenario } => {
                    self.run_scenario(&session_id, scenario, &request.prompt, &connection)
                        .await
                }

                TestyCommand::CallTool {
                    server,
                    tool,
                    params,
                } => Ok(
                    match self
                        .execute_tool_call(&session_id, &server, &tool, params)
                        .await
                    {
                        Ok(result) => (format!("OK: {result}"), StopReason::EndTurn),
                        Err(e) => (format!("ERROR: {e}"), StopReason::EndTurn),
                    },
                ),

                TestyCommand::ListTools { server } => {
                    Ok(match self.list_tools(&session_id, &server).await {
                        Ok(tools) => (format!("Available tools:\n{tools}"), StopReason::EndTurn),
                        Err(e) => (format!("ERROR: {e}"), StopReason::EndTurn),
                    })
                }
            };

        let (response_text, stop_reason) = match prompt_result {
            Ok(response) => response,
            Err(error) => {
                self.finish_prompt(&session_id, StopReason::EndTurn);
                return responder.respond_with_error(error);
            }
        };
        let stop_reason = self.finish_prompt(&session_id, stop_reason);
        if !matches!(stop_reason, StopReason::Cancelled) {
            let message_id = self.next_message_id(stop_reason_message_id_prefix(stop_reason));
            send_session_update(
                &connection,
                &session_id,
                SessionUpdate::AgentMessageChunk(
                    ContentChunk::new(response_text.clone().into()).message_id(message_id),
                ),
            )?;
        }

        responder.respond(PromptResponse::new(stop_reason))
    }

    async fn run_scenario(
        &self,
        session_id: &SessionId,
        scenario: TestyScenario,
        prompt: &[ContentBlock],
        connection: &ConnectionTo<Client>,
    ) -> Result<(String, StopReason), agent_client_protocol::Error> {
        let mut report = Vec::new();
        self.run_scenario_inner(session_id, scenario, prompt, connection, &mut report)
            .await?;
        let stop_reason = if report.iter().any(|line| {
            matches!(
                line.as_str(),
                "cancel_status: cancelled" | "wait_for_cancel: cancelled"
            )
        }) {
            StopReason::Cancelled
        } else {
            StopReason::EndTurn
        };
        Ok((report.join("\n"), stop_reason))
    }

    async fn run_scenario_inner(
        &self,
        session_id: &SessionId,
        scenario: TestyScenario,
        prompt: &[ContentBlock],
        connection: &ConnectionTo<Client>,
        report: &mut Vec<String>,
    ) -> Result<(), agent_client_protocol::Error> {
        report.push(format!("scenario: {}", scenario.name()));
        match scenario {
            TestyScenario::SessionUpdates => {
                self.emit_session_updates(session_id, connection)?;
                self.emit_content_updates(session_id, prompt, connection)?;
                self.emit_tool_call_updates(session_id, connection, None)?;
                report.push("session_updates: sent".to_string());
            }
            TestyScenario::Content => {
                self.emit_content_updates(session_id, prompt, connection)?;
                report.push(format!("content_blocks: {}", prompt.len()));
            }
            TestyScenario::ToolCalls => {
                self.emit_tool_call_updates(session_id, connection, None)?;
                report.push("tool_calls: sent".to_string());
            }
            TestyScenario::Callbacks => {
                self.exercise_client_callbacks(session_id, connection, report)
                    .await?;
                if !self.is_cancelled(session_id) {
                    self.exercise_elicitations(session_id, connection, report)
                        .await?;
                }
            }
            TestyScenario::Elicitations => {
                if self.is_cancelled(session_id) {
                    report.push("elicitations: cancelled".to_string());
                } else {
                    self.exercise_elicitations(session_id, connection, report)
                        .await?;
                }
            }
            TestyScenario::CancelStatus => {
                if self.take_cancelled(session_id) {
                    report.push("cancel_status: cancelled".to_string());
                } else {
                    report.push("cancel_status: not_cancelled".to_string());
                }
            }
            TestyScenario::WaitForCancel => {
                self.wait_for_cancelled(session_id).await;
                report.push("wait_for_cancel: cancelled".to_string());
            }
            TestyScenario::Full => {
                self.emit_session_updates(session_id, connection)?;
                report.push("session_updates: sent".to_string());
                self.emit_content_updates(session_id, prompt, connection)?;
                report.push(format!("content_blocks: {}", prompt.len()));
                let terminal_id = self
                    .create_terminal_for_tool_content(session_id, connection, report)
                    .await?;
                if self.is_cancelled(session_id) {
                    if let Some(terminal_id) = terminal_id {
                        self.release_terminal_for_tool_content(
                            session_id,
                            connection,
                            terminal_id,
                            report,
                        )
                        .await?;
                    }
                    report.push("full: cancelled".to_string());
                    return Ok(());
                }
                let terminal_id_text = terminal_id.as_ref().map(ToString::to_string);
                self.emit_tool_call_updates(session_id, connection, terminal_id_text.as_deref())?;
                report.push("tool_calls: sent".to_string());
                if let Some(terminal_id) = terminal_id {
                    self.release_terminal_for_tool_content(
                        session_id,
                        connection,
                        terminal_id,
                        report,
                    )
                    .await?;
                }
                if self.is_cancelled(session_id) {
                    report.push("full: cancelled".to_string());
                    return Ok(());
                }
                self.exercise_client_callbacks(session_id, connection, report)
                    .await?;
                if !self.is_cancelled(session_id) {
                    self.exercise_elicitations(session_id, connection, report)
                        .await?;
                }
                if self.take_cancelled(session_id) {
                    report.push("cancel_status: cancelled".to_string());
                } else {
                    report.push("cancel_status: not_cancelled".to_string());
                }
            }
        }
        Ok(())
    }

    fn emit_session_updates(
        &self,
        session_id: &SessionId,
        connection: &ConnectionTo<Client>,
    ) -> Result<(), agent_client_protocol::Error> {
        let session = self.get_session(session_id)?;

        send_session_update(
            connection,
            session_id,
            SessionUpdate::SessionInfoUpdate(
                SessionInfoUpdate::new()
                    .title("Testy deterministic session")
                    .updated_at("2026-01-01T00:00:00Z"),
            ),
        )?;
        send_session_update(
            connection,
            session_id,
            SessionUpdate::CurrentModeUpdate(CurrentModeUpdate::new(
                session.current_mode_id.clone(),
            )),
        )?;
        send_session_update(
            connection,
            session_id,
            SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(session.config_options())),
        )?;
        send_session_update(
            connection,
            session_id,
            SessionUpdate::AvailableCommandsUpdate(AvailableCommandsUpdate::new(
                available_commands(),
            )),
        )?;
        send_session_update(
            connection,
            session_id,
            SessionUpdate::UsageUpdate(UsageUpdate::new(128, 4096).cost(Cost::new(0.0, "USD"))),
        )
    }

    fn emit_content_updates(
        &self,
        session_id: &SessionId,
        prompt: &[ContentBlock],
        connection: &ConnectionTo<Client>,
    ) -> Result<(), agent_client_protocol::Error> {
        let cwd = self.get_session(session_id)?.cwd;
        let prompt_summary = format!("received {} prompt content block(s)", prompt.len());
        send_session_update(
            connection,
            session_id,
            SessionUpdate::UserMessageChunk(
                ContentChunk::new(prompt_summary.into())
                    .message_id(self.next_message_id("testy-user-message")),
            ),
        )?;
        send_session_update(
            connection,
            session_id,
            SessionUpdate::AgentThoughtChunk(
                ContentChunk::new("thinking deterministically".into())
                    .message_id(self.next_message_id("testy-thought-message")),
            ),
        )?;
        send_session_update(
            connection,
            session_id,
            SessionUpdate::AgentMessageChunk(
                ContentChunk::new("text content block".into())
                    .message_id(self.next_message_id("testy-content-text")),
            ),
        )?;
        send_session_update(
            connection,
            session_id,
            SessionUpdate::AgentMessageChunk(
                ContentChunk::new(ContentBlock::Image(
                    ImageContent::new(
                        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/p9sAAAAASUVORK5CYII=",
                        "image/png",
                    )
                    .uri(file_uri(&cwd.join("testy-pixel.png"))),
                ))
                .message_id(self.next_message_id("testy-content-image")),
            ),
        )?;
        send_session_update(
            connection,
            session_id,
            SessionUpdate::AgentMessageChunk(
                ContentChunk::new(ContentBlock::Audio(AudioContent::new(
                    "UklGRiQAAABXQVZFZm10IBAAAAABAAEAESsAACJWAAACABAAZGF0YQAAAAA=",
                    "audio/wav",
                )))
                .message_id(self.next_message_id("testy-content-audio")),
            ),
        )?;
        send_session_update(
            connection,
            session_id,
            SessionUpdate::AgentMessageChunk(
                ContentChunk::new(ContentBlock::ResourceLink(
                    ResourceLink::new(
                        "Testy reference",
                        file_uri(&cwd.join("testy-reference.txt")),
                    )
                    .description("A deterministic resource link emitted by Testy")
                    .mime_type("text/plain"),
                ))
                .message_id(self.next_message_id("testy-resource-message")),
            ),
        )?;
        send_session_update(
            connection,
            session_id,
            SessionUpdate::AgentMessageChunk(
                ContentChunk::new(ContentBlock::Resource(EmbeddedResource::new(
                    EmbeddedResourceResource::TextResourceContents(
                        TextResourceContents::new(
                            "embedded resource text from testy",
                            file_uri(&cwd.join("testy-embedded.txt")),
                        )
                        .mime_type("text/plain"),
                    ),
                )))
                .message_id(self.next_message_id("testy-content-resource")),
            ),
        )
    }

    fn emit_tool_call_updates(
        &self,
        session_id: &SessionId,
        connection: &ConnectionTo<Client>,
        terminal_id: Option<&str>,
    ) -> Result<(), agent_client_protocol::Error> {
        let cwd = self.get_session(session_id)?.cwd;
        let input_path = cwd.join("testy-input.txt");
        let output_path = cwd.join("testy-output.txt");
        let read_tool_call_id = self.next_tool_call_id("testy-tool-read");
        let edit_tool_call_id = self.next_tool_call_id("testy-tool-edit");
        let initial = ToolCall::new(read_tool_call_id.clone(), "Read deterministic fixture")
            .kind(ToolKind::Read)
            .status(ToolCallStatus::Pending)
            .locations(vec![ToolCallLocation::new(input_path.clone()).line(1)])
            .raw_input(serde_json::json!({ "path": input_path.display().to_string() }));
        send_session_update(connection, session_id, SessionUpdate::ToolCall(initial))?;

        let in_progress = ToolCallUpdate::new(
            read_tool_call_id.clone(),
            ToolCallUpdateFields::new()
                .status(ToolCallStatus::InProgress)
                .content(vec![ToolCallContent::from(format!(
                    "reading {}",
                    input_path.display()
                ))]),
        );
        send_session_update(
            connection,
            session_id,
            SessionUpdate::ToolCallUpdate(in_progress),
        )?;

        let read_completed = ToolCallUpdate::new(
            read_tool_call_id,
            ToolCallUpdateFields::new()
                .status(ToolCallStatus::Completed)
                .content(vec![ToolCallContent::from(format!(
                    "read {}",
                    input_path.display()
                ))])
                .raw_output(serde_json::json!({ "bytes": 12 })),
        );
        send_session_update(
            connection,
            session_id,
            SessionUpdate::ToolCallUpdate(read_completed),
        )?;

        let edit_initial = ToolCall::new(edit_tool_call_id.clone(), "Apply deterministic edit")
            .kind(ToolKind::Edit)
            .status(ToolCallStatus::Pending)
            .raw_input(serde_json::json!({ "path": output_path.display().to_string() }));
        send_session_update(
            connection,
            session_id,
            SessionUpdate::ToolCall(edit_initial),
        )?;

        let edit = ToolCallUpdate::new(
            edit_tool_call_id,
            ToolCallUpdateFields::new()
                .title("Apply deterministic edit")
                .kind(ToolKind::Edit)
                .status(ToolCallStatus::Completed)
                .content(vec![ToolCallContent::Diff(
                    Diff::new(output_path, "after\n").old_text("before\n"),
                )])
                .raw_output(serde_json::json!({ "changed": true })),
        );
        send_session_update(connection, session_id, SessionUpdate::ToolCallUpdate(edit))?;

        if let Some(terminal_id) = terminal_id {
            let terminal_tool_call_id = self.next_tool_call_id("testy-tool-terminal");
            let terminal_initial = ToolCall::new(
                terminal_tool_call_id.clone(),
                "Embed deterministic terminal",
            )
            .kind(ToolKind::Execute)
            .status(ToolCallStatus::Pending)
            .raw_input(serde_json::json!({ "command": "printf testy" }));
            send_session_update(
                connection,
                session_id,
                SessionUpdate::ToolCall(terminal_initial),
            )?;

            let terminal = ToolCallUpdate::new(
                terminal_tool_call_id,
                ToolCallUpdateFields::new()
                    .title("Embed deterministic terminal")
                    .kind(ToolKind::Execute)
                    .status(ToolCallStatus::Completed)
                    .content(vec![ToolCallContent::Terminal(Terminal::new(
                        terminal_id.to_string(),
                    ))]),
            );
            send_session_update(
                connection,
                session_id,
                SessionUpdate::ToolCallUpdate(terminal),
            )?;
        }

        send_session_update(
            connection,
            session_id,
            SessionUpdate::Plan(Plan::new(vec![
                PlanEntry::new(
                    "Emit session updates",
                    PlanEntryPriority::High,
                    PlanEntryStatus::Completed,
                ),
                PlanEntry::new(
                    "Exercise callbacks",
                    PlanEntryPriority::Medium,
                    PlanEntryStatus::InProgress,
                ),
                PlanEntry::new(
                    "Summarize results",
                    PlanEntryPriority::Low,
                    PlanEntryStatus::Pending,
                ),
            ])),
        )
    }

    async fn create_terminal_for_tool_content(
        &self,
        session_id: &SessionId,
        connection: &ConnectionTo<Client>,
        report: &mut Vec<String>,
    ) -> Result<Option<TerminalId>, agent_client_protocol::Error> {
        let request = CreateTerminalRequest::new(session_id.clone(), "printf")
            .args(vec!["testy terminal content\n".to_string()])
            .cwd(self.get_session(session_id)?.cwd)
            .output_byte_limit(1024);
        match self
            .request_result_until_cancelled(session_id, connection, request)
            .await
        {
            Ok(response) => {
                let terminal_id = response.terminal_id.clone();
                report.push(format!("terminal/create_for_tool_call: ok {response:?}"));
                Ok(Some(terminal_id))
            }
            Err(error) => {
                report.push(format!("terminal/create_for_tool_call: error {error:?}"));
                Ok(None)
            }
        }
    }

    async fn release_terminal_for_tool_content(
        &self,
        session_id: &SessionId,
        connection: &ConnectionTo<Client>,
        terminal_id: TerminalId,
        report: &mut Vec<String>,
    ) -> Result<(), agent_client_protocol::Error> {
        let request = agent_client_protocol::v1::schema::ReleaseTerminalRequest::new(
            session_id.clone(),
            terminal_id,
        );
        if self.is_cancelled(session_id) {
            connection.send_request(request).detach();
            report.push("terminal/release_for_tool_call: sent".to_string());
        } else {
            report.push(
                self.request_report_until_cancelled(
                    session_id,
                    connection,
                    "terminal/release_for_tool_call",
                    request,
                )
                .await,
            );
        }
        Ok(())
    }

    async fn request_report_until_cancelled<Req>(
        &self,
        session_id: &SessionId,
        connection: &ConnectionTo<Client>,
        label: &str,
        request: Req,
    ) -> String
    where
        Req: JsonRpcRequest,
        Req::Response: std::fmt::Debug + Send,
    {
        match self
            .request_result_until_cancelled(session_id, connection, request)
            .await
        {
            Ok(response) => format!("{label}: ok {response:?}"),
            Err(error) => format!("{label}: error {error:?}"),
        }
    }

    async fn request_result_until_cancelled<Req>(
        &self,
        session_id: &SessionId,
        connection: &ConnectionTo<Client>,
        request: Req,
    ) -> Result<Req::Response, agent_client_protocol::Error>
    where
        Req: JsonRpcRequest,
        Req::Response: Send,
    {
        let request: SentRequest<Req::Response> = connection.send_request(request);
        tokio::select! {
            result = request.block_task() => result,
            () = self.wait_for_cancelled(session_id) => Err(agent_client_protocol::Error::new(-32800, "Request was cancelled")),
        }
    }

    async fn exercise_elicitations(
        &self,
        session_id: &SessionId,
        connection: &ConnectionTo<Client>,
        report: &mut Vec<String>,
    ) -> Result<(), agent_client_protocol::Error> {
        if !self.client_supports_form_elicitation() {
            return Err(form_elicitation_unsupported_error());
        }

        let tool_call_id = self.next_tool_call_id("testy-elicit-tool");
        let form_accept = CreateElicitationRequest::new(
            ElicitationFormMode::new(
                ElicitationSessionScope::new(session_id.clone())
                    .tool_call_id(tool_call_id.as_str()),
                testy_elicitation_schema(),
            ),
            "Accept the Testy session-scoped form elicitation",
        );
        report.push(
            self.request_elicitation_report_until_cancelled(
                session_id,
                connection,
                "elicitation/form_session_accept",
                form_accept,
            )
            .await,
        );
        if elicitation_cancelled(self, session_id, report) {
            return Ok(());
        }

        let form_decline = CreateElicitationRequest::new(
            ElicitationFormMode::new(
                ElicitationSessionScope::new(session_id.clone()),
                ElicitationSchema::new().string("reason", false),
            ),
            "Decline the Testy session-scoped form elicitation",
        );
        report.push(
            self.request_elicitation_report_until_cancelled(
                session_id,
                connection,
                "elicitation/form_session_decline",
                form_decline,
            )
            .await,
        );
        if elicitation_cancelled(self, session_id, report) {
            return Ok(());
        }

        let form_cancel = CreateElicitationRequest::new(
            ElicitationFormMode::new(
                ElicitationRequestScope::new(RequestId::Str(
                    "testy-request-form-cancel".to_string(),
                )),
                ElicitationSchema::new().boolean("confirmed", true),
            ),
            "Cancel the Testy request-scoped form elicitation",
        );
        report.push(
            self.request_elicitation_report_until_cancelled(
                session_id,
                connection,
                "elicitation/form_request_cancel",
                form_cancel,
            )
            .await,
        );
        if elicitation_cancelled(self, session_id, report) {
            return Ok(());
        }

        if !self.client_supports_url_elicitation() {
            return Err(url_elicitation_unsupported_error());
        }

        let session_url_id = "testy-url-session";
        let url_accept = CreateElicitationRequest::new(
            ElicitationUrlMode::new(
                ElicitationSessionScope::new(session_id.clone()),
                session_url_id,
                "https://example.com/testy/session",
            ),
            "Accept the Testy session-scoped URL elicitation",
        );
        report.push(
            self.request_elicitation_report_until_cancelled(
                session_id,
                connection,
                "elicitation/url_session_accept",
                url_accept,
            )
            .await,
        );
        if elicitation_cancelled(self, session_id, report) {
            return Ok(());
        }
        connection.send_notification(CompleteElicitationNotification::new(session_url_id))?;
        report.push("elicitation/complete_session_url: sent".to_string());

        let url_decline = CreateElicitationRequest::new(
            ElicitationUrlMode::new(
                ElicitationRequestScope::new(RequestId::Str(
                    "testy-request-url-decline".to_string(),
                )),
                "testy-url-request",
                "https://example.com/testy/request",
            ),
            "Decline the Testy request-scoped URL elicitation",
        );
        report.push(
            self.request_elicitation_report_until_cancelled(
                session_id,
                connection,
                "elicitation/url_request_decline",
                url_decline,
            )
            .await,
        );
        if elicitation_cancelled(self, session_id, report) {
            return Ok(());
        }

        report.push("elicitations: completed".to_string());
        Ok(())
    }

    async fn request_elicitation_report_until_cancelled(
        &self,
        session_id: &SessionId,
        connection: &ConnectionTo<Client>,
        label: &str,
        request: CreateElicitationRequest,
    ) -> String {
        match self
            .request_result_until_cancelled(session_id, connection, request)
            .await
        {
            Ok(response) => format!(
                "{label}: ok {}",
                elicitation_action_summary(&response.action)
            ),
            Err(error) => format!("{label}: error {error:?}"),
        }
    }

    async fn exercise_client_callbacks(
        &self,
        session_id: &SessionId,
        connection: &ConnectionTo<Client>,
        report: &mut Vec<String>,
    ) -> Result<(), agent_client_protocol::Error> {
        let callback_cancelled = |agent: &Self, report: &mut Vec<String>| {
            if agent.is_cancelled(session_id) {
                report.push("callbacks: cancelled".to_string());
                true
            } else {
                false
            }
        };

        let permission = RequestPermissionRequest::new(
            session_id.clone(),
            ToolCallUpdate::new(
                self.next_tool_call_id("testy-permission"),
                ToolCallUpdateFields::new()
                    .title("Permission request")
                    .kind(ToolKind::Execute)
                    .status(ToolCallStatus::Pending),
            ),
            vec![
                PermissionOption::new("allow_once", "Allow once", PermissionOptionKind::AllowOnce),
                PermissionOption::new(
                    "reject_once",
                    "Reject once",
                    PermissionOptionKind::RejectOnce,
                ),
            ],
        );
        report.push(
            self.request_report_until_cancelled(
                session_id,
                connection,
                "session/request_permission",
                permission,
            )
            .await,
        );
        if callback_cancelled(self, report) {
            return Ok(());
        }

        let cwd = self.get_session(session_id)?.cwd;
        let write_path = cwd.join("testy-write.txt");
        report.push(
            self.request_report_until_cancelled(
                session_id,
                connection,
                "fs/write_text_file",
                WriteTextFileRequest::new(
                    session_id.clone(),
                    write_path.clone(),
                    "written by testy\n",
                ),
            )
            .await,
        );
        if callback_cancelled(self, report) {
            return Ok(());
        }
        report.push(
            self.request_report_until_cancelled(
                session_id,
                connection,
                "fs/read_text_file",
                ReadTextFileRequest::new(session_id.clone(), write_path)
                    .line(1)
                    .limit(20),
            )
            .await,
        );
        if callback_cancelled(self, report) {
            return Ok(());
        }

        let terminal = self
            .request_result_until_cancelled(
                session_id,
                connection,
                CreateTerminalRequest::new(session_id.clone(), "printf")
                    .args(vec!["testy terminal\n".to_string()])
                    .cwd(cwd)
                    .output_byte_limit(1024),
            )
            .await;
        match terminal {
            Ok(response) => {
                let terminal_id = response.terminal_id.clone();
                report.push(format!("terminal/create: ok {response:?}"));
                if callback_cancelled(self, report) {
                    return Ok(());
                }
                report.push(
                    self.request_report_until_cancelled(
                        session_id,
                        connection,
                        "terminal/output",
                        TerminalOutputRequest::new(session_id.clone(), terminal_id.clone()),
                    )
                    .await,
                );
                if callback_cancelled(self, report) {
                    return Ok(());
                }
                report.push(
                    self.request_report_until_cancelled(
                        session_id,
                        connection,
                        "terminal/wait_for_exit",
                        agent_client_protocol::v1::schema::WaitForTerminalExitRequest::new(
                            session_id.clone(),
                            terminal_id.clone(),
                        ),
                    )
                    .await,
                );
                if callback_cancelled(self, report) {
                    return Ok(());
                }
                report.push(
                    self.request_report_until_cancelled(
                        session_id,
                        connection,
                        "terminal/kill",
                        agent_client_protocol::v1::schema::KillTerminalRequest::new(
                            session_id.clone(),
                            terminal_id.clone(),
                        ),
                    )
                    .await,
                );
                if callback_cancelled(self, report) {
                    return Ok(());
                }
                report.push(
                    self.request_report_until_cancelled(
                        session_id,
                        connection,
                        "terminal/release",
                        agent_client_protocol::v1::schema::ReleaseTerminalRequest::new(
                            session_id.clone(),
                            terminal_id,
                        ),
                    )
                    .await,
                );
            }
            Err(error) => {
                report.push(format!("terminal/create: error {error:?}"));
                report.push("terminal/output: skipped".to_string());
                report.push("terminal/wait_for_exit: skipped".to_string());
                report.push("terminal/kill: skipped".to_string());
                report.push("terminal/release: skipped".to_string());
            }
        }
        if callback_cancelled(self, report) {
            return Ok(());
        }

        Ok(())
    }

    /// Helper to execute an operation with a spawned MCP client.
    async fn with_mcp_client<F, Fut, T>(
        &self,
        session_id: &SessionId,
        server_name: &str,
        operation: F,
    ) -> Result<T>
    where
        F: FnOnce(
            rmcp::service::RunningService<rmcp::RoleClient, rmcp::model::ClientConfig>,
        ) -> Fut,
        Fut: std::future::Future<Output = Result<T>>,
    {
        use rmcp::{
            ClientLifecycleMode, ClientServiceExt, ServiceExt,
            model::{ClientCapabilities, ClientConfig, Implementation, ProtocolVersion},
            transport::TokioChildProcess,
        };
        use tokio::process::Command;

        let client_config = || {
            ClientConfig::new(
                ClientCapabilities::default(),
                Implementation::new("testy", env!("CARGO_PKG_VERSION")),
            )
            .with_protocol_version(ProtocolVersion::V_2026_07_28)
        };

        let mcp_servers = self
            .get_mcp_servers(session_id)
            .ok_or_else(|| anyhow::anyhow!("Session not found"))?;

        let mcp_server = mcp_servers
            .iter()
            .find(|server| match server {
                McpServer::Stdio(stdio) => stdio.name == server_name,
                McpServer::Http(http) => http.name == server_name,
                McpServer::Sse(sse) => sse.name == server_name,
                _ => false,
            })
            .ok_or_else(|| anyhow::anyhow!("MCP server '{server_name}' not found"))?;

        match mcp_server {
            McpServer::Stdio(stdio) => {
                self.run_until_session_cancelled(session_id, async move {
                    let mut command = Command::new(&stdio.command);
                    command.args(&stdio.args);
                    for env_var in &stdio.env {
                        command.env(&env_var.name, &env_var.value);
                    }
                    let transport = TokioChildProcess::new(command)?;
                    // Standalone stdio retains the ordinary initialize handshake.
                    let mcp_client = Box::pin(ClientConfig::default().serve(transport)).await?;

                    operation(mcp_client).await
                })
                .await
            }
            McpServer::Http(http) => {
                use rmcp::transport::{
                    StreamableHttpClientTransport,
                    streamable_http_client::StreamableHttpClientTransportConfig,
                };

                let transport_config =
                    StreamableHttpClientTransportConfig::with_uri(http.url.as_str())
                        .custom_headers(http_headers(&http.headers)?);

                self.run_until_session_cancelled(session_id, async move {
                    let mcp_client = Box::pin(client_config().serve_with_lifecycle(
                        StreamableHttpClientTransport::from_config(transport_config),
                        ClientLifecycleMode::Discover {
                            preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                        },
                    ))
                    .await?;

                    operation(mcp_client).await
                })
                .await
            }
            McpServer::Sse(_) => Err(anyhow::anyhow!("SSE MCP servers not yet supported")),
            _ => Err(anyhow::anyhow!("Unknown MCP server type")),
        }
    }

    async fn run_until_session_cancelled<T>(
        &self,
        session_id: &SessionId,
        future: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        tokio::select! {
            result = future => result,
            () = self.wait_for_cancelled(session_id) => Err(anyhow::anyhow!("session cancelled")),
        }
    }

    async fn list_tools(&self, session_id: &SessionId, server_name: &str) -> Result<String> {
        self.with_mcp_client(session_id, server_name, async move |mcp_client| {
            let tools_result = mcp_client.list_tools(None).await?;
            mcp_client.cancel().await?;

            let tools_list = tools_result
                .tools
                .iter()
                .map(|tool| {
                    format!(
                        "  - {}: {}",
                        tool.name,
                        tool.description.as_deref().unwrap_or("No description")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");

            Ok(tools_list)
        })
        .await
    }

    async fn execute_tool_call(
        &self,
        session_id: &SessionId,
        server_name: &str,
        tool_name: &str,
        params: serde_json::Value,
    ) -> Result<String> {
        use rmcp::model::CallToolRequestParams;

        let params_obj = params.as_object().cloned().unwrap_or_default();
        let tool_name = tool_name.to_string();

        self.with_mcp_client(session_id, server_name, async move |mcp_client| {
            let tool_result = mcp_client
                .call_tool(CallToolRequestParams::new(tool_name).with_arguments(params_obj))
                .await?;

            mcp_client.cancel().await?;

            Ok(format!("{tool_result:?}"))
        })
        .await
    }
}

impl Default for Testy {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionData {
    fn new(cwd: PathBuf) -> Self {
        Self {
            cwd,
            additional_directories: Vec::new(),
            mcp_servers: Vec::new(),
            current_mode_id: SessionModeId::new("chat"),
            verbosity: SessionConfigValueId::new("normal"),
            title: "Testy session".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
            cancelled: false,
            pending_cancel_status: false,
            lifecycle: SessionLifecycle::Active,
            active_prompts: 0,
        }
    }

    fn ensure_restorable(
        &self,
        id: &SessionId,
        cwd: &Path,
    ) -> Result<(), agent_client_protocol::Error> {
        if self.lifecycle == SessionLifecycle::Deleting {
            return Err(session_not_found(id));
        }
        if self.cwd != cwd {
            return Err(invalid_params(format!(
                "session `{id}` has a different working directory"
            )));
        }
        Ok(())
    }

    fn options(&self) -> SessionOptionsResponse {
        let modes = SessionModeState::new(
            self.current_mode_id.clone(),
            vec![
                SessionMode::new("chat", "Chat").description("Default deterministic chat mode"),
                SessionMode::new("plan", "Plan").description("Planning-focused test mode"),
            ],
        );
        SessionOptionsResponse::new()
            .modes(modes)
            .config_options(self.config_options())
    }

    fn config_options(&self) -> Vec<SessionConfigOption> {
        vec![
            SessionConfigOption::select(
                "verbosity",
                "Verbosity",
                self.verbosity.clone(),
                vec![
                    SessionConfigSelectOption::new("brief", "Brief"),
                    SessionConfigSelectOption::new("normal", "Normal"),
                    SessionConfigSelectOption::new("verbose", "Verbose"),
                ],
            )
            .description("Controls how much text Testy includes in summaries"),
        ]
    }
}

/// Extract text content from prompt blocks.
fn extract_text_from_prompt(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(TextContent { text, .. }) => Some(text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn help_text() -> String {
    let scenarios = TestyScenario::all()
        .into_iter()
        .map(TestyScenario::name)
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Testy commands: help, greet, echo <message>, {scenarios}. JSON command form: {}",
        TestyCommand::RunScenario {
            scenario: TestyScenario::Full
        }
        .to_prompt()
    )
}

fn available_commands() -> Vec<AvailableCommand> {
    let full_command = AvailableCommand::new("full", "Run every stable Testy scenario").input(
        AvailableCommandInput::Unstructured(UnstructuredCommandInput::new(
            "optional scenario arguments",
        )),
    );

    vec![
        full_command,
        AvailableCommand::new("callbacks", "Exercise agent-to-client requests"),
        AvailableCommand::new("elicitations", "Exercise elicitation requests"),
    ]
}

fn testy_elicitation_schema() -> ElicitationSchema {
    ElicitationSchema::new()
        .title("Testy elicitation form")
        .description("Deterministic form covering ACP elicitation field and value shapes")
        .string("name", true)
        .email("email", false)
        .uri("homepage", false)
        .date("birthday", false)
        .date_time("available_at", false)
        .number("confidence", 0.0, 1.0, true)
        .integer("age", 0, 120, true)
        .boolean("confirmed", true)
        .property(
            "priority",
            StringPropertySchema::new().enum_values(vec![
                "low".to_string(),
                "normal".to_string(),
                "high".to_string(),
            ]),
            false,
        )
        .property(
            "tags",
            MultiSelectPropertySchema::new(vec![
                "rust".to_string(),
                "acp".to_string(),
                "testy".to_string(),
            ]),
            false,
        )
}

fn elicitation_action_summary(action: &ElicitationAction) -> String {
    match action {
        ElicitationAction::Accept(action) => {
            let field_count = action.content.as_ref().map_or(0, BTreeMap::len);
            format!("accept content_fields={field_count}")
        }
        ElicitationAction::Decline => "decline".to_string(),
        ElicitationAction::Cancel => "cancel".to_string(),
        _ => "unknown".to_string(),
    }
}

fn elicitation_cancelled(agent: &Testy, session_id: &SessionId, report: &mut Vec<String>) -> bool {
    if agent.is_cancelled(session_id) {
        report.push("elicitations: cancelled".to_string());
        true
    } else {
        false
    }
}

fn form_elicitation_unsupported_error() -> agent_client_protocol::Error {
    invalid_params("client does not support form elicitation")
}

fn url_elicitation_unsupported_error() -> agent_client_protocol::Error {
    invalid_params("client does not support URL elicitation")
}

fn send_session_update(
    connection: &ConnectionTo<Client>,
    session_id: &SessionId,
    update: SessionUpdate,
) -> Result<(), agent_client_protocol::Error> {
    connection.send_notification(SessionNotification::new(session_id.clone(), update))
}

/// The `file:` URI of a scenario path under the session `cwd`, percent-encoded
/// and with its drive letter on Windows.
fn file_uri(path: &Path) -> String {
    url::Url::from_file_path(path)
        .map_or_else(|()| format!("file://{}", path.display()), String::from)
}

fn invalid_params(message: impl ToString) -> agent_client_protocol::Error {
    agent_client_protocol::Error::invalid_params().data(message.to_string())
}

/// `-32002` for a session that does not exist or is not active on this connection.
fn session_not_found(session_id: &SessionId) -> agent_client_protocol::Error {
    agent_client_protocol::v1::schema::Error::session_not_found(session_id.clone()).into()
}

fn validate_workspace_paths(
    cwd: &Path,
    additional_directories: &[PathBuf],
) -> Result<(), agent_client_protocol::Error> {
    if !cwd.is_absolute()
        || additional_directories
            .iter()
            .any(|path| !path.is_absolute())
    {
        return Err(invalid_params("workspace paths must be absolute"));
    }
    Ok(())
}

fn is_supported_mode_id(mode_id: &SessionModeId) -> bool {
    matches!(mode_id.0.as_ref(), "chat" | "plan")
}

fn is_supported_config_id(config_id: &SessionConfigId) -> bool {
    config_id.0.as_ref() == "verbosity"
}

fn is_supported_verbosity(value: &SessionConfigValueId) -> bool {
    matches!(value.0.as_ref(), "brief" | "normal" | "verbose")
}

fn stop_reason_message_id_prefix(stop_reason: StopReason) -> &'static str {
    match stop_reason {
        StopReason::EndTurn => "testy-message-end-turn",
        StopReason::MaxTokens => "testy-message-max-tokens",
        StopReason::MaxTurnRequests => "testy-message-max-turn-requests",
        StopReason::Refusal => "testy-message-refusal",
        StopReason::Cancelled => "testy-message-cancelled",
        _ => "testy-message-other",
    }
}

impl ConnectTo<Client> for Testy {
    async fn connect_to(
        self,
        client: impl ConnectTo<Agent>,
    ) -> Result<(), agent_client_protocol::Error> {
        Agent
            .v1()
            .name("test-agent")
            .on_receive_request(
                {
                    let agent = self.clone();
                    async move |initialize: InitializeRequest, responder, _cx| {
                        agent.handle_initialize(initialize, responder)
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                {
                    let agent = self.clone();
                    async move |request: AuthenticateRequest, responder, _cx| {
                        agent.handle_authenticate(request, responder)
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                {
                    let agent = self.clone();
                    async move |_request: LogoutRequest, responder, _cx| {
                        agent.handle_logout(responder)
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                {
                    let agent = self.clone();
                    async move |request: SessionOptionsRequest, responder, _cx| {
                        responder.respond_with_result(agent.session_options(request))
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                {
                    let agent = self.clone();
                    async move |request: NewSessionRequest, responder, _cx| {
                        let result = agent.open_session(
                            None,
                            request.cwd,
                            request.additional_directories,
                            request.mcp_servers,
                            &request.config_options,
                        );
                        responder.respond_with_result(result.map(|(session_id, options)| {
                            NewSessionResponse::new(session_id)
                                .modes(options.modes)
                                .config_options(options.config_options)
                        }))
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                {
                    let agent = self.clone();
                    async move |request: LoadSessionRequest, responder, _cx| {
                        let result = agent.open_session(
                            Some(request.session_id),
                            request.cwd,
                            request.additional_directories,
                            request.mcp_servers,
                            &request.config_options,
                        );
                        responder.respond_with_result(result.map(|(_, options)| {
                            LoadSessionResponse::new()
                                .modes(options.modes)
                                .config_options(options.config_options)
                        }))
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                {
                    let agent = self.clone();
                    async move |request: ResumeSessionRequest, responder, _cx| {
                        let result = agent.open_session(
                            Some(request.session_id),
                            request.cwd,
                            request.additional_directories,
                            request.mcp_servers,
                            &request.config_options,
                        );
                        responder.respond_with_result(result.map(|(_, options)| {
                            ResumeSessionResponse::new()
                                .modes(options.modes)
                                .config_options(options.config_options)
                        }))
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                {
                    let agent = self.clone();
                    async move |request: ListSessionsRequest, responder, _cx| {
                        agent.handle_list_sessions(request, responder)
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                {
                    let agent = self.clone();
                    async move |request: DeleteSessionRequest, responder, _cx| {
                        agent.handle_delete_session(request, responder)
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                {
                    let agent = self.clone();
                    async move |request: CloseSessionRequest, responder, _cx| {
                        agent.handle_close_session(request, responder)
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                {
                    let agent = self.clone();
                    async move |request: SetSessionModeRequest, responder, _cx| {
                        agent.handle_set_mode(request, responder)
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                {
                    let agent = self.clone();
                    async move |request: SetSessionConfigOptionRequest, responder, _cx| {
                        agent.handle_set_config_option(request, responder)
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                {
                    let agent = self.clone();
                    async move |request: PromptRequest, responder, cx| {
                        let session_id = request.session_id.clone();
                        if let Err(error) = agent.begin_prompt(&session_id) {
                            return responder.respond_with_error(error);
                        }
                        let cx_clone = cx.clone();
                        let spawn_result = cx.spawn({
                            let agent = agent.clone();
                            async move {
                                Box::pin(agent.process_prompt(request, responder, cx_clone)).await
                            }
                        });
                        if spawn_result.is_err() {
                            agent.finish_prompt(&session_id, StopReason::EndTurn);
                        }
                        spawn_result
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_notification(
                {
                    let agent = self;
                    async move |notification: CancelNotification, _cx| {
                        agent.mark_cancelled(&notification.session_id);
                        Ok(())
                    }
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .connect_to(client)
            .await
    }
}

fn http_headers(headers: &[HttpHeader]) -> Result<HashMap<http::HeaderName, http::HeaderValue>> {
    headers
        .iter()
        .map(|header| {
            let name = http::HeaderName::from_bytes(header.name.as_bytes()).map_err(|error| {
                anyhow::anyhow!("invalid HTTP header name `{}`: {error}", header.name)
            })?;
            let value = http::HeaderValue::from_str(&header.value).map_err(|error| {
                anyhow::anyhow!("invalid HTTP header value for `{}`: {error}", header.name)
            })?;
            Ok((name, value))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_headers_preserve_configured_values() {
        let headers = http_headers(&[
            HttpHeader::new("Authorization", "Bearer test-token"),
            HttpHeader::new("X-Testy", "enabled"),
        ])
        .unwrap();

        assert_eq!(
            headers.get(&http::header::AUTHORIZATION).unwrap(),
            "Bearer test-token"
        );
        assert_eq!(
            headers
                .get(&http::HeaderName::from_static("x-testy"))
                .unwrap(),
            "enabled"
        );
    }

    #[test]
    fn http_headers_reject_invalid_header_values() {
        let error = http_headers(&[HttpHeader::new("X-Testy", "line\nbreak")]).unwrap_err();

        assert!(
            error
                .to_string()
                .contains("invalid HTTP header value for `X-Testy`")
        );
    }

    #[test]
    fn cancellation_stays_set_until_all_active_prompts_finish() {
        let testy = Testy::new();
        let (session_id, _) = testy
            .open_session(None, PathBuf::from("/tmp"), vec![], vec![], &[])
            .unwrap();

        testy.begin_prompt(&session_id).unwrap();
        testy.begin_prompt(&session_id).unwrap();
        testy.mark_cancelled(&session_id);

        assert_eq!(
            testy.finish_prompt(&session_id, StopReason::EndTurn),
            StopReason::Cancelled
        );
        assert!(testy.is_cancelled(&session_id));

        assert_eq!(
            testy.finish_prompt(&session_id, StopReason::EndTurn),
            StopReason::Cancelled
        );
        assert!(!testy.is_cancelled(&session_id));
    }

    #[test]
    fn parse_command_accepts_wait_for_cancel_prompt_aliases() {
        for input in ["wait_for_cancel", "wait for cancel"] {
            let command = parse_command(input);
            assert!(
                matches!(
                    command,
                    TestyCommand::RunScenario {
                        scenario: TestyScenario::WaitForCancel
                    }
                ),
                "unexpected command for {input:?}: {command:?}"
            );
        }
    }

    #[test]
    fn parse_command_accepts_elicitation_prompt_aliases() {
        for input in ["elicitations", "elicitation", "elicit"] {
            let command = parse_command(input);
            assert!(
                matches!(
                    command,
                    TestyCommand::RunScenario {
                        scenario: TestyScenario::Elicitations
                    }
                ),
                "unexpected command for {input:?}: {command:?}"
            );
        }
    }
}
