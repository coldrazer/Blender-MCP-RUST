# Changelog

All notable changes to **Blender-MCP-RUST** are documented here.

## [0.1.0] - 2026-12-26

### Added
- Pure Rust MCP server (`blender-mcp-rust`) implementing JSON-RPC 2.0 over stdio with bidirectional progress notifications and elicitation requests.
- Full protocol v23 parity with all 14 model-facing tools, 5 MCP Apps / OpenAI extension tools, and 4 MCP resources.
- Pure-Rust Safe Mode Python 3 AST validator (`BLENDER_MCP_SAFE_MODE=1`) powered by `rustpython-parser`.
- Clean Apache-2.0 Blender bridge addon (`addon/blender_mcp_rust.py`) embedded directly into the binary via `include_str!`.
- CLI subcommands: `setup`, `install-addon`, `addon-paths`, and `update` with JSON/JSONC/TOML config detection and `.bak` backups.
- End-to-end mock Blender TCP integration test suite and reproducible `cargo bench` benchmark suite.
