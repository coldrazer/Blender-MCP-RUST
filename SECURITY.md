# Security Policy

## Scope & Threat Model

By design, `execute_blender_code` executes arbitrary Python inside the connected Blender process. The Blender socket server (`localhost:9876` by default) has no built-in authentication or encryption:

- Keep the Blender socket bound to `localhost` unless you are on a trusted network; prefer an SSH tunnel over exposing port `9876` remotely.
- Enable **Safe Mode** (`BLENDER_MCP_SAFE_MODE=1`) to enforce the pure-Rust Python 3 AST allowlist (`src/safe_mode.rs`) before scripts are sent to Blender, mitigating prompt-injection attacks from untrusted asset metadata.

## Reporting a Vulnerability

If you discover a Safe Mode bypass or security issue, please open a private security advisory on GitHub rather than a public issue, and include a minimal reproduction snippet.
