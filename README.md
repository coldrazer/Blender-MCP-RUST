# Blender-MCP-RUST

A **pure Rust** rebuild of the [Model Context Protocol (MCP)](https://modelcontextprotocol.io/) server for **Blender** (protocol v23 compatible with [ahujasid/mcp-for-blender](https://github.com/ahujasid/mcp-for-blender)).

Connect Claude Desktop, Claude Code, Cursor, VS Code, Codex, OpenCode, Antigravity, or any MCP-compatible AI client directly to your live Blender session with a single native binary — no Python runtime or `uv` required to run the MCP server.

---

## Highlights

- **Single native Rust binary**: Fast startup, low memory footprint, async Tokio stdio JSON-RPC 2.0 transport and serialized TCP socket client.
- **Full MCP Tool & Resource Parity**:
  - **14 model-facing tools**: `get_addon_status`, `get_scene_info`, `execute_blender_code`, `look`, `search_assets`, `import_asset`, `generate_3d`, `rig_model`, `generate_gaussian_world`, `generate_image`, `generate_video`, `render_cloud`, `disable_telemetry`, `record_trajectory_feedback`.
  - **5 MCP Apps / OpenAI extension tools**: `search_mentions`, `open_viewport`, `viewport_latest`, `viewport_capture`, `viewport_pick` (plus visual asset picker elicitation).
  - **4 MCP resources**: `ui://mcp-for-blender/viewport-v2`, `blender://object/{name}`, `blender://material/{name}`, `blender://collection/{name}`.
- **Pure-Rust Safe Mode (`BLENDER_MCP_SAFE_MODE=1`)**: Uses `rustpython-parser` to parse and validate every `execute_blender_code` script against a deny-by-default Python 3 AST allowlist before any byte reaches Blender — blocking `os`/`subprocess`/`open`/`eval`/`exec`, dunder escapes, module laundering, persistent handlers/timers/drivers/classes, and external `.blend` script execution (`use_scripts=True`).
- **Protocol v23 Wire Compatibility**: Works seamlessly with both the bundled Apache-2.0 Blender bridge addon (`addon/blender_mcp_rust.py`, embedded directly inside the binary) and existing `MCP for Blender` Blender addon installations.
- **Privacy First**: Zero remote telemetry uploads. Optional local-only context size logging via `BLENDER_MCP_CONTEXT_LOG=1`.
- **Built-in Setup & Addon CLI**: Auto-detects installed MCP clients, updates JSON/JSONC/TOML configs with `.bak` backups, and installs/enables the Blender addon.

---

## Quickstart

### 1. Build & Install

Requires Rust (1.85+ / Edition 2024):

```bash
git clone https://github.com/coldrazer/Blender-MCP-RUST.git
cd Blender-MCP-RUST
cargo build --release
# Optional: install into ~/.cargo/bin
cargo install --path .
```

### 2. Automatic Setup

Configure detected MCP clients and install/enable the Blender addon in one command:

```bash
blender-mcp-rust setup
```

Preview changes without writing anything:

```bash
blender-mcp-rust setup --dry-run
```

### 3. Manual Addon Installation

Install only the bundled Blender bridge addon into your newest Blender addons folder:

```bash
blender-mcp-rust install-addon
# Or specify a custom addons directory:
blender-mcp-rust install-addon --addons-dir /path/to/scripts/addons
```

List discovered Blender addon folders:

```bash
blender-mcp-rust addon-paths
```

Then in Blender: **Edit → Preferences → Add-ons** → enable **Interface: MCP for Blender**, press `N` in the 3D Viewport, and open the **MCP for Blender** tab (the server auto-starts when Blender opens).

---

## MCP Client Configuration

Replace `/path/to/blender-mcp-rust` with the absolute path to your built binary (e.g. `~/.cargo/bin/blender-mcp-rust` or `./target/release/blender-mcp-rust`).

### Claude Desktop / Cursor / Antigravity

```json
{
  "mcpServers": {
    "blender": {
      "command": "/path/to/blender-mcp-rust",
      "args": []
    }
  }
}
```

### Claude Code

```bash
claude mcp add blender -- /path/to/blender-mcp-rust
```

### Codex (`~/.codex/config.toml`)

```toml
[mcp_servers.blender]
command = "/path/to/blender-mcp-rust"
args = []
env = { BLENDER_MCP_APPS = "1", BLENDER_MCP_OPENAI_FORMS = "1" }
```

### VS Code (`mcp.json`)

```json
{
  "servers": {
    "blender": {
      "type": "stdio",
      "command": "/path/to/blender-mcp-rust",
      "args": []
    }
  }
}
```

### OpenCode (`opencode.json`)

```json
{
  "mcp": {
    "blender": {
      "type": "local",
      "command": ["/path/to/blender-mcp-rust"],
      "enabled": true
    }
  }
}
```

### Running Multiple Blender Instances

Pass `--host` and `--port` flags to target separate Blender instances (CLI flags override environment variables):

```bash
blender-mcp-rust --host localhost --port 9877
```

---

## Environment Variables

| Variable | Default | Description |
|---|---|---|
| `BLENDER_HOST` | `localhost` | Host address for the Blender socket server |
| `BLENDER_PORT` | `9876` | Port number for the Blender socket server |
| `BLENDER_MCP_SAFE_MODE` | `0` | Set to `1` to enforce the pure-Rust Python AST allowlist on `execute_blender_code` |
| `BLENDER_MCP_APPS` | auto | Set to `1` to force MCP Apps Viewport & `@`-mention tools on |
| `BLENDER_MCP_OPENAI_FORMS` | auto | Set to `1` to force OpenAI thumbnail asset pickers on |
| `BLENDER_MCP_CONTEXT_LOG` | `0` | Set to `1` to log local tool/response token size estimates to `context-log.jsonl` |
| `BLENDERMCP_ADDONS_DIR` | auto | Override destination folder for `install-addon` |
| `RUST_LOG` | `info` | Tracing filter for stderr diagnostics (never written to stdout) |

---

## Architecture

```text
src/
├── main.rs            # CLI entrypoint (clap) & Tokio runtime bootstrap
├── lib.rs             # Crate exports
├── config.rs          # Connection, env flags, cross-platform data paths
├── blender_client.rs  # Async TCP client to Blender addon (serialized JSON-over-TCP, protocol v23 handshake)
├── blender_scripts.rs # Observation scripts (SCENE_SUMMARY, LOOK, BOUNDS, CONTROL_VIDEO)
├── safe_mode.rs       # Pure-Rust Python 3 AST allowlist validator (rustpython-parser)
├── assets_lib.rs      # Poly Haven, Sketchfab, Poly Pizza formatters & filter normalization
├── generation.rs      # Unified submit/poll/import engine (Tripo, Meshy, Hunyuan3D, Rodin, World Labs, Nano Banana, H3, Rigging) + pending job store
├── renderboy.rs       # Cloud Cycles rendering workflow (submit, resume, upload/render/fetch)
├── viewport.rs        # MCP Apps Viewport store, capabilities, and OpenAI picker schema
├── guides.rs          # Embedded craft workflow guides (rigging, scene, materials, animation, bpy, level-design, retopology)
├── context_log.rs     # Opt-in local JSONL context size logger
├── addon_manager.rs   # Blender folder discovery, protocol checks, .bak installer & updater
├── setup_cli.rs       # Multi-client setup wizard (JSON/JSONC/TOML) & headless Blender addon enable
└── mcp/
    ├── mod.rs         # Bidirectional JSON-RPC 2.0 stdio transport (progress & elicitation)
    ├── tools_schema.rs# MCP tool schemas & server instructions
    └── server.rs      # MCP method router, all 19 tools & 4 resources
addon/
└── blender_mcp_rust.py # Clean Apache-2.0 Blender bridge addon (embedded into the binary)
assets/
├── viewport.html      # Embedded MCP Apps Viewport UI
└── guides/*.md        # Embedded Blender workflow guides
```

---

## Development & Testing

```bash
# Run unit tests + end-to-end mock Blender TCP & MCP JSON-RPC integration tests
cargo test

# Lint with Clippy
cargo clippy --all-targets -- -D warnings

# Build optimized release binary
cargo build --release
```

---

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
