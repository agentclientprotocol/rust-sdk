//! Runtime-neutral MCP tool registration and dispatch.

use std::{collections::HashSet, sync::Arc};

use rustc_hash::FxHashMap;
use schemars::{JsonSchema, generate::SchemaSettings};
use serde_json::{Map, Value};

use crate::maybe_send::{BoxFuture, MaybeSend, MaybeSync};
use crate::{Error, Role};

#[cfg(feature = "unstable_mcp_over_acp")]
use super::{McpAdmission, McpRejection, admission::AdmissionChecks};
use super::{McpConnectionTo, McpTool};

/// JSON Schema object used to describe MCP tool inputs and outputs.
pub type McpToolSchema = Map<String, Value>;

/// Tracks which tools are enabled.
///
/// - `DenyList`: All tools enabled except those in the set (default)
/// - `AllowList`: Only tools in the set are enabled
#[derive(Clone, Debug)]
enum EnabledTools {
    /// All tools enabled except those in the deny set.
    DenyList(HashSet<String>),
    /// Only tools in the allow set are enabled.
    AllowList(HashSet<String>),
}

impl Default for EnabledTools {
    fn default() -> Self {
        EnabledTools::DenyList(HashSet::new())
    }
}

impl EnabledTools {
    /// Check if a tool is enabled.
    fn is_enabled(&self, name: &str) -> bool {
        match self {
            EnabledTools::DenyList(deny) => !deny.contains(name),
            EnabledTools::AllowList(allow) => allow.contains(name),
        }
    }
}

/// [`McpToolRegistry::enable_tool`] or [`McpToolRegistry::disable_tool`] named
/// a tool that is not registered.
///
/// This is a local configuration error, usually a typo, not a JSON-RPC error.
/// Converting it into an [`Error`] with `?` produces an internal error
/// (`-32603`) whose data names the tool.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct UnknownToolError {
    name: String,
}

impl UnknownToolError {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
        }
    }

    /// The tool name that is not registered.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl std::fmt::Display for UnknownToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unknown MCP tool `{}`", self.name)
    }
}

impl std::error::Error for UnknownToolError {}

impl From<UnknownToolError> for Error {
    fn from(error: UnknownToolError) -> Self {
        Error::internal_error().data(error.to_string())
    }
}

/// Runtime-neutral metadata for an MCP tool.
#[derive(Clone, Debug)]
pub struct McpToolMetadata {
    name: String,
    title: Option<String>,
    description: String,
    input_schema: Arc<McpToolSchema>,
    output_schema: Option<Arc<McpToolSchema>>,
}

impl McpToolMetadata {
    fn from_tool<R: Role, M: McpTool<R>>(tool: &M) -> Self {
        Self {
            name: tool.name(),
            title: tool.title(),
            description: tool.description(),
            input_schema: schema_for_type::<M::Input>(),
            output_schema: schema_for_output::<M::Output>(),
        }
    }

    /// The tool name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// A human-readable title for the tool.
    #[must_use]
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// A description of what the tool does.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// JSON Schema object defining the expected parameters for the tool.
    #[must_use]
    pub fn input_schema(&self) -> &Arc<McpToolSchema> {
        &self.input_schema
    }

    /// Optional JSON Schema object defining the structure of the tool's output.
    #[must_use]
    pub fn output_schema(&self) -> Option<&Arc<McpToolSchema>> {
        self.output_schema.as_ref()
    }
}

/// A registered MCP tool that can be dispatched with erased JSON values.
pub struct RegisteredMcpTool<Counterpart: Role> {
    metadata: McpToolMetadata,
    tool: Arc<dyn ErasedMcpTool<Counterpart>>,
    /// The checks from `McpToolRegistry::add_tool_admission`.
    #[cfg(feature = "unstable_mcp_over_acp")]
    admission: AdmissionChecks,
}

impl<Counterpart: Role + std::fmt::Debug> std::fmt::Debug for RegisteredMcpTool<Counterpart> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisteredMcpTool")
            .field("metadata", &self.metadata)
            .field("has_structured_output", &self.has_structured_output())
            .finish_non_exhaustive()
    }
}

impl<Counterpart: Role> RegisteredMcpTool<Counterpart> {
    fn new(tool: impl McpTool<Counterpart> + 'static) -> Self {
        let metadata = McpToolMetadata::from_tool(&tool);
        Self {
            metadata,
            tool: make_erased_mcp_tool(tool),
            #[cfg(feature = "unstable_mcp_over_acp")]
            admission: AdmissionChecks::default(),
        }
    }

    /// Tool metadata.
    #[must_use]
    pub fn metadata(&self) -> &McpToolMetadata {
        &self.metadata
    }

    /// The tool name.
    #[must_use]
    pub fn name(&self) -> &str {
        self.metadata.name()
    }

    /// Whether the tool returns structured output.
    #[must_use]
    pub fn has_structured_output(&self) -> bool {
        self.metadata.output_schema().is_some()
    }

    /// Invoke the registered tool using JSON input and output values.
    ///
    /// # Errors
    ///
    /// Returns an invalid params error (`-32602`) if `input` does not
    /// deserialize into the tool's input type, an internal error (`-32603`) if
    /// the output does not serialize, and otherwise the tool's own error.
    pub fn call_tool(
        &self,
        input: Value,
        connection: McpConnectionTo<Counterpart>,
    ) -> BoxFuture<'_, Result<Value, Error>> {
        self.tool.call_tool(input, connection)
    }

    /// Decides whether a call of this tool over ACP is admitted.
    ///
    /// Awaits the tool's own [`McpTool::admit`], then the checks added for it
    /// with [`McpToolRegistry::add_tool_admission`] in the order they were
    /// added. The checks after a rejection do not run.
    ///
    /// # Errors
    ///
    /// The future returns the first [`McpRejection`].
    #[cfg(feature = "unstable_mcp_over_acp")]
    pub fn admit(&self, request: McpAdmission) -> BoxFuture<'_, Result<(), McpRejection>> {
        Box::pin(async move {
            self.tool.admit(request.clone()).await?;
            self.admission.admit(&request).await
        })
    }
}

/// Runtime-neutral registry for MCP tools.
#[derive(Debug)]
pub struct McpToolRegistry<Counterpart: Role> {
    instructions: Option<String>,
    tool_indices: FxHashMap<String, usize>,
    tools: Vec<RegisteredMcpTool<Counterpart>>,
    enabled_tools: EnabledTools,
}

impl<Counterpart: Role> Default for McpToolRegistry<Counterpart> {
    fn default() -> Self {
        Self {
            instructions: None,
            tool_indices: FxHashMap::default(),
            tools: Vec::new(),
            enabled_tools: EnabledTools::default(),
        }
    }
}

impl<Counterpart: Role> McpToolRegistry<Counterpart> {
    /// Set the server instructions that are provided to the client.
    pub fn set_instructions(&mut self, instructions: impl ToString) {
        self.instructions = Some(instructions.to_string());
    }

    /// Server instructions provided to the client.
    #[must_use]
    pub fn instructions(&self) -> Option<&str> {
        self.instructions.as_deref()
    }

    /// Register a tool.
    pub fn register_tool(&mut self, tool: impl McpTool<Counterpart> + 'static) {
        let registered_tool = RegisteredMcpTool::new(tool);
        let name = registered_tool.name().to_string();

        if let Some(&index) = self.tool_indices.get(&name) {
            self.tools[index] = registered_tool;
        } else {
            self.tool_indices.insert(name, self.tools.len());
            self.tools.push(registered_tool);
        }
    }

    /// Return all registered tools in registration order.
    pub fn tools(&self) -> impl Iterator<Item = &RegisteredMcpTool<Counterpart>> {
        self.tools.iter()
    }

    /// Return enabled registered tools in registration order.
    pub fn enabled_tools(&self) -> impl Iterator<Item = &RegisteredMcpTool<Counterpart>> {
        self.tools
            .iter()
            .filter(|tool| self.enabled_tools.is_enabled(tool.name()))
    }

    /// Return a registered tool by name, even if it is disabled.
    #[must_use]
    pub fn tool(&self, name: &str) -> Option<&RegisteredMcpTool<Counterpart>> {
        self.tool_indices
            .get(name)
            .and_then(|&index| self.tools.get(index))
    }

    /// Return an enabled tool by name.
    #[must_use]
    pub fn enabled_tool(&self, name: &str) -> Option<&RegisteredMcpTool<Counterpart>> {
        self.tool(name)
            .filter(|tool| self.enabled_tools.is_enabled(tool.name()))
    }

    /// Check whether a tool is registered.
    #[must_use]
    pub fn contains_tool(&self, name: &str) -> bool {
        self.tool_indices.contains_key(name)
    }

    /// Adds an admission check for one registered tool, for a tool that
    /// cannot state its rule in [`McpTool::admit`], such as a function tool.
    ///
    /// The check is an async closure of the request. Pass
    /// [`mcp_admission!`](crate::mcp_admission) as the last argument.
    ///
    /// The check runs after the tool's own [`McpTool::admit`] and after the
    /// checks added for the tool before. Registering another tool under the
    /// same name removes it.
    ///
    /// # Errors
    ///
    /// Returns [`UnknownToolError`] if no tool with this name is registered.
    #[cfg(feature = "unstable_mcp_over_acp")]
    pub fn add_tool_admission<F>(
        &mut self,
        name: &str,
        admit: F,
        to_future_hack: impl for<'a> Fn(&'a F, McpAdmission) -> BoxFuture<'a, Result<(), McpRejection>>
        + MaybeSend
        + MaybeSync
        + 'static,
    ) -> Result<(), UnknownToolError>
    where
        F: AsyncFn(McpAdmission) -> Result<(), McpRejection> + MaybeSend + MaybeSync + 'static,
    {
        let tool = self
            .tool_indices
            .get(name)
            .and_then(|&index| self.tools.get_mut(index))
            .ok_or_else(|| UnknownToolError::new(name))?;
        tool.admission.push(admit, to_future_hack);
        Ok(())
    }

    /// Decides whether a request to a server built from this registry is
    /// admitted.
    ///
    /// For a `tools/call` request that names an enabled tool, this is that
    /// tool's [`RegisteredMcpTool::admit`]. Every other request is admitted,
    /// including a call of a tool that is unknown or disabled.
    ///
    /// # Errors
    ///
    /// The future returns the tool's [`McpRejection`].
    #[cfg(feature = "unstable_mcp_over_acp")]
    pub fn admit(&self, request: McpAdmission) -> BoxFuture<'_, Result<(), McpRejection>> {
        match request.tool_name().and_then(|name| self.enabled_tool(name)) {
            Some(tool) => tool.admit(request),
            None => Box::pin(std::future::ready(Ok(()))),
        }
    }

    /// Disable all tools. After calling this, only tools explicitly enabled
    /// with [`enable_tool`](Self::enable_tool) will be available.
    pub fn disable_all_tools(&mut self) {
        self.enabled_tools = EnabledTools::AllowList(HashSet::new());
    }

    /// Enable all tools. After calling this, all tools will be available
    /// except those explicitly disabled with [`disable_tool`](Self::disable_tool).
    pub fn enable_all_tools(&mut self) {
        self.enabled_tools = EnabledTools::DenyList(HashSet::new());
    }

    /// Disable a specific tool by name.
    ///
    /// # Errors
    ///
    /// Returns [`UnknownToolError`] if no tool with this name is registered.
    pub fn disable_tool(&mut self, name: &str) -> Result<(), UnknownToolError> {
        if !self.contains_tool(name) {
            return Err(UnknownToolError::new(name));
        }
        match &mut self.enabled_tools {
            EnabledTools::DenyList(deny) => {
                deny.insert(name.to_string());
            }
            EnabledTools::AllowList(allow) => {
                allow.remove(name);
            }
        }
        Ok(())
    }

    /// Enable a specific tool by name.
    ///
    /// # Errors
    ///
    /// Returns [`UnknownToolError`] if no tool with this name is registered.
    pub fn enable_tool(&mut self, name: &str) -> Result<(), UnknownToolError> {
        if !self.contains_tool(name) {
            return Err(UnknownToolError::new(name));
        }
        match &mut self.enabled_tools {
            EnabledTools::DenyList(deny) => {
                deny.remove(name);
            }
            EnabledTools::AllowList(allow) => {
                allow.insert(name.to_string());
            }
        }
        Ok(())
    }
}

/// Erased version of the MCP tool trait that is dyn-compatible.
trait ErasedMcpTool<Counterpart: Role>: MaybeSend + MaybeSync {
    fn call_tool(
        &self,
        input: Value,
        connection: McpConnectionTo<Counterpart>,
    ) -> BoxFuture<'_, Result<Value, Error>>;

    #[cfg(feature = "unstable_mcp_over_acp")]
    fn admit(&self, request: McpAdmission) -> BoxFuture<'_, Result<(), McpRejection>>;
}

fn make_erased_mcp_tool<R, M>(tool: M) -> Arc<dyn ErasedMcpTool<R>>
where
    R: Role,
    M: McpTool<R> + 'static,
{
    struct ErasedMcpToolImpl<M> {
        tool: M,
    }

    impl<R, M> ErasedMcpTool<R> for ErasedMcpToolImpl<M>
    where
        R: Role,
        M: McpTool<R>,
    {
        fn call_tool(
            &self,
            input: Value,
            context: McpConnectionTo<R>,
        ) -> BoxFuture<'_, Result<Value, Error>> {
            Box::pin(async move {
                let input = serde_json::from_value(input)
                    .map_err(|error| Error::invalid_params().data(error.to_string()))?;
                serde_json::to_value(self.tool.call_tool(input, context).await?)
                    .map_err(|error| Error::internal_error().data(error.to_string()))
            })
        }

        #[cfg(feature = "unstable_mcp_over_acp")]
        fn admit(&self, request: McpAdmission) -> BoxFuture<'_, Result<(), McpRejection>> {
            Box::pin(self.tool.admit(request))
        }
    }

    Arc::new(ErasedMcpToolImpl { tool })
}

fn schema_for_type<T: JsonSchema>() -> Arc<McpToolSchema> {
    let settings = SchemaSettings::draft2020_12();
    let generator = settings.into_generator();
    let schema = generator.into_root_schema_for::<T>();
    let object = serde_json::to_value(schema).expect("failed to serialize schema");
    let Value::Object(object) = object else {
        panic!("Schema serialization produced non-object value: expected JSON object");
    };
    Arc::new(object)
}

fn schema_for_output<T: JsonSchema>() -> Option<Arc<McpToolSchema>> {
    let schema = schema_for_type::<T>();
    match schema.get("type") {
        Some(Value::String(t)) if t == "object" => Some(schema),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;
    use crate::{Channel, mcp_server::McpConnectionContext, role::mcp};

    #[derive(Deserialize, JsonSchema)]
    struct EchoInput {
        message: String,
    }

    struct Echo;

    impl McpTool<mcp::Client> for Echo {
        type Input = EchoInput;
        type Output = String;

        fn name(&self) -> String {
            "echo".to_string()
        }

        fn description(&self) -> String {
            "Echoes the message".to_string()
        }

        fn call_tool(
            &self,
            input: EchoInput,
            _context: McpConnectionTo<mcp::Client>,
        ) -> impl Future<Output = Result<String, Error>> + Send {
            std::future::ready(Ok(input.message))
        }
    }

    #[test]
    fn call_tool_reports_bad_arguments_as_invalid_params() {
        let (channel, _peer) = Channel::duplex();
        futures::executor::block_on(mcp::Server.builder().connect_with(
            channel,
            async |connection| {
                let context = McpConnectionTo {
                    context: McpConnectionContext::Standalone,
                    connection,
                    #[cfg(feature = "unstable_mcp_over_acp")]
                    cleanup: None,
                };
                let mut registry = McpToolRegistry::default();
                registry.register_tool(Echo);
                let tool = registry.tool("echo").expect("echo is registered");

                let output = tool
                    .call_tool(serde_json::json!({ "message": "hi" }), context.clone())
                    .await?;
                assert_eq!(output, Value::String("hi".to_string()));

                let error = tool
                    .call_tool(serde_json::json!({ "msg": "hi" }), context)
                    .await
                    .expect_err("mismatched arguments are rejected");
                assert_eq!(error.code, Error::invalid_params().code);
                Ok(())
            },
        ))
        .unwrap();
    }

    #[cfg(feature = "unstable_mcp_over_acp")]
    #[test]
    fn registry_admits_by_the_rule_of_the_enabled_tool_a_call_names() {
        fn admit(
            registry: &McpToolRegistry<mcp::Client>,
            method: &str,
            tool: &str,
        ) -> Result<(), McpRejection> {
            let params = serde_json::json!({ "name": tool });
            let request = McpAdmission::new("server", "request", method)
                .with_params(params.as_object().unwrap().clone());
            futures::executor::block_on(registry.admit(request))
        }

        let mut registry = McpToolRegistry::default();
        registry.register_tool(Echo);
        assert_eq!(
            registry
                .add_tool_admission("ech", async |_request| Ok(()), crate::mcp_admission!())
                .unwrap_err()
                .name(),
            "ech"
        );
        assert_eq!(admit(&registry, "tools/call", "echo"), Ok(()));

        registry
            .add_tool_admission(
                "echo",
                async |request| {
                    request.require_session_id()?;
                    Ok(())
                },
                crate::mcp_admission!(),
            )
            .unwrap();
        assert_eq!(
            admit(&registry, "tools/call", "echo"),
            Err(McpRejection::session_required())
        );
        // Only a call of the tool is its business.
        assert_eq!(admit(&registry, "tools/list", "echo"), Ok(()));
        assert_eq!(admit(&registry, "tools/call", "missing"), Ok(()));

        registry.disable_tool("echo").unwrap();
        assert_eq!(admit(&registry, "tools/call", "echo"), Ok(()));
        registry.enable_tool("echo").unwrap();
        assert_eq!(
            admit(&registry, "tools/call", "echo"),
            Err(McpRejection::session_required())
        );

        // Registering the tool again replaces it and the checks added for it.
        registry.register_tool(Echo);
        assert_eq!(admit(&registry, "tools/call", "echo"), Ok(()));
    }
}
