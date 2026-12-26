use std::env;
use std::path::PathBuf;

pub const DEFAULT_HOST: &str = "localhost";
pub const DEFAULT_PORT: u16 = 9876;
pub const EXPECTED_ADDON_PROTOCOL_VERSION: i64 = 23;
pub const SERVER_NAME: &str = "MCP for Blender";
pub const PACKAGE_VERSION: &str = env!("CARGO_PKG_VERSION");

pub const ENV_BLENDER_HOST: &str = "BLENDER_HOST";
pub const ENV_BLENDER_PORT: &str = "BLENDER_PORT";
pub const ENV_SAFE_MODE: &str = "BLENDER_MCP_SAFE_MODE";
pub const ENV_APPS: &str = "BLENDER_MCP_APPS";
pub const ENV_OPENAI_FORMS: &str = "BLENDER_MCP_OPENAI_FORMS";
pub const ENV_CONTEXT_LOG: &str = "BLENDER_MCP_CONTEXT_LOG";
pub const ENV_ADDONS_DIR: &str = "BLENDERMCP_ADDONS_DIR";
pub const ENV_BLENDER_USER_ADDONS: &str = "BLENDER_USER_ADDONS";

/// Resolve Blender host and port with precedence: CLI flags > environment > defaults.
pub fn resolve_connection(cli_host: Option<&str>, cli_port: Option<u16>) -> (String, u16) {
    let host = cli_host
        .map(|s| s.to_string())
        .or_else(|| env::var(ENV_BLENDER_HOST).ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| DEFAULT_HOST.to_string());

    if let Some(port) = cli_port {
        return (host, port);
    }

    match env::var(ENV_BLENDER_PORT) {
        Ok(raw) if !raw.is_empty() => match raw.trim().parse::<u16>() {
            Ok(port) => (host, port),
            Err(_) => {
                tracing::warn!(
                    "BLENDER_PORT={raw:?} is not a valid port number; falling back to {DEFAULT_PORT}"
                );
                (host, DEFAULT_PORT)
            }
        },
        _ => (host, DEFAULT_PORT),
    }
}

pub fn env_bool(name: &str) -> Option<bool> {
    let val = env::var(name).ok()?;
    match val.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

pub fn safe_mode_enabled() -> bool {
    env_bool(ENV_SAFE_MODE).unwrap_or(false)
}

pub fn context_log_enabled() -> bool {
    env_bool(ENV_CONTEXT_LOG).unwrap_or(false)
}

/// Cross-platform data directory for BlenderMCP (pending jobs, context log, etc.).
pub fn data_dir() -> PathBuf {
    if let Some(base) = dirs::data_dir() {
        base.join("BlenderMCP")
    } else if let Some(home) = dirs::home_dir() {
        home.join(".local").join("share").join("BlenderMCP")
    } else {
        PathBuf::from(".blender_mcp")
    }
}

pub fn pending_generations_path() -> PathBuf {
    data_dir().join("pending-generations.json")
}

pub fn context_log_path() -> PathBuf {
    data_dir().join("context-log.jsonl")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_flags_override_defaults() {
        let (host, port) = resolve_connection(Some("127.0.0.1"), Some(9999));
        assert_eq!(host, "127.0.0.1");
        assert_eq!(port, 9999);
    }
}
