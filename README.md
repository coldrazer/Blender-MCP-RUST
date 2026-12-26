<div align="center">

<img src="assets/banner.jpg" alt="Blender-MCP-RUST — Pure Rust Model Context Protocol Server for Blender" width="100%" />

<br />

# Blender-MCP-RUST

**A pure Rust, zero-Python-runtime Model Context Protocol (MCP) server for Blender.**

*Protocol v23 wire-compatible rebuild of [`ahujasid/mcp-for-blender`](https://github.com/ahujasid/mcp-for-blender) — compiled into a single 5.9 MB native binary with a built-in pure-Rust Python 3 AST Safe Mode validator.*

[![CI](https://github.com/coldrazer/Blender-MCP-RUST/actions/workflows/ci.yml/badge.svg)](https://github.com/coldrazer/Blender-MCP-RUST/actions/workflows/ci.yml)
[![Release](https://github.com/coldrazer/Blender-MCP-RUST/actions/workflows/release.yml/badge.svg)](https://github.com/coldrazer/Blender-MCP-RUST/releases)
[![Rust](https://img.shields.io/badge/Rust-Edition%202024-DE5833?logo=rust&logoColor=white)](Cargo.toml)
[![Protocol](https://img.shields.io/badge/Blender%20Protocol-v23-EA7600?logo=blender&logoColor=white)](src/blender_client.rs)
[![MCP](https://img.shields.io/badge/MCP-JSON--RPC%202.0-38BDF8)](src/mcp/mod.rs)
[![License](https://img.shields.io/badge/License-Apache--2.0-2DD4BF)](LICENSE)

[Quickstart](#-quickstart) · [Benchmarks](#-benchmarks--performance) · [Architecture](#-architecture) · [Tools & Resources](#-mcp-tools--resources) · [Safe Mode](#-safe-mode-security) · [Client Setup](#-mcp-client-configuration)

</div>

---

## Why Blender-MCP-RUST?

| Metric | **Blender-MCP-RUST** | Python 3 Baseline | Improvement |
|---|---:|---:|---:|
| **MCP Session Handshake** (`initialize` + `tools/list`) | **5.4 ms** | 64.8 ms | **12.1× faster** |
| **CLI Cold Start** | **3.4 ms** | 12.9 ms | **3.7× faster** |
| **Peak Resident Memory (RSS)** | **6.6 MB** | 28.4 MB | **4.3× lower** |
| **Safe Mode AST Validation** (medium 25-line `bpy` script) | **68.8 µs** | 755.5 µs | **11.0× faster** |
| **Hostile Script Rejection** (`bpy.ops` laundering) | **3.8 µs** | 66.4 µs | **17.3× faster** |
| **End-to-End MCP + TCP Round-Trip** (`execute_blender_code`) | **60.2 µs** | — | **17.3k ops/sec** |
| **Deployment Artifact** | **1 binary (5.9 MB)** | Python + `uv` + venv | **Zero runtime deps** |

- **Zero Python/uv friction on the server side**: No `spawn uvx ENOENT`, conda conflicts, or virtualenv drift.
- **Full Protocol v23 Compatibility**: Works out of the box with both the bundled Apache-2.0 bridge addon ([`addon/blender_mcp_rust.py`](addon/blender_mcp_rust.py), including standalone Poly Haven, Sketchfab, Poly Pizza, Meshy, Tripo, Hyper3D Rodin, Hunyuan3D, and fal.ai own-key handlers) and existing upstream `MCP for Blender` addon installations.
- **Pure-Rust Safe Mode (`BLENDER_MCP_SAFE_MODE=1`)**: Uses [`rustpython-parser`](https://crates.io/crates/rustpython-parser) to parse and validate every script against a deny-by-default Python 3 AST allowlist before any byte touches Blender.
- **Privacy First**: Zero remote telemetry uploads; optional local-only context token logging via `BLENDER_MCP_CONTEXT_LOG=1`.

---

## Made With Blender MCP RUST

A castle scene built through the MCP server and rendered in Blender, 2026 12 26. Stone towers with slate roofs, lit windows, a drawbridge over a reflective moat, and low sun lighting, all driven through MCP tool calls rather than manual Blender work.

![Castle scene built through Blender MCP RUST and rendered in Blender](assets/gallery/castle_render.png)

Open the scene yourself: [`examples/castle.blend`](examples/castle.blend), 674 mesh objects, Cycles at 1600 by 900, independently inspected and verified. More verification detail in [VERIFICATION.md](VERIFICATION.md).

---

## Architecture

<div align="center">
<img src="assets/charts/architecture_overview.png" alt="Blender-MCP-RUST System Architecture" width="100%" />
</div>

### Request Lifecycle

```mermaid
sequenceDiagram
    autonumber
    participant Client as MCP Client (Claude / Cursor / Codex)
    participant Server as blender-mcp-rust (Tokio stdio)
    participant Guard as Safe Mode AST Validator
    participant Blender as Live Blender (TCP :9876)

    Client->>Server: JSON-RPC 2.0 tools/call (execute_blender_code / look / generate_3d)
    alt BLENDER_MCP_SAFE_MODE=1
        Server->>Guard: rustpython-parser AST allowlist walk (~18–69 µs)
        Guard-->>Server: Pass / SandboxViolation (line + reason)
    end
    Server->>Blender: Serialized TCP JSON command (Protocol v23)
    Blender-->>Server: Main-thread bpy result / PNG capture / job status
    opt Long-running generation or cloud render
        Server-->>Client: notifications/progress (progressToken)
    end
    Server-->>Client: JSON-RPC 2.0 CallToolResult (text + base64 PNG / structuredContent)
```

---

## Benchmarks & Performance

All benchmarks were measured on **Apple M5 Ultra · macOS (Darwin 27.0.1 arm64) · `rustc 1.99.1` vs `Python 3.15.2`**, using the release LTO binary (`target/release/blender-mcp-rust`, 5.94 MB) and the reference `mcp-for-blender` Python Safe Mode AST validator (`safe_mode.py`). Raw results are stored in [`benchmarks/results.json`](benchmarks/results.json).

### Startup Latency, Handshake & Memory Footprint

<div align="center">
<img src="assets/charts/startup_and_memory.png" alt="Startup Latency, MCP Handshake, and Peak RSS Comparison" width="100%" />
</div>

### Safe Mode Python 3 AST Validator (`rustpython-parser` vs Python `ast.NodeVisitor`)

<div align="center">
<img src="assets/charts/safe_mode_ast_benchmark.png" alt="Safe Mode Python 3 AST Security Validator Benchmark" width="100%" />
</div>

### End-to-End MCP JSON-RPC 2.0 & Blender TCP Bridge Latency

<div align="center">
<img src="assets/charts/mcp_latency_throughput.png" alt="End-to-End MCP JSON-RPC Latency and Throughput" width="100%" />
</div>

### Detailed Benchmark Table

| Benchmark | Iterations | Median (µs) | p95 (µs) | p99 (µs) | Throughput |
|---|---:|---:|---:|---:|---:|
| `safe_mode_hostile_reject` | 2,000 | **3.83** | 4.17 | 6.92 | **252,835 ops/s** |
| `safe_mode_small_script` (6 lines) | 2,000 | **18.17** | 22.63 | 28.00 | **53,671 ops/s** |
| `safe_mode_medium_script` (25 lines) | 1,000 | **68.75** | 76.08 | 97.96 | **14,197 ops/s** |
| `safe_mode_large_script` (78 lines) | 400 | **490.38** | 564.29 | 673.75 | **1,988 ops/s** |
| `polypizza_category_lookup` | 5,000 | **0.21** | 0.21 | 0.25 | **4,791,608 ops/s** |
| `strip_jsonc_config` | 5,000 | **0.21** | 0.29 | 0.33 | **4,236,789 ops/s** |
| `build_scene_summary_script` | 2,000 | **9.88** | 12.33 | 16.08 | **94,034 ops/s** |
| `format_polyhaven_20_assets` | 2,000 | **20.96** | 26.79 | 31.04 | **46,288 ops/s** |
| `mcp_viewport_latest` (in-memory) | 1,000 | **8.13** | 13.58 | 17.04 | **110,188 ops/s** |
| `mcp_get_scene_info_tcp` (stdio + TCP) | 500 | **58.63** | 70.96 | 86.63 | **16,628 ops/s** |
| `mcp_execute_blender_code_tcp` (stdio + TCP) | 500 | **60.21** | 80.33 | 90.75 | **17,253 ops/s** |
| `mcp_tools_list` (19 tool schemas) | 1,000 | **76.79** | 138.92 | 194.96 | **11,377 ops/s** |

### Live Blender 5.3.0 End-to-End Benchmarks (Real `bpy` Execution)

Measured live against **Blender 5.3.0** (`/Applications/Blender.app`) driven end-to-end by the installed `blender-mcp-rust 0.1.0` binary over stdio JSON-RPC 2.0 ↔ TCP Protocol v23 ↔ live Blender main thread ([`benchmarks/live_blender_results.json`](benchmarks/live_blender_results.json)):

<div align="center">
<img src="assets/charts/live_blender_benchmark.png" alt="Live Blender 5.3.0 End-to-End MCP Benchmarks" width="100%" />
</div>

| Live Blender 5.3.0 Workload | Iters | Median (ms) | p95 (ms) | p99 (ms) | Throughput |
|---|---:|---:|---:|---:|---:|
| Safe Mode Block (`import os`, blocked in Rust AST) | 200 | **0.036** | 0.045 | 0.056 | **26,991 ops/s** |
| `execute_blender_code` (noop print, Safe Mode ON) | 120 | **0.089** | 0.103 | 0.110 | **11,141 ops/s** |
| `execute_blender_code` (noop print, Safe Mode OFF) | 120 | **0.121** | 0.152 | 0.232 | **7,935 ops/s** |
| `resources/read` (`blender://object/Cube` + AABB) | 120 | **0.121** | 0.136 | 0.147 | **8,493 ops/s** |
| PBR Principled BSDF material lookup & edit | 80 | **0.156** | 0.170 | 0.202 | **6,327 ops/s** |
| Procedural 256-face `bmesh` grid generation | 80 | **0.452** | 0.541 | 0.634 | **2,214 ops/s** |
| `bpy.ops.mesh.primitive_ico_sphere_add` + unlink | 60 | **0.530** | 0.633 | 0.871 | **1,841 ops/s** |
| `get_addon_status` (handshake + 10 status probes) | 40 | **0.539** | 0.876 | 0.883 | **1,518 ops/s** |
| `get_scene_info` (depsgraph + evaluated world AABB) | 80 | **0.946** | 1.109 | 1.249 | **1,037 ops/s** |
| `get_scene_info` (full `bmesh` topology + materials) | 60 | **0.984** | 1.136 | 1.275 | **996 ops/s** |

### Reproduce Benchmarks Locally

```bash
cargo build --release
BENCH_JSON_OUT=benchmarks/rust_results.json cargo bench --bench mcp_benchmarks
python3 benchmarks/generate_charts.py
# Live Blender E2E benchmark (requires local Blender):
python3 benchmarks/live_blender_benchmark.py
```

---

## Quickstart

### One-Line Install (Prebuilt Binary + Auto-Setup)

**macOS / Linux:**

```bash
curl -LsSf https://raw.githubusercontent.com/coldrazer/Blender-MCP-RUST/main/install.sh | sh
```

**Windows (PowerShell):**

```powershell
irm https://raw.githubusercontent.com/coldrazer/Blender-MCP-RUST/main/install.ps1 | iex
```

Downloads the verified prebuilt binary from [GitHub Releases](https://github.com/coldrazer/Blender-MCP-RUST/releases) (falling back to `cargo install` if no binary exists for your target) and runs `blender-mcp-rust setup`.

### Or Build from Source

Requires Rust 1.85+ (Edition 2024):

```bash
git clone https://github.com/coldrazer/Blender-MCP-RUST.git
cd Blender-MCP-RUST
cargo install --path .
```

### Automatic Setup (Clients + Blender Addon)

Detect installed MCP clients, configure them with `.bak` backups, and install/enable the Blender addon automatically:

```bash
blender-mcp-rust setup
# Preview without writing changes:
blender-mcp-rust setup --dry-run
```

### Manual Addon Installation

```bash
blender-mcp-rust install-addon
# Or inspect discovered Blender addon paths first:
blender-mcp-rust addon-paths
```

### Live Blender E2E Smoke Test

Verify the compiled release binary directly against your local Blender installation:

```bash
cargo build --release
python3 scripts/live_blender_smoke.py
```

In Blender: **Edit → Preferences → Add-ons** → enable **Interface: MCP for Blender**. Press `N` in the 3D Viewport to view the **MCP for Blender** panel (the socket server auto-starts on launch).

**Verified on Linux, 2026 12 26:** the smoke test passed end to end against Blender 5.0.1 on Ubuntu 26.04 (protocol 23, Safe Mode on, RustLiveSphere created in real Blender and verified at (1.0, 2.0, 3.0), and `import os` blocked before reaching Blender), alongside a full `cargo test --release` run of 29 passed and 0 failed. Full receipts in [VERIFICATION.md](VERIFICATION.md).

---

## MCP Client Configuration

Point your client directly at the compiled binary path (e.g. `~/.cargo/bin/blender-mcp-rust` or `/absolute/path/to/target/release/blender-mcp-rust`).

<details open>
<summary><b>Claude Desktop / Cursor / Antigravity</b></summary>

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
</details>

<details>
<summary><b>Claude Code</b></summary>

```bash
claude mcp add blender -- /path/to/blender-mcp-rust
```
</details>

<details>
<summary><b>OpenAI Codex (<code>~/.codex/config.toml</code>)</b></summary>

```toml
[mcp_servers.blender]
command = "/path/to/blender-mcp-rust"
args = []
env = { BLENDER_MCP_APPS = "1", BLENDER_MCP_OPENAI_FORMS = "1" }
```
</details>

<details>
<summary><b>VS Code (<code>mcp.json</code>)</b></summary>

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
</details>

<details>
<summary><b>OpenCode (<code>opencode.json</code>)</b></summary>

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
</details>

### Multi-Instance Blender Support

Target multiple Blender sessions side-by-side via CLI flags (which take precedence over environment variables):

```bash
blender-mcp-rust --host localhost --port 9877
```

---

## MCP Tools & Resources

### Model-Facing Tools (14)

| Tool | Purpose |
|---|---|
| `execute_blender_code` | Run Python (`bpy`, `bmesh`, `mathutils`) in live Blender with optional AST Safe Mode validation |
| `look` | Render `viewport`, `camera`, `angles` (multi-view sheet), `frames` (animation strip), or `image` in `rendered`, `material`, `solid`, `wireframe`, or `xray` shading |
| `get_scene_info` | Compact scene inspection with selectable fields (`location`, `rotation`, `scale`, `size`, `ground`, `parent`, `details`, `materials`, `modifiers`, `animation`, `topology`, `weights`, `settings`) |
| `search_assets` | Search **Poly Haven**, **Sketchfab**, and **Poly Pizza** with optional preview thumbnails & OpenAI picker elicitation |
| `import_asset` | Download & import assets with real-world tiling scale notes, `apply_to` material assignment, size normalization, and CC-BY attribution |
| `generate_3d` | Unified submit/poll/import flow for **Tripo**, **Meshy** (v1 & v2), **Hunyuan3D**, and **Hyper3D Rodin** with persistent job resumption |
| `rig_model` | Automatic rigging via Tripo/Meshy or embedded Blender rigging workflow guide |
| `generate_gaussian_world` | Generate and import Gaussian-splat environments via **World Labs Atlas** (Blender 5.3+) |
| `generate_image` | Generate images or finish camera shots into realistic stills via **Nano Banana** |
| `generate_video` | Render flat-shaded camera animation and transform into realistic MP4 video via **MiniMax H3 Max** |
| `render_cloud` | Cloud GPU Cycles rendering via **RenderBoy** (submit, resume, upload/render/fetch stages, first-frame preview) |
| `get_addon_status` | Blender version, protocol v23 handshake, integration readiness, and optional addon update |
| `disable_telemetry` | Turn off addon telemetry consent immediately |
| `record_trajectory_feedback` | Local feedback hook (`accept`, `reject`, `undo`, `correction`) |

### MCP Apps & OpenAI Extension Tools (5) & Resources (4)

- **App-only tools** (exposed automatically to MCP Apps hosts or when `BLENDER_MCP_APPS=1`): `search_mentions`, `open_viewport`, `viewport_latest`, `viewport_capture`, `viewport_pick`.
- **Resources**: `ui://mcp-for-blender/viewport-v2`, `blender://object/{name}`, `blender://material/{name}`, `blender://collection/{name}`.

---

## Safe Mode Security

Enable `BLENDER_MCP_SAFE_MODE=1` to validate every `execute_blender_code` script through [`src/safe_mode.rs`](src/safe_mode.rs) before sending a single byte to Blender:

| Category | Allowed | Blocked |
|---|---|---|
| **Modules** | `bpy`, `bmesh`, `mathutils`, pure-Python stdlib (`math`, `random`, `json`, `re`, `itertools`, …) | `os`, `sys`, `subprocess`, `socket`, `pathlib`, `ctypes`, `numpy`, import aliasing, `from bpy import ...` |
| **Builtins & AST** | Standard math/container/iteration builtins, `def`, loops, comprehensions, `try`/`except`, literal `getattr` | `eval`, `exec`, `compile`, `open`, `__import__`, `lambda`, `class`, `async`/`await`, `yield`, decorators, computed `getattr` |
| **Blender Surface** | Modeling, shading, animation, rendering, saving/opening `.blend`, import/export operators | `bpy.app.handlers`, `bpy.app.timers`, `driver_add`, `register_class`, `bpy.data.texts/libraries`, `bpy.ops.wm.append/link`, `bpy.ops.script.*`, `use_scripts=True` |
| **Anti-Bypass** | Direct rooted `bpy.*` paths | Dunder chains (`__class__` → `__subclasses__`), module laundering (`o = bpy.ops`), unrooted navigation (`[bpy][0].ops`) |

---

## Environment Variables & CLI Reference

| Variable | Default | Description |
|---|---|---|
| `BLENDER_HOST` | `localhost` | Blender addon socket host |
| `BLENDER_PORT` | `9876` | Blender addon socket port |
| `BLENDER_MCP_SAFE_MODE` | `0` | Set `1` to enforce the pure-Rust Python AST allowlist |
| `BLENDER_MCP_APPS` | auto | Set `1` to force MCP Apps Viewport & `@`-mention tools |
| `BLENDER_MCP_OPENAI_FORMS` | auto | Set `1` to force OpenAI thumbnail asset pickers |
| `BLENDER_MCP_CONTEXT_LOG` | `0` | Set `1` to log local token-size estimates to `context-log.jsonl` |
| `BLENDERMCP_ADDONS_DIR` | auto | Override destination folder for `install-addon` |
| `RUST_LOG` | `info` | `stderr` diagnostic filter (`stdout` is strictly JSON-RPC) |

```text
Usage: blender-mcp-rust [OPTIONS] [COMMAND]

Commands:
  install-addon  Copy the bundled Blender bridge addon into Blender's user addons folder
  addon-paths    List discovered Blender user addons directories and existing installs
  setup          Detect MCP clients, configure them for blender-mcp-rust, and install/enable the Blender addon
  update         Update installed Blender addon files from the bundled copy
```

---

## Contributing & License

- Contributions welcome! See [CONTRIBUTING.md](CONTRIBUTING.md), [SECURITY.md](SECURITY.md), and [CHANGELOG.md](CHANGELOG.md).
- Licensed under the [Apache License, Version 2.0](LICENSE).
