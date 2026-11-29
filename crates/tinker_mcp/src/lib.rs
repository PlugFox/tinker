//! The tinker registry as an MCP server over stdio.

#![deny(clippy::print_stdout)]

mod schema;
mod server;

use std::path::Path;

use filedescriptor::{FileDescriptor, StdioDescriptor};
use rmcp::ServiceExt;
use tinker_core::{Ctx, Error, Registry};

use server::Server;

/// Serve the registry over stdio until the MCP client closes the transport.
///
/// Call this once from the process entry point before taking any standard-stream
/// locks. The original stdout belongs to the transport for the rest of the process.
///
/// # Errors
///
/// Returns an error if tool registration, stdio setup or serving the MCP connection fails.
pub fn serve_stdio(registry: Registry, root: &Path) -> Result<(), Error> {
    serve_stdio_with_config(registry, root, None)
}

/// Serve the registry using the explicit project configuration file when provided.
///
/// # Errors
///
/// Returns an error if the configuration is invalid or serving the connection fails.
pub fn serve_stdio_with_config(
    registry: Registry,
    root: &Path,
    config: Option<&Path>,
) -> Result<(), Error> {
    let context = registry.context_with_config(root, config)?;
    serve_stdio_with_context(registry, context)
}

/// Serve the registry with a workspace context initialized by the process entry point.
///
/// # Errors
///
/// Returns an error if tool registration, stdio setup or serving the MCP connection fails.
pub fn serve_stdio_with_context(registry: Registry, context: Ctx) -> Result<(), Error> {
    let stderr = std::io::stderr();
    // Mutant (`mutant_mcp_stdout_not_redirected`): leave ordinary stdout on the transport pipe.
    let stdout = if cfg!(mutant = "mutant_mcp_stdout_not_redirected") {
        FileDescriptor::dup(&std::io::stdout())
    } else {
        FileDescriptor::redirect_stdio(&stderr, StdioDescriptor::Stdout)
    }
    .map_err(|error| Error::Failed(format!("could not redirect stdout: {error}")))?;
    let protocol = stdout
        .as_file()
        .map_err(|error| Error::Failed(format!("could not open the MCP output stream: {error}")))?;
    drop(stdout);
    let server = Server::new(registry, context)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .map_err(|error| Error::Failed(format!("could not start the MCP runtime: {error}")))?;
    let result = runtime.block_on(async {
        let transport = (tokio::io::stdin(), tokio::fs::File::from_std(protocol));
        let running = server
            .serve(transport)
            .await
            .map_err(|error| Error::Failed(format!("could not initialize MCP: {error}")))?;
        running
            .waiting()
            .await
            .map_err(|error| Error::Failed(format!("MCP service failed: {error}")))?;
        Ok(())
    });
    // A pending blocking stdin read cannot be cancelled if the client drops the output
    // pipe first. The MCP process exits as soon as this front end returns.
    runtime.shutdown_background();
    result
}
