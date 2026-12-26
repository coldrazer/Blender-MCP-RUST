# Changelog

All notable changes to **Blender-MCP-RUST** are documented here.

## [0.1.0] - 2026-12-26

### Added
- Pure Rust MCP server (`blender-mcp-rust`) implementing JSON-RPC 2.0 over stdio with bidirectional progress notifications and OpenAI asset picker elicitation.
- Full protocol v23 parity with all 14 model-facing tools, 5 MCP Apps / OpenAI extension tools, and 4 MCP resources.
- Pure-Rust Safe Mode Python 3 AST validator (`BLENDER_MCP_SAFE_MODE=1`) powered by `rustpython-parser` with adversarial security test suite (`tests/security_safe_mode_tests.rs`).
- Standalone Apache-2.0 Blender bridge addon (`addon/blender_mcp_rust.py`, embedded into binary) supporting core `bpy`, offscreen screenshots, raycast picking, Poly Haven, Sketchfab, Poly Pizza, Meshy, Tripo, Hyper3D Rodin, Hunyuan3D local API, and fal.ai Nano Banana / MiniMax H3 own-key workflows.
- Cross-platform GitHub Release workflow (`.github/workflows/release.yml`) and one-line installers (`install.sh` / `install.ps1`).
- CLI subcommands: `setup`, `install-addon`, `addon-paths`, and `update` with JSON/JSONC/TOML config detection and `.bak` backups.
- End-to-end mock Blender TCP tests, live Blender E2E smoke test (`scripts/live_blender_smoke.py`), and reproducible `cargo bench` benchmark suite with charts.
