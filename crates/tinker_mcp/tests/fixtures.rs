//! A real stdio exchange with a registry of synthetic commands.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread::{self, ThreadId};
use std::time::Duration;

use clap::Args;
use libtest_mimic::{Arguments, Trial};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tinker_core::{
    Change, Changes, Command, Ctx, Effect, Error, GROUPS, Meta, Progress, Registry, Render,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command as Process};

const CHILD: &str = "--test-stdio-server";
const STDOUT_LINE: &str = "a synthetic command wrote to stdout";

fn main() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == CHILD) {
        let root = PathBuf::from(args.next().expect("missing workspace root"));
        tinker_mcp::serve_stdio(registry(), &root).expect("serve the fixture registry");
        return;
    }

    libtest_mimic::run(
        &Arguments::from_args(),
        vec![
            trial(
                "tool_list_matches_the_registered_commands",
                tool_list_matches_the_registered_commands(),
            ),
            trial(
                "writes_require_explicit_apply_within_the_workspace",
                writes_require_explicit_apply_within_the_workspace(),
            ),
            trial(
                "a_panicking_command_is_a_tool_error_and_the_server_keeps_serving",
                a_panicking_command_is_a_tool_error_and_the_server_keeps_serving(),
            ),
            trial(
                "stdio_keeps_command_stdout_out_of_the_protocol",
                stdio_keeps_command_stdout_out_of_the_protocol(),
            ),
            trial(
                "stdio_progress_uses_the_callers_token",
                stdio_progress_uses_the_callers_token(),
            ),
        ],
    )
    .exit();
}

fn trial(name: &str, test: impl Future<Output = ()> + Send + 'static) -> Trial {
    Trial::test(name, || {
        tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(10), test)
                    .await
                    .expect("fixture timed out");
            });
        Ok(())
    })
}

struct Client {
    child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    next_id: u64,
}

impl Client {
    async fn start(root: &Path) -> Self {
        let mut child = Process::new(std::env::current_exe().unwrap())
            .arg(CHILD)
            .arg(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut client = Self {
            child,
            input,
            output,
            next_id: 1,
        };
        let initialized = client
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": {"name": "fixture-client", "version": "1"}
                }),
            )
            .await;
        assert_eq!(initialized["result"]["protocolVersion"], "2025-11-25");
        assert!(initialized["result"]["capabilities"]["tools"].is_object());
        client
            .send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await;
        client
    }

    async fn send(&mut self, request: Value) {
        self.input
            .write_all(request.to_string().as_bytes())
            .await
            .unwrap();
        self.input.write_all(b"\n").await.unwrap();
        self.input.flush().await.unwrap();
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        let line = self
            .output
            .next_line()
            .await
            .unwrap()
            .expect("MCP output closed before response");
        let response: Value =
            serde_json::from_str(&line).unwrap_or_else(|_| panic!("non-protocol stdout: {line:?}"));
        assert_eq!(response["id"], id, "{response}");
        response
    }

    async fn tool(&mut self, name: &str, arguments: Value) -> Value {
        let response = self
            .request("tools/call", json!({"name": name, "arguments": arguments}))
            .await;
        assert!(response["result"].is_object(), "{response}");
        response["result"].clone()
    }

    async fn finish(self) -> String {
        let Self {
            mut child,
            input,
            mut output,
            ..
        } = self;
        drop(input);
        let mut diagnostics = String::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut diagnostics)
            .await
            .unwrap();
        assert!(child.wait().await.unwrap().success(), "{diagnostics}");
        assert_eq!(output.next_line().await.unwrap(), None);
        diagnostics
    }
}

async fn tool_list_matches_the_registered_commands() {
    let workspace = tempfile::tempdir().unwrap();
    let mut client = Client::start(workspace.path()).await;
    let response = client.request("tools/list", json!({})).await;
    let tools = response["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 3);
    assert!(tools[2]["inputSchema"]["$defs"].is_null(), "{tools:?}");
    assert_eq!(
        tools[2]["inputSchema"]["properties"]["options"]["type"],
        "object"
    );
    assert!(
        tools[1]["annotations"]["destructiveHint"]
            .as_bool()
            .unwrap()
    );
    assert_eq!(
        tools[1]["_meta"]["io.github.plugfox.tinker/toolset"],
        "fixtures"
    );
    assert!(tools[1]["outputSchema"]["properties"]["changes"].is_null());
    assert_eq!(tools[2]["_meta"]["io.github.plugfox.tinker/toolset"], "svg");
    client.finish().await;
    insta::assert_snapshot!("mcp_tools", serde_json::to_string_pretty(tools).unwrap());
}

async fn writes_require_explicit_apply_within_the_workspace() {
    let scratch = tempfile::tempdir().unwrap();
    let workspace = scratch.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let target = workspace.join("result.txt");
    let outside = scratch.path().join("outside.txt");
    let mut client = Client::start(&workspace).await;
    for args in [
        json!({"path": "result.txt"}),
        json!({"path": "result.txt", "apply": false}),
    ] {
        let result = client.tool("fixture-write", args).await;
        assert_eq!(result["isError"], false, "{result}");
        assert_eq!(result["structuredContent"]["path"], "result.txt");
        let diff = result["content"][1]["text"].as_str().unwrap();
        assert!(diff.contains("+synthetic output"), "{diff}");
        assert!(!target.exists());
    }

    let invalid = client
        .tool(
            "fixture-write",
            json!({"path": "result.txt", "apply": "true"}),
        )
        .await;
    assert_eq!(invalid["isError"], true);
    assert_eq!(invalid["content"][0]["text"], "apply must be a boolean");
    assert!(!target.exists());

    let preview = client
        .tool(
            "fixture-write",
            json!({"path": "preview.txt", "apply": true}),
        )
        .await;
    assert_eq!(preview["isError"], false, "{preview}");
    assert!(
        preview["content"][1]["text"]
            .as_str()
            .unwrap()
            .contains("+synthetic output")
    );
    assert!(!workspace.join("preview.txt").exists());

    let applied = client
        .tool(
            "fixture-write",
            json!({"path": "result.txt", "apply": true}),
        )
        .await;
    assert_eq!(applied["isError"], false, "{applied}");
    assert_eq!(
        std::fs::read_to_string(target).unwrap(),
        "synthetic output\n"
    );

    let refused = client
        .tool(
            "fixture-write",
            json!({"path": "../outside.txt", "apply": true}),
        )
        .await;
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(!outside.exists());
    client.finish().await;
}

async fn a_panicking_command_is_a_tool_error_and_the_server_keeps_serving() {
    let workspace = tempfile::tempdir().unwrap();
    let mut client = Client::start(workspace.path()).await;
    let result = client.tool("fixture-panic", json!({})).await;
    assert_eq!(result["isError"], true);
    assert_eq!(
        result["content"][0]["text"],
        "command fixture-panic panicked"
    );
    let result = client
        .tool(
            "svg_fixture-read",
            json!({"options": {"message": "healthy"}}),
        )
        .await;
    assert_eq!(result["isError"], false);
    assert_eq!(
        result["structuredContent"],
        json!({"result": ["healthy", "worker"]})
    );
    client.finish().await;
}

async fn stdio_keeps_command_stdout_out_of_the_protocol() {
    let workspace = tempfile::tempdir().unwrap();
    let mut client = Client::start(workspace.path()).await;
    let result = client
        .tool(
            "svg_fixture-read",
            json!({"options": {"message": "healthy"}}),
        )
        .await;
    assert_eq!(
        result["structuredContent"],
        json!({"result": ["healthy", "worker"]})
    );
    let stderr = client.finish().await;
    assert!(stderr.lines().any(|line| line == STDOUT_LINE), "{stderr}");
}

async fn stdio_progress_uses_the_callers_token() {
    let workspace = tempfile::tempdir().unwrap();
    let mut client = Client::start(workspace.path()).await;
    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": 19,
            "method": "tools/call",
            "params": {
                "name": "svg_fixture-read",
                "arguments": {"options": {"message": "progress"}},
                "_meta": {"progressToken": "fixture progress"},
            },
        }))
        .await;
    let first = client.output.next_line().await.unwrap().unwrap();
    let event: Value = serde_json::from_str(&first).unwrap();
    assert_eq!(
        event,
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/progress",
            "params": {
                "progressToken": "fixture progress", "progress": 1.0, "total": 2.0,
                "message": "read the message",
            },
        })
    );
    let second = client.output.next_line().await.unwrap().unwrap();
    let response: Value = serde_json::from_str(&second).unwrap();
    assert_eq!(response["id"], 19);
    assert_eq!(response["result"]["isError"], false);
    client.finish().await;
}

fn registry() -> Registry {
    let mut registry = Registry::new(GROUPS);
    registry.add(Reader {
        runtime_thread: thread::current().id(),
    });
    registry.add(Panics);
    registry.add(Writer);
    registry
}

const fn meta(path: &'static [&'static str], summary: &'static str) -> Meta {
    Meta {
        path,
        summary,
        toolset: None,
        effect: Effect::ReadOnly,
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &[],
    }
}

struct Reader {
    runtime_thread: ThreadId,
}

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
struct ReadInput {
    #[command(flatten)]
    options: ReadOptions,
}

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
struct ReadOptions {
    #[arg(long)]
    message: String,
}

#[derive(JsonSchema, Serialize)]
#[serde(transparent)]
struct Listing(Vec<String>);

impl Render for Listing {
    fn render(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(out, "{}", self.0.join(" "))
    }
}

impl Command for Reader {
    type Input = ReadInput;
    type Output = Listing;

    const META: Meta = meta(&["svg", "fixture-read"], "Read a synthetic message");

    fn run(&self, ctx: &Ctx, input: ReadInput) -> Result<Listing, Error> {
        ctx.execution().report(Progress {
            completed: 1,
            total: Some(2),
            message: "read the message",
        });
        println!("{STDOUT_LINE}");
        let thread = if thread::current().id() == self.runtime_thread {
            "runtime"
        } else {
            "worker"
        };
        Ok(Listing(vec![input.options.message, thread.into()]))
    }
}

struct Panics;

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
struct Empty {}

impl Command for Panics {
    type Input = Empty;
    type Output = Listing;

    const META: Meta = meta(&["fixture-panic"], "Panic for the synthetic test");

    fn run(&self, _: &Ctx, _: Empty) -> Result<Listing, Error> {
        panic!("synthetic panic")
    }
}

struct Writer;

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct WriteInput {
    path: PathBuf,
}

#[derive(JsonSchema, Serialize)]
struct WriteOutput {
    path: String,
    #[serde(skip_serializing)]
    changes: Changes,
    #[serde(skip)]
    preview: bool,
}

impl Render for WriteOutput {
    fn render(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(out, "{}", self.path)
    }

    fn changes(&self) -> Option<&Changes> {
        Some(&self.changes)
    }

    fn force_preview(&self) -> bool {
        self.preview
    }
}

impl Command for Writer {
    type Input = WriteInput;
    type Output = WriteOutput;

    const META: Meta = Meta {
        effect: Effect::Writes { destructive: true },
        toolset: Some("fixtures"),
        idempotent: false,
        ..meta(&["fixture-write"], "Propose writing a synthetic file")
    };

    fn run(&self, ctx: &Ctx, input: WriteInput) -> Result<WriteOutput, Error> {
        Ok(WriteOutput {
            path: ctx.relative(&input.path),
            preview: input.path == Path::new("preview.txt"),
            changes: Changes(vec![Change::Create {
                path: input.path,
                bytes: b"synthetic output\n".to_vec(),
            }]),
        })
    }
}
