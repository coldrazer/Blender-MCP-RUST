# Contributing to Blender-MCP-RUST

Contributions, bug reports, and feature ideas are welcome!

## Development Setup

```bash
git clone https://github.com/coldrazer/Blender-MCP-RUST.git
cd Blender-MCP-RUST
cargo test
```

## Quality Checks

Before opening a pull request, please verify:

```bash
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
python3 -B -c "import py_compile; py_compile.compile('addon/blender_mcp_rust.py', doraise=True)"
```

## Architecture Principles

- **Pure Rust server**: Keep the MCP server zero-Python and self-contained with minimal native dependencies.
- **Protocol v23 compatibility**: Preserve wire compatibility with both the bundled `addon/blender_mcp_rust.py` and upstream `MCP for Blender` addons.
- **Stdout hygiene**: All logging must go to `stderr` (`tracing_subscriber` writes to `std::io::stderr`); `stdout` is strictly reserved for newline-delimited JSON-RPC 2.0 frames.
- **Safe Mode defense in depth**: Any changes to `src/safe_mode.rs` must keep the AST allowlist deny-by-default and include negative security tests.
