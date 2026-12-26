use regex::Regex;
use serde_json::{Value, json};
use std::env;
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::addon_manager::{
    addon_version_label, blender_config_base, find_existing_addon_installs, install_addon,
    update_installed_addons,
};

const SERVER_NAME: &str = "blender";
const BINARY_MARKER: &str = "blender-mcp-rust";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientKind {
    Json,
    ClaudeCode,
    Codex,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigStyle {
    McpServers,
    Vscode,
    Opencode,
}

#[derive(Debug, Clone)]
pub struct Client {
    pub key: &'static str,
    pub name: &'static str,
    pub kind: ClientKind,
    pub config_path: Option<PathBuf>,
    pub style: ConfigStyle,
    pub restart_hint: String,
    pub cli_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateStatus {
    New,
    Configured,
    Outdated,
    Unreadable,
}

#[derive(Debug, Clone)]
pub struct ClientState {
    pub status: StateStatus,
    pub entry_key: Option<String>,
    pub detail: String,
}

#[derive(Debug)]
pub struct ClientResult {
    pub client: Client,
    pub ok: bool,
    pub message: String,
    pub backup: Option<PathBuf>,
}

fn xdg_config() -> PathBuf {
    env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".config"))
}

fn appdata_dir() -> PathBuf {
    env::var("APPDATA")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("AppData/Roaming"))
}

fn claude_desktop_dir() -> PathBuf {
    if cfg!(target_os = "macos") {
        dirs::home_dir()
            .unwrap_or_default()
            .join("Library/Application Support/Claude")
    } else if cfg!(target_os = "windows") {
        appdata_dir().join("Claude")
    } else {
        xdg_config().join("Claude")
    }
}

fn vscode_user_dir() -> PathBuf {
    if cfg!(target_os = "macos") {
        dirs::home_dir()
            .unwrap_or_default()
            .join("Library/Application Support/Code/User")
    } else if cfg!(target_os = "windows") {
        appdata_dir().join("Code/User")
    } else {
        xdg_config().join("Code/User")
    }
}

fn devin_config() -> Option<PathBuf> {
    let new_dir = if cfg!(target_os = "windows") {
        appdata_dir().join("devin")
    } else {
        xdg_config().join("devin")
    };
    if new_dir.is_dir() {
        return Some(new_dir.join("mcp_config.json"));
    }
    let legacy = dirs::home_dir()?.join(".codeium/windsurf");
    if legacy.is_dir() {
        return Some(legacy.join("mcp_config.json"));
    }
    None
}

fn antigravity_config() -> Option<PathBuf> {
    let gemini = dirs::home_dir()?.join(".gemini");
    if gemini.join("config").is_dir() {
        return Some(gemini.join("config/mcp_config.json"));
    }
    if gemini.join("antigravity").is_dir() {
        return Some(gemini.join("antigravity/mcp_config.json"));
    }
    None
}

fn opencode_config() -> Option<PathBuf> {
    let dir = xdg_config().join("opencode");
    if !dir.is_dir() && which::which("opencode").is_err() {
        return None;
    }
    for name in ["opencode.json", "opencode.jsonc"] {
        if dir.join(name).is_file() {
            return Some(dir.join(name));
        }
    }
    Some(dir.join("opencode.json"))
}

pub fn detect_clients() -> Vec<Client> {
    let quit_hint = if cfg!(target_os = "windows") {
        "quit it from the system tray (right-click -> Quit)"
    } else if cfg!(target_os = "macos") {
        "press Cmd+Q"
    } else {
        "quit it fully"
    };

    let mut clients = Vec::new();

    let claude_dir = claude_desktop_dir();
    if claude_dir.is_dir() {
        clients.push(Client {
            key: "claude-desktop",
            name: "Claude Desktop",
            kind: ClientKind::Json,
            config_path: Some(claude_dir.join("claude_desktop_config.json")),
            style: ConfigStyle::McpServers,
            restart_hint: format!("Fully quit Claude Desktop ({quit_hint}) and reopen it."),
            cli_path: None,
        });
    }

    if let Ok(cli) = which::which("claude") {
        clients.push(Client {
            key: "claude-code",
            name: "Claude Code",
            kind: ClientKind::ClaudeCode,
            config_path: None,
            style: ConfigStyle::McpServers,
            restart_hint: "Start a new Claude Code session.".into(),
            cli_path: Some(cli),
        });
    }

    if let Ok(cli) = which::which("codex") {
        clients.push(Client {
            key: "codex",
            name: "Codex",
            kind: ClientKind::Codex,
            config_path: None,
            style: ConfigStyle::McpServers,
            restart_hint: "Restart Codex.".into(),
            cli_path: Some(cli),
        });
    }

    if let Some(home) = dirs::home_dir()
        && home.join(".cursor").is_dir()
    {
        clients.push(Client {
            key: "cursor",
            name: "Cursor",
            kind: ClientKind::Json,
            config_path: Some(home.join(".cursor/mcp.json")),
            style: ConfigStyle::McpServers,
            restart_hint: "Restart Cursor.".into(),
            cli_path: None,
        });
    }

    let vscode_dir = vscode_user_dir();
    if vscode_dir.is_dir() {
        clients.push(Client {
            key: "vscode",
            name: "VS Code",
            kind: ClientKind::Json,
            config_path: Some(vscode_dir.join("mcp.json")),
            style: ConfigStyle::Vscode,
            restart_hint: "Restart VS Code.".into(),
            cli_path: None,
        });
    }

    if let Some(devin) = devin_config() {
        clients.push(Client {
            key: "devin",
            name: "Devin Desktop (Windsurf)",
            kind: ClientKind::Json,
            config_path: Some(devin),
            style: ConfigStyle::McpServers,
            restart_hint: "Restart Devin Desktop / Windsurf.".into(),
            cli_path: None,
        });
    }

    if let Some(oc) = opencode_config() {
        clients.push(Client {
            key: "opencode",
            name: "OpenCode",
            kind: ClientKind::Json,
            config_path: Some(oc),
            style: ConfigStyle::Opencode,
            restart_hint: "Restart OpenCode.".into(),
            cli_path: None,
        });
    }

    if let Some(agy) = antigravity_config() {
        clients.push(Client {
            key: "antigravity",
            name: "Antigravity",
            kind: ClientKind::Json,
            config_path: Some(agy),
            style: ConfigStyle::McpServers,
            restart_hint: "Restart Antigravity.".into(),
            cli_path: None,
        });
    }

    clients
}

/// Strip `//`, `/* */` comments and trailing commas from JSONC while keeping strings intact.
pub fn strip_jsonc(text: &str) -> String {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut no_comments = String::with_capacity(n);
    let mut i = 0;
    while i < n {
        if bytes[i] == b'"' {
            let start = i;
            i += 1;
            while i < n && bytes[i] != b'"' {
                i += if bytes[i] == b'\\' { 2 } else { 1 };
            }
            if i < n {
                i += 1;
            }
            no_comments.push_str(&text[start..i.min(n)]);
        } else if i + 1 < n && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
        } else if i + 1 < n && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(n);
        } else {
            let ch = text[i..].chars().next().unwrap();
            no_comments.push(ch);
            i += ch.len_utf8();
        }
    }

    let b2 = no_comments.as_bytes();
    let n2 = b2.len();
    let mut out = String::with_capacity(n2);
    let mut j = 0;
    while j < n2 {
        if b2[j] == b'"' {
            let start = j;
            j += 1;
            while j < n2 && b2[j] != b'"' {
                j += if b2[j] == b'\\' { 2 } else { 1 };
            }
            if j < n2 {
                j += 1;
            }
            out.push_str(&no_comments[start..j.min(n2)]);
        } else if b2[j] == b',' {
            let mut k = j + 1;
            while k < n2 && matches!(b2[k], b' ' | b'\t' | b'\r' | b'\n') {
                k += 1;
            }
            if k < n2 && matches!(b2[k], b'}' | b']') {
                j += 1;
                continue;
            }
            out.push(',');
            j += 1;
        } else {
            let ch = no_comments[j..].chars().next().unwrap();
            out.push(ch);
            j += ch.len_utf8();
        }
    }
    out
}

pub fn read_json_config(path: &Path) -> Result<(serde_json::Map<String, Value>, bool), String> {
    if !path.is_file() {
        return Ok((serde_json::Map::new(), false));
    }
    let raw = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let text = raw.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Ok((serde_json::Map::new(), false));
    }
    let (val, had_comments) = match serde_json::from_str::<Value>(text) {
        Ok(v) => (v, false),
        Err(_) => match serde_json::from_str::<Value>(&strip_jsonc(text)) {
            Ok(v) => (v, true),
            Err(e) => {
                return Err(format!(
                    "{} isn't valid JSON ({e}); left it unchanged",
                    path.display()
                ));
            }
        },
    };
    match val {
        Value::Object(map) => Ok((map, had_comments)),
        _ => Err(format!(
            "{} doesn't hold a JSON object; left it unchanged",
            path.display()
        )),
    }
}

fn servers_key(style: &ConfigStyle) -> &'static str {
    match style {
        ConfigStyle::Vscode => "servers",
        ConfigStyle::Opencode => "mcp",
        ConfigStyle::McpServers => "mcpServers",
    }
}

fn server_entry(style: &ConfigStyle, exe_path: &str) -> Value {
    match style {
        ConfigStyle::Vscode => json!({
            "type": "stdio",
            "command": exe_path,
            "args": []
        }),
        ConfigStyle::Opencode => json!({
            "type": "local",
            "command": [exe_path],
            "enabled": true
        }),
        ConfigStyle::McpServers => json!({
            "command": exe_path,
            "args": []
        }),
    }
}

fn entry_text(entry: &Value) -> String {
    let Some(obj) = entry.as_object() else {
        return String::new();
    };
    let mut parts = Vec::new();
    if let Some(cmd) = obj.get("command") {
        if let Some(s) = cmd.as_str() {
            parts.push(s.to_string());
        } else if let Some(arr) = cmd.as_array() {
            for item in arr {
                if let Some(s) = item.as_str() {
                    parts.push(s.to_string());
                }
            }
        }
    }
    if let Some(args) = obj.get("args").and_then(Value::as_array) {
        for a in args {
            if let Some(s) = a.as_str() {
                parts.push(s.to_string());
            }
        }
    }
    parts.join(" ")
}

fn servers_state(servers: &serde_json::Map<String, Value>) -> ClientState {
    let mut old_key = None;
    for (k, entry) in servers {
        let text = entry_text(entry);
        if text.contains(BINARY_MARKER) {
            return ClientState {
                status: StateStatus::Configured,
                entry_key: Some(k.clone()),
                detail: String::new(),
            };
        }
        if (text.contains("mcp-for-blender") || text.contains("blender-mcp")) && old_key.is_none() {
            old_key = Some(k.clone());
        }
    }
    if let Some(ok) = old_key {
        return ClientState {
            status: StateStatus::Outdated,
            entry_key: Some(ok),
            detail: String::new(),
        };
    }
    ClientState {
        status: StateStatus::New,
        entry_key: None,
        detail: String::new(),
    }
}

fn free_key(servers: &serde_json::Map<String, Value>) -> String {
    if !servers.contains_key(SERVER_NAME) {
        return SERVER_NAME.to_string();
    }
    let mut n = 2;
    loop {
        let candidate = format!("{SERVER_NAME}-{n}");
        if !servers.contains_key(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

fn client_state(client: &Client) -> ClientState {
    match client.kind {
        ClientKind::Json => {
            let Some(path) = &client.config_path else {
                return ClientState {
                    status: StateStatus::New,
                    entry_key: None,
                    detail: String::new(),
                };
            };
            match read_json_config(path) {
                Ok((cfg, _)) => match cfg
                    .get(servers_key(&client.style))
                    .and_then(Value::as_object)
                {
                    Some(s) => servers_state(s),
                    None => ClientState {
                        status: StateStatus::New,
                        entry_key: None,
                        detail: String::new(),
                    },
                },
                Err(e) => ClientState {
                    status: StateStatus::Unreadable,
                    entry_key: None,
                    detail: e,
                },
            }
        }
        ClientKind::ClaudeCode => {
            let path = env::var("CLAUDE_CONFIG_DIR")
                .ok()
                .filter(|s| !s.is_empty())
                .map(|d| PathBuf::from(d).join(".claude.json"))
                .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".claude.json"));
            match read_json_config(&path) {
                Ok((cfg, _)) => match cfg.get("mcpServers").and_then(Value::as_object) {
                    Some(s) => servers_state(s),
                    None => ClientState {
                        status: StateStatus::New,
                        entry_key: None,
                        detail: String::new(),
                    },
                },
                Err(e) => ClientState {
                    status: StateStatus::Unreadable,
                    entry_key: None,
                    detail: e,
                },
            }
        }
        ClientKind::Codex => {
            let codex_home = env::var("CODEX_HOME")
                .ok()
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".codex"));
            let cfg_path = codex_home.join("config.toml");
            let Ok(text) = fs::read_to_string(&cfg_path) else {
                return ClientState {
                    status: StateStatus::New,
                    entry_key: None,
                    detail: String::new(),
                };
            };
            let Ok(parsed) = text.parse::<toml::Table>() else {
                return ClientState {
                    status: StateStatus::Unreadable,
                    entry_key: None,
                    detail: "invalid TOML".into(),
                };
            };
            if let Some(mcp_servers) = parsed.get("mcp_servers").and_then(toml::Value::as_table) {
                let mut old_key = None;
                for (name, val) in mcp_servers {
                    let s = val.to_string();
                    if s.contains(BINARY_MARKER) {
                        return ClientState {
                            status: StateStatus::Configured,
                            entry_key: Some(name.clone()),
                            detail: String::new(),
                        };
                    }
                    if (s.contains("mcp-for-blender") || s.contains("blender-mcp"))
                        && old_key.is_none()
                    {
                        old_key = Some(name.clone());
                    }
                }
                if let Some(ok) = old_key {
                    return ClientState {
                        status: StateStatus::Outdated,
                        entry_key: Some(ok),
                        detail: String::new(),
                    };
                }
            }
            ClientState {
                status: StateStatus::New,
                entry_key: None,
                detail: String::new(),
            }
        }
    }
}

fn configure_client(client: &Client, exe_path: &str, state: &ClientState) -> ClientResult {
    match client.kind {
        ClientKind::Json => configure_json_client(client, exe_path, state),
        ClientKind::ClaudeCode => {
            let Some(cli) = &client.cli_path else {
                return ClientResult {
                    client: client.clone(),
                    ok: false,
                    message: "claude CLI not found".into(),
                    backup: None,
                };
            };
            let key = state
                .entry_key
                .clone()
                .unwrap_or_else(|| SERVER_NAME.to_string());
            if state.status == StateStatus::Outdated {
                let _ = Command::new(cli)
                    .args(["mcp", "remove", "--scope", "user", &key])
                    .output();
            }
            let out = Command::new(cli)
                .args(["mcp", "add", "--scope", "user", &key, "--", exe_path])
                .output();
            match out {
                Ok(o) if o.status.success() => ClientResult {
                    client: client.clone(),
                    ok: true,
                    message: format!("Configured \"{key}\" (user scope)"),
                    backup: None,
                },
                Ok(o) => ClientResult {
                    client: client.clone(),
                    ok: false,
                    message: format!(
                        "`claude mcp add` failed: {}",
                        String::from_utf8_lossy(&o.stderr).trim()
                    ),
                    backup: None,
                },
                Err(e) => ClientResult {
                    client: client.clone(),
                    ok: false,
                    message: format!("Couldn't run claude CLI: {e}"),
                    backup: None,
                },
            }
        }
        ClientKind::Codex => {
            let Some(cli) = &client.cli_path else {
                return ClientResult {
                    client: client.clone(),
                    ok: false,
                    message: "codex CLI not found".into(),
                    backup: None,
                };
            };
            let key = state
                .entry_key
                .clone()
                .unwrap_or_else(|| SERVER_NAME.to_string());
            if state.status == StateStatus::Outdated {
                let _ = Command::new(cli).args(["mcp", "remove", &key]).output();
            }
            let out = Command::new(cli)
                .args([
                    "mcp",
                    "add",
                    &key,
                    "--env",
                    "BLENDER_MCP_APPS=1",
                    "--env",
                    "BLENDER_MCP_OPENAI_FORMS=1",
                    "--",
                    exe_path,
                ])
                .output();
            match out {
                Ok(o) if o.status.success() => ClientResult {
                    client: client.clone(),
                    ok: true,
                    message: format!("Configured \"{key}\" (~/.codex/config.toml)"),
                    backup: None,
                },
                Ok(o) => ClientResult {
                    client: client.clone(),
                    ok: false,
                    message: format!(
                        "`codex mcp add` failed: {}",
                        String::from_utf8_lossy(&o.stderr).trim()
                    ),
                    backup: None,
                },
                Err(e) => ClientResult {
                    client: client.clone(),
                    ok: false,
                    message: format!("Couldn't run codex CLI: {e}"),
                    backup: None,
                },
            }
        }
    }
}

fn configure_json_client(client: &Client, exe_path: &str, state: &ClientState) -> ClientResult {
    let Some(path) = &client.config_path else {
        return ClientResult {
            client: client.clone(),
            ok: false,
            message: "No config path".into(),
            backup: None,
        };
    };
    let (mut cfg, had_comments) = match read_json_config(path) {
        Ok(v) => v,
        Err(e) => {
            return ClientResult {
                client: client.clone(),
                ok: false,
                message: e,
                backup: None,
            };
        }
    };

    let skey = servers_key(&client.style);
    if !cfg.contains_key(skey) {
        cfg.insert(skey.into(), json!({}));
    }
    let Some(servers) = cfg.get_mut(skey).and_then(Value::as_object_mut) else {
        return ClientResult {
            client: client.clone(),
            ok: false,
            message: format!("\"{skey}\" in {} isn't an object", path.display()),
            backup: None,
        };
    };

    let key = if state.status == StateStatus::Outdated {
        state
            .entry_key
            .clone()
            .unwrap_or_else(|| SERVER_NAME.to_string())
    } else {
        free_key(servers)
    };
    let mut entry = server_entry(&client.style, exe_path);
    if state.status == StateStatus::Outdated
        && let Some(prev) = servers.get(&key).and_then(Value::as_object)
        && let Some(new_obj) = entry.as_object_mut()
    {
        for (k, v) in prev {
            new_obj.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }
    servers.insert(key.clone(), entry);
    if client.style == ConfigStyle::Opencode && !cfg.contains_key("$schema") {
        cfg.insert("$schema".into(), json!("https://opencode.ai/config.json"));
    }

    let mut backup = None;
    if let Some(parent) = path.parent()
        && let Err(e) = fs::create_dir_all(parent)
    {
        return ClientResult {
            client: client.clone(),
            ok: false,
            message: format!("Couldn't create {}: {e}", parent.display()),
            backup: None,
        };
    }
    if path.is_file() {
        let mut bak = path.as_os_str().to_os_string();
        bak.push(".bak");
        let bak_path = PathBuf::from(bak);
        if fs::copy(path, &bak_path).is_ok() {
            backup = Some(bak_path);
        }
    }
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp_path = PathBuf::from(tmp);
    let body = format!(
        "{}\n",
        serde_json::to_string_pretty(&Value::Object(cfg)).unwrap_or_default()
    );
    if let Err(e) = fs::write(&tmp_path, body).and_then(|_| fs::rename(&tmp_path, path)) {
        return ClientResult {
            client: client.clone(),
            ok: false,
            message: format!("Couldn't write {}: {e}", path.display()),
            backup,
        };
    }

    let verb = if state.status == StateStatus::Outdated {
        "Updated"
    } else {
        "Added"
    };
    let mut msg = format!("{verb} \"{key}\" in {}", path.display());
    if had_comments {
        msg.push_str(" (comments removed; original saved to .bak)");
    }
    ClientResult {
        client: client.clone(),
        ok: true,
        message: msg,
        backup,
    }
}

const ENABLE_SCRIPT: &str = r#"
import json, sys, addon_utils, bpy
module = sys.argv[sys.argv.index("--") + 1]
names = {"MCP for Blender", "Blender MCP"}
result = {"already": [], "enabled": False, "error": None}
try:
    enabled = {a.module for a in bpy.context.preferences.addons}
    for mod in addon_utils.modules(refresh=True):
        if mod.__name__ in enabled and addon_utils.module_bl_info(mod).get("name") in names:
            result["already"].append(mod.__name__)
    if not result["already"]:
        result["enabled"] = addon_utils.enable(module, default_set=True) is not None
        if result["enabled"]:
            bpy.ops.wm.save_userpref()
        else:
            result["error"] = "Blender couldn't load " + module
except Exception as e:
    result["error"] = str(e)
print("MCPFB_RESULT " + json.dumps(result))
"#;

fn find_blender_executables() -> Vec<PathBuf> {
    let mut found = Vec::new();
    if let Ok(p) = which::which("blender") {
        found.push(p);
    }
    if cfg!(target_os = "macos") {
        for base in [
            PathBuf::from("/Applications"),
            dirs::home_dir().unwrap_or_default().join("Applications"),
        ] {
            if let Ok(entries) = fs::read_dir(base) {
                for e in entries.flatten() {
                    let p = e.path();
                    if p.file_name()
                        .and_then(|s| s.to_str())
                        .is_some_and(|n| n.starts_with("Blender") && n.ends_with(".app"))
                    {
                        let bin = p.join("Contents/MacOS/Blender");
                        if bin.is_file() {
                            found.push(bin);
                        }
                    }
                }
            }
        }
    } else if cfg!(target_os = "linux") {
        for p in [
            "/snap/bin/blender",
            "/usr/bin/blender",
            "/usr/local/bin/blender",
        ] {
            let pb = PathBuf::from(p);
            if pb.is_file() {
                found.push(pb);
            }
        }
    }
    found
}

fn blender_version(exe: &Path) -> Option<(u32, u32)> {
    let out = Command::new(exe).arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let re = Regex::new(r"Blender\s+(\d+)\.(\d+)").ok()?;
    let cap = re.captures(&text)?;
    Some((cap[1].parse().ok()?, cap[2].parse().ok()?))
}

fn blender_is_running() -> bool {
    if cfg!(target_os = "windows") {
        Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq blender.exe", "/NH"])
            .output()
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .to_ascii_lowercase()
                    .contains("blender.exe")
            })
            .unwrap_or(false)
    } else {
        Command::new("pgrep")
            .args(["-xi", "blender"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
}

fn enable_addon_headless(exe: &Path, module: &str) -> Result<String, String> {
    let out = Command::new(exe)
        .args(["--background", "--python-expr", ENABLE_SCRIPT, "--", module])
        .env("BLENDERMCP_NO_UPDATE_CHECK", "1")
        .output()
        .map_err(|e| format!("Couldn't run Blender: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in stdout.lines() {
        if let Some(rest) = line.strip_prefix("MCPFB_RESULT ")
            && let Ok(val) = serde_json::from_str::<Value>(rest)
        {
            if val
                .get("already")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty())
            {
                return Ok("Addon was already enabled in Blender".into());
            }
            if val.get("enabled").and_then(Value::as_bool) == Some(true) {
                return Ok("Enabled the addon in Blender".into());
            }
            return Err(val
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Blender didn't enable the addon")
                .to_string());
        }
    }
    Err("Blender exited without reporting a result".into())
}

pub fn run_setup(dry_run: bool, assume_yes: bool, skip_addon: bool) -> i32 {
    println!(
        "Blender-MCP-RUST setup{}",
        if dry_run {
            " (dry run: nothing will be changed)"
        } else {
            ""
        }
    );
    println!();

    let exe_path = match env::current_exe() {
        Ok(p) => p.to_string_lossy().to_string(),
        Err(e) => {
            eprintln!("Couldn't determine current executable path: {e}");
            return 1;
        }
    };

    let clients = detect_clients();
    let states: Vec<(Client, ClientState)> = clients
        .into_iter()
        .map(|c| {
            let st = client_state(&c);
            (c, st)
        })
        .collect();

    if states.is_empty() {
        println!(
            "No MCP clients found (Claude Desktop, Claude Code, Codex, Cursor, VS Code, Devin/Windsurf, OpenCode, Antigravity)."
        );
    } else {
        println!("Found:");
        let width = states.iter().map(|(c, _)| c.name.len()).max().unwrap_or(0);
        for (c, s) in &states {
            let label = match s.status {
                StateStatus::New => "will add",
                StateStatus::Outdated => "will switch to blender-mcp-rust",
                StateStatus::Configured => "already set up",
                StateStatus::Unreadable => "config isn't valid JSON, skipping",
            };
            println!("  {:width$}  {label}", c.name);
        }
        println!();
    }

    let actionable: Vec<(Client, ClientState)> = states
        .into_iter()
        .filter(|(_, s)| matches!(s.status, StateStatus::New | StateStatus::Outdated))
        .collect();

    let interactive = !assume_yes && io::stdin().is_terminal();
    let chosen: Vec<(Client, ClientState)> = if !actionable.is_empty() && interactive {
        for (i, (c, s)) in actionable.iter().enumerate() {
            let suffix = if s.status == StateStatus::Outdated {
                "  (update)"
            } else {
                ""
            };
            println!("  {}. {}{suffix}", i + 1, c.name);
        }
        print!("Configure which? [Enter = all, numbers like 1 3, n = none]: ");
        let _ = io::stdout().flush();
        let mut input = String::new();
        let _ = io::stdin().read_line(&mut input);
        let ans = input.trim().to_ascii_lowercase();
        if matches!(ans.as_str(), "" | "a" | "all" | "y" | "yes") {
            actionable
        } else if matches!(ans.as_str(), "n" | "no" | "none") {
            vec![]
        } else {
            let idxs: Vec<usize> = ans
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter_map(|t| t.parse::<usize>().ok())
                .filter(|&n| n >= 1 && n <= actionable.len())
                .map(|n| n - 1)
                .collect();
            actionable
                .into_iter()
                .enumerate()
                .filter(|(i, _)| idxs.contains(i))
                .map(|(_, pair)| pair)
                .collect()
        }
    } else {
        actionable
    };

    let mut results = Vec::new();
    for (client, state) in &chosen {
        if dry_run {
            println!("  {}: would configure with {exe_path}", client.name);
            continue;
        }
        let res = configure_client(client, &exe_path, state);
        println!(
            "  {} {}: {}",
            if res.ok { "✓" } else { "✗" },
            res.client.name,
            res.message
        );
        results.push(res);
    }

    let mut addon_ok = true;
    if !skip_addon {
        println!("\nBlender addon:");
        let blenders = find_blender_executables();
        let newest = blenders
            .iter()
            .filter_map(|p| blender_version(p).map(|v| (v, p.clone())))
            .max_by_key(|(v, _)| *v);
        let target_dir = if let (Some((ver, _)), Some(base)) = (&newest, blender_config_base())
            && env::var("BLENDERMCP_ADDONS_DIR").is_err()
        {
            let vdir = base.join(format!("{}.{}", ver.0, ver.1));
            let cands = vec![
                vdir.join("scripts/addons"),
                vdir.join("extensions/user_default"),
            ];
            let existing = find_existing_addon_installs(Some(&cands));
            existing
                .first()
                .and_then(|p| p.parent().map(Path::to_path_buf))
                .or_else(|| Some(cands[0].clone()))
        } else {
            None
        };

        if dry_run {
            println!(
                "  would install addon into {}",
                target_dir
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "the newest Blender addons folder".into())
            );
        } else {
            let res = install_addon(target_dir.as_deref());
            println!("  {}", res.message);
            addon_ok = res.success;
            if res.success
                && let (Some((_, exe)), Some(tpath)) = (newest, res.target_path)
            {
                if blender_is_running() {
                    println!(
                        "  Blender is open, so enable 'Interface: MCP for Blender' manually or restart Blender."
                    );
                } else {
                    let module = tpath
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("blender_mcp");
                    match enable_addon_headless(&exe, module) {
                        Ok(msg) => println!("  {msg}"),
                        Err(e) => println!("  {e}"),
                    }
                }
            }
        }
    }

    if dry_run {
        return 0;
    }

    let backups: Vec<&PathBuf> = results.iter().filter_map(|r| r.backup.as_ref()).collect();
    if !backups.is_empty() {
        println!("\nBackups of changed files:");
        for b in backups {
            println!("  {}", b.display());
        }
    }

    println!("\nNext:");
    for r in &results {
        if r.ok {
            println!("  • {}", r.client.restart_hint);
        }
    }
    println!(
        "  • Open Blender. The addon starts its server on launch (N-panel -> MCP for Blender)."
    );

    if results.iter().any(|r| !r.ok) || !addon_ok {
        1
    } else {
        0
    }
}

pub fn run_update(dry_run: bool) -> i32 {
    println!(
        "Blender-MCP-RUST addon update{}",
        if dry_run { " (dry run)" } else { "" }
    );
    let results = update_installed_addons(None, dry_run);
    if results.is_empty() {
        println!(
            "  Addon is not installed yet. Run `blender-mcp-rust setup` or `blender-mcp-rust install-addon`."
        );
        return 0;
    }
    let verb = if dry_run { "would update" } else { "updated" };
    let mut any_failed = false;
    for r in &results {
        match r.action.as_str() {
            "updated" => println!(
                "  ✓ {verb} {} (was {})",
                r.path.display(),
                addon_version_label(r.installed)
            ),
            "current" => println!("  {}: already up to date", r.path.display()),
            "newer" => println!(
                "  {}: {} is newer than bundled copy, left alone",
                r.path.display(),
                addon_version_label(r.installed)
            ),
            _ => {
                any_failed = true;
                println!("  ✗ {}: {}", r.path.display(), r.detail);
            }
        }
    }
    if any_failed { 1 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_jsonc_comments_and_trailing_commas() {
        let input = r#"{
            // line comment
            "mcpServers": {
                "other": { "command": "echo", "args": ["[a,]"] }, /* block comment */
            },
        }"#;
        let stripped = strip_jsonc(input);
        let parsed: Value = serde_json::from_str(&stripped).expect("valid json after strip");
        assert_eq!(parsed["mcpServers"]["other"]["args"][0], "[a,]");
    }
}
