//! YOPO (You Only Prompt Once) - A simple library for testing ACP agents
//!
//! Provides a convenient API for running one-shot prompts against ACP components.

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::util::MatchDispatch;
use agent_client_protocol::v1::schema::{
    AudioContent, ContentBlock, EmbeddedResourceResource, ImageContent, InitializeRequest,
    PermissionOptionKind, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, SelectedPermissionOutcome, SessionNotification, SessionUpdate,
    StopReason, TextContent,
};
use agent_client_protocol::{Agent, Client, ConnectTo, Dispatch, Handled, UntypedMessage, V1};

/// Converts a `ContentBlock` to its string representation.
///
/// This function provides standard string conversions for different content types:
/// - `Text`: Returns the text content
/// - `Image`: Returns a placeholder like `[Image: image/png]`
/// - `Audio`: Returns a placeholder like `[Audio: audio/wav]`
/// - `ResourceLink`: Returns the URI
/// - `Resource`: Returns the URI
///
/// # Example
///
/// ```no_run
/// use yopo::content_block_to_string;
/// use agent_client_protocol::v1::schema::{ContentBlock, TextContent};
///
/// let block = ContentBlock::Text(TextContent::new("Hello".to_string()));
/// assert_eq!(content_block_to_string(&block), "Hello");
/// ```
#[must_use]
pub fn content_block_to_string(block: &ContentBlock) -> String {
    match block {
        ContentBlock::Text(TextContent { text, .. }) => text.clone(),
        ContentBlock::Image(ImageContent { mime_type, .. }) => {
            format!("[Image: {mime_type}]")
        }
        ContentBlock::Audio(AudioContent { mime_type, .. }) => {
            format!("[Audio: {mime_type}]")
        }
        ContentBlock::ResourceLink(link) => link.uri.clone(),
        ContentBlock::Resource(resource) => match &resource.resource {
            EmbeddedResourceResource::TextResourceContents(text) => text.uri.clone(),
            EmbeddedResourceResource::BlobResourceContents(blob) => blob.uri.clone(),
            _ => "[Unknown resource type]".to_string(),
        },
        _ => "[Unknown content type]".to_string(),
    }
}

/// Sends one prompt to a v1 Agent and calls `callback` for each message chunk.
///
/// YOPO starts a session in the current working directory. It waits for the
/// callback to finish before reading the next update.
///
/// Use only with a trusted Agent. For each permission request, YOPO selects
/// the first `allow_once` or `allow_always` option. If neither is available,
/// it responds with `cancelled`.
///
/// # Errors
///
/// Returns an error if YOPO cannot read the current directory, connect to
/// the Agent, initialize the connection, start the session or run the prompt.
/// Errors while reading updates or answering permission requests also propagate.
///
/// # Example
///
/// ```no_run
/// use agent_client_protocol::AcpAgent;
/// use yopo::{content_block_to_string, prompt_with_callback};
///
/// # async fn example() -> agent_client_protocol::Result<()> {
/// let agent: AcpAgent = "python agent.py".parse()?;
/// prompt_with_callback(agent, "What is 2+2?", async |block| {
///     print!("{}", content_block_to_string(&block));
/// }).await?;
/// # Ok(())
/// # }
/// ```
pub async fn prompt_with_callback(
    component: impl ConnectTo<Client>,
    prompt_text: impl ToString,
    mut callback: impl AsyncFnMut(ContentBlock) + Send,
) -> Result<(), agent_client_protocol::Error> {
    // Convert prompt to String
    let prompt_text = prompt_text.to_string();

    // Run the client
    Client
        .v1()
        .on_receive_dispatch(
            async |message: Dispatch<UntypedMessage, UntypedMessage, V1>, _cx| {
                tracing::trace!(method = message.method(), "received");
                Ok(Handled::No {
                    message,
                    retry: false,
                })
            },
            agent_client_protocol::on_receive_dispatch!(),
        )
        .connect_with(
            component,
            |cx: agent_client_protocol::v1::ConnectionTo<Agent>| async move {
                // Initialize the agent
                let _init_response = cx
                    .send_request(InitializeRequest::new(ProtocolVersion::V1))
                    .block_task()
                    .await?;

                let mut session = cx
                    .build_session_cwd()?
                    .block_task()
                    .start_session()
                    .await?
                    .session;

                session.send_prompt(prompt_text)?;

                loop {
                    let update = session.read_update().await?;
                    match update {
                        agent_client_protocol::v1::SessionMessage::Message(message) => {
                            MatchDispatch::new(message.into_raw())
                                .if_notification(async |notification: SessionNotification| {
                                    tracing::debug!(
                                        ?notification,
                                        "yopo: received SessionNotification"
                                    );
                                    // Call the callback for each agent message chunk
                                    if let SessionUpdate::AgentMessageChunk(content_chunk) =
                                        notification.update
                                    {
                                        callback(content_chunk.content).await;
                                    }
                                    Ok(())
                                })
                                .await
                                .if_request(async |request: RequestPermissionRequest, responder| {
                                    let outcome = request
                                        .options
                                        .iter()
                                        .find(|option| match option.kind {
                                            PermissionOptionKind::AllowOnce
                                            | PermissionOptionKind::AllowAlways => true,
                                            PermissionOptionKind::RejectOnce
                                            | PermissionOptionKind::RejectAlways
                                            | _ => false,
                                        })
                                        .map_or(RequestPermissionOutcome::Cancelled, |option| {
                                            RequestPermissionOutcome::Selected(
                                                SelectedPermissionOutcome::new(
                                                    option.option_id.clone(),
                                                ),
                                            )
                                        });

                                    responder.respond(RequestPermissionResponse::new(outcome))?;

                                    Ok(())
                                })
                                .await
                                .otherwise(async |_msg| Ok(()))
                                .await?;
                        }
                        agent_client_protocol::v1::SessionMessage::PromptResponse(response) => {
                            match response?.stop_reason {
                                StopReason::EndTurn => break,
                                StopReason::MaxTokens => {
                                    tracing::debug!("Agent hit max tokens limit");
                                    break;
                                }
                                StopReason::MaxTurnRequests => {
                                    tracing::debug!("Agent hit max turn requests limit");
                                    break;
                                }
                                StopReason::Refusal => {
                                    tracing::warn!("Agent refused to continue");
                                    break;
                                }
                                StopReason::Cancelled => {
                                    tracing::debug!("Session was cancelled");
                                    break;
                                }
                                other => {
                                    tracing::warn!("Unknown stop reason: {:?}", other);
                                    break;
                                }
                            }
                        }
                        _ => {}
                    }
                }

                Ok(())
            },
        )
        .await?;

    Ok(())
}

/// Sends one prompt and returns the Agent's response as a string.
///
/// Calls [`prompt_with_callback`] in the current working directory and joins
/// the chunks using [`content_block_to_string`]. Use only with a trusted Agent
/// because YOPO grants permissions automatically when an allow option exists.
///
/// # Errors
///
/// Returns the same errors as [`prompt_with_callback`].
///
/// # Example
///
/// ```no_run
/// use agent_client_protocol::AcpAgent;
///
/// # async fn example() -> agent_client_protocol::Result<()> {
/// let agent: AcpAgent = "python agent.py".parse()?;
/// let response = yopo::prompt(agent, "What is 2+2?").await?;
/// println!("{response}");
/// # Ok(())
/// # }
/// ```
pub async fn prompt(
    component: impl ConnectTo<Client>,
    prompt_text: impl ToString,
) -> Result<String, agent_client_protocol::Error> {
    let mut accumulated_text = String::new();
    prompt_with_callback(component, prompt_text, async |block| {
        let text = content_block_to_string(&block);
        accumulated_text.push_str(&text);
    })
    .await?;
    Ok(accumulated_text)
}
