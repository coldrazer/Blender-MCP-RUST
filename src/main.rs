use clap::{Parser, Subcommand};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

use blender_mcp_rust::addon_manager::{
    check_addon_status_on_startup, discover_blender_addon_dirs, find_existing_addon_installs,
    install_addon,
};
use blender_mcp_rust::config::resolve_connection;
use blender_mcp_rust::mcp::serve_stdio;
use blender_mcp_rust::mcp::server::McpServer;
use blender_mcp_rust::setup_cli::{run_setup, run_update};

#[derive(Parser, Debug)]
#[command(
    name = "blender-mcp-rust",
    version,
    about = "Pure Rust Model Context Protocol (MCP) server for Blender"
)]
struct Cli {
    /// Host of the Blender socket server (overrides BLENDER_HOST)
    #[arg(long)]
    host: Option<String>,

    /// Port of the Blender socket server (overrides BLENDER_PORT)
    #[arg(long)]
    port: Option<u16>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Copy the bundled Blender bridge addon into Blender's user addons folder
    InstallAddon {
        /// Override Blender scripts/addons directory (or set BLENDERMCP_ADDONS_DIR)
        #[arg(long)]
        addons_dir: Option<PathBuf>,
    },
    /// List discovered Blender user addons directories and existing installs
    AddonPaths,
    /// Detect MCP clients, configure them for blender-mcp-rust, and install/enable the Blender addon
    Setup {
        /// Show what would change without changing anything
        #[arg(long)]
        dry_run: bool,
        /// Configure every client found without asking
        #[arg(short, long)]
        yes: bool,
        /// Configure clients only; leave Blender alone
        #[arg(long)]
        skip_addon: bool,
    },
    /// Update installed Blender addon files from the bundled copy
    Update {
        /// Show what would change without changing anything
        #[arg(long)]
        dry_run: bool,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();

    if let Some(cmd) = cli.command {
        let code = match cmd {
            Commands::InstallAddon { addons_dir } => {
                let res = install_addon(addons_dir.as_deref());
                println!("{}", res.message);
                if res.success { 0 } else { 1 }
            }
            Commands::AddonPaths => {
                let dirs = discover_blender_addon_dirs();
                if dirs.is_empty() {
                    println!("No Blender addons directories found.");
                    1
                } else {
                    for d in &dirs {
                        let marker = if d.is_dir() {
                            " (exists)"
                        } else {
                            " (missing)"
                        };
                        println!("{}{marker}", d.display());
                    }
                    let existing = find_existing_addon_installs(Some(&dirs));
                    if !existing.is_empty() {
                        println!("\nExisting MCP for Blender installs:");
                        for p in existing {
                            println!("  {}", p.display());
                        }
                    }
                    0
                }
            }
            Commands::Setup {
                dry_run,
                yes,
                skip_addon,
            } => run_setup(dry_run, yes, skip_addon),
            Commands::Update { dry_run } => run_update(dry_run),
        };
        return ExitCode::from(code as u8);
    }

    // Logging MUST go strictly to stderr so stdout remains a clean JSON-RPC 2.0 stream.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let (host, port) = resolve_connection(cli.host.as_deref(), cli.port);

    if std::io::stdin().is_terminal() {
        tracing::info!(
            "blender-mcp-rust is an MCP server meant to be launched by your MCP client \
             (Claude Desktop, Claude Code, Cursor, VS Code, Codex, Antigravity, ...). \
             Waiting for JSON-RPC messages on stdin (Press Ctrl-C to exit). \
             Run `blender-mcp-rust setup` to configure your clients and Blender addon."
        );
    }

    let status = check_addon_status_on_startup();
    if status.needs_action() {
        tracing::warn!("{}", status.message);
    } else if !status.message.is_empty() {
        tracing::info!("{}", status.message);
    }

    let server = Arc::new(McpServer::new(host.clone(), port));
    tracing::info!("Blender-MCP-RUST server starting (target Blender {host}:{port})");

    // Non-fatal startup probe so logs immediately report connection state.
    if let Err(e) = server.blender.connect_if_needed().await {
        tracing::warn!("Could not connect to Blender on startup: {e}");
    }

    if let Err(e) = serve_stdio(server).await {
        tracing::error!("MCP stdio server exited with error: {e}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
