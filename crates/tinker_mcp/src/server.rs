//! The MCP tools and their calls over the shared tinker registry.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, MetaObject, PaginatedRequestParams, ProgressNotificationParam,
    ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::{Map, Value, json};
use tinker_core::{Ctx, Effect, Error, Execution, Registry, changes, path};

use crate::schema::{APPLY, input_schema, output_schema};

#[derive(Debug)]
pub(crate) struct Server {
    registry: Arc<Registry>,
    context: Ctx,
    tools: Vec<RegisteredTool>,
}

#[derive(Debug)]
struct RegisteredTool {
    tool: Tool,
    path: &'static [&'static str],
    writes: bool,
    wrapped: bool,
}

const TOOLSET: &str = "io.github.plugfox.tinker/toolset";

impl Server {
    pub(crate) fn new(registry: Registry, context: Ctx) -> Result<Self, Error> {
        let tools = registry
            .iter()
            .map(|command| {
                let meta = command.meta();
                let name = path::mcp_name(meta.path);
                let (writes, destructive) = match meta.effect {
                    Effect::ReadOnly => (false, false),
                    Effect::Writes { destructive } => (true, destructive),
                };
                let schema_error =
                    |reason| Error::Failed(format!("invalid schema for {name}: {reason}"));
                let input = input_schema(command.input_schema(), writes).map_err(schema_error)?;
                let (output, wrapped) =
                    output_schema(command.output_schema()).map_err(schema_error)?;
                let mut tool = Tool::new(name, meta.summary, input);
                tool.output_schema = Some(Arc::new(output));

                // Mutant (`mutant_mcp_metadata_omitted`): omit command annotations and toolsets.
                if !cfg!(mutant = "mutant_mcp_metadata_omitted") {
                    let mut metadata = MetaObject::new();
                    metadata.insert(TOOLSET.into(), json!(meta.toolset()));
                    tool = tool
                        .with_meta(metadata)
                        .with_annotations(ToolAnnotations::from_raw(
                            None,
                            Some(!writes),
                            Some(destructive),
                            Some(meta.idempotent),
                            None,
                        ));
                }
                Ok(RegisteredTool {
                    tool,
                    path: meta.path,
                    writes,
                    wrapped,
                })
            })
            .collect::<Result<_, Error>>()?;
        Ok(Self {
            registry: Arc::new(registry),
            context,
            tools,
        })
    }

    fn find(&self, name: &str) -> Option<&RegisteredTool> {
        self.tools.iter().find(|entry| entry.tool.name == name)
    }
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("tinker", env!("CARGO_PKG_VERSION")))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.find(name).map(|entry| entry.tool.clone())
    }

    fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListToolsResult, ErrorData>> {
        std::future::ready(if request.is_some_and(|page| page.cursor.is_some()) {
            Err(ErrorData::invalid_params(
                "the tool list fits in one page",
                None,
            ))
        } else {
            Ok(ListToolsResult::with_all_items(
                self.tools.iter().map(|entry| entry.tool.clone()).collect(),
            ))
        })
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let RegisteredTool {
            path,
            writes,
            wrapped,
            ..
        } = *self.find(&request.name).ok_or_else(|| {
            ErrorData::invalid_params(format!("unknown tool {:?}", request.name), None)
        })?;
        let registry = Arc::clone(&self.registry);
        let context = self.context.clone().with_execution(execution(context));
        let result = tokio::task::spawn_blocking(move || {
            let invoke = || {
                execute(
                    &registry,
                    &context,
                    path,
                    writes,
                    wrapped,
                    request.arguments.unwrap_or_default(),
                )
            };
            // Mutant (`mutant_mcp_panic_unhandled`): let the worker unwind instead of producing a tool error.
            if cfg!(mutant = "mutant_mcp_panic_unhandled") {
                return invoke().unwrap_or_else(|error| tool_error(error.to_string()));
            }
            match catch_unwind(AssertUnwindSafe(invoke)) {
                Ok(result) => result.unwrap_or_else(|error| tool_error(error.to_string())),
                Err(_) => tool_error(format!("command {} panicked", path.join(" "))),
            }
        })
        .await
        .map_err(|_| ErrorData::internal_error("the tool worker did not finish", None))?;
        Ok(result.into())
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "MCP represents progress counters as protocol numbers"
)]
fn execution(context: RequestContext<RoleServer>) -> Execution {
    let mut execution = Execution::default().with_cancellation(move || context.ct.is_cancelled());
    if let Some(token) = context.meta.get_progress_token() {
        let runtime = tokio::runtime::Handle::current();
        let peer = context.peer;
        execution = execution.with_progress(move |progress| {
            let mut notification =
                ProgressNotificationParam::new(token.clone(), progress.completed as f64)
                    .with_message(progress.message);
            notification.total = progress.total.map(|total| total as f64);
            let _ = runtime.block_on(peer.notify_progress(notification));
        });
    }
    execution
}

fn execute(
    registry: &Registry,
    context: &Ctx,
    path: &[&str],
    writes: bool,
    wrapped: bool,
    mut args: Map<String, Value>,
) -> Result<CallToolResult, Error> {
    context.execution().check()?;
    let apply = writes && apply_arg(&mut args)?;
    let command = registry
        .get(path)
        .ok_or_else(|| Error::Failed(format!("command {} disappeared", path.join(" "))))?;
    let invocation = context.clone().with_preview(!apply);
    let output = command.run_json(&invocation, Value::Object(args))?;
    context.execution().check()?;
    let value = output.json()?;
    let value = if wrapped {
        json!({"result": value})
    } else {
        value
    };
    let mut result = CallToolResult::structured(value);

    if let Some(proposed) = output.changes() {
        if !writes {
            return Err(Error::Failed(
                "a read-only command proposed file changes".into(),
            ));
        }
        let mut diff = Vec::new();
        proposed.render_diff(context, &mut diff)?;
        if !diff.is_empty() {
            result.content.push(ContentBlock::text(
                String::from_utf8_lossy(&diff).into_owned(),
            ));
        }
        // Mutant (`mutant_fix_mcp_applies_preview`): apply even when the command requires a preview.
        if apply && (cfg!(mutant = "mutant_fix_mcp_applies_preview") || !output.force_preview()) {
            let applied = changes::apply(proposed, context)?;
            result.content.extend(
                applied
                    .paths
                    .into_iter()
                    .map(|path| ContentBlock::text(format!("wrote {path}"))),
            );
        }
    }
    Ok(result)
}

fn apply_arg(args: &mut Map<String, Value>) -> Result<bool, Error> {
    match args.remove(APPLY) {
        // Mutant (`mutant_mcp_apply_by_default`): absent apply authorizes writes.
        None => Ok(cfg!(mutant = "mutant_mcp_apply_by_default")),
        Some(Value::Bool(apply)) => Ok(apply),
        Some(_) => Err(Error::Usage(format!("{APPLY} must be a boolean"))),
    }
}

fn tool_error(message: String) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message)])
}
