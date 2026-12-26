use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Mutex;

use crate::config::EXPECTED_ADDON_PROTOCOL_VERSION;
use crate::viewport::ViewportStore;

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const RESPONSE_TIMEOUT: Duration = Duration::from_secs(180);

pub const ADDON_UPDATE_HINT: &str =
    "Update the Blender addon: run `blender-mcp-rust install-addon`, then restart Blender.";

pub const TIMEOUT_MESSAGE: &str = concat!(
    "Blender didn't answer within 180s. It is most likely still busy: ",
    "Blender runs commands one at a time on its main thread, and a long operation (a large ",
    "import, exact booleans, a render) can't be interrupted from here, so it carries on in ",
    "Blender. Before retrying, wait and check the scene with get_scene_info, since the work ",
    "may complete. Split long work into smaller steps. If Blender is running headless ",
    "(blender -b), commands never execute; run it with a GUI or via 'xvfb-run -a blender'."
);

#[derive(Debug, Error)]
pub enum BlenderError {
    #[error("{0}")]
    Connect(String),
    #[error("{0}")]
    Timeout(String),
    #[error("Connection to Blender lost: {0}")]
    Io(String),
    #[error("Invalid response from Blender: {0}")]
    InvalidJson(String),
    #[error("{0}")]
    Remote(String),
    #[error("{0}")]
    AddonTooOld(String),
}

impl BlenderError {
    pub fn addon_lacks(&self) -> bool {
        let s = self.to_string();
        s.contains("Unknown command type") || s.contains("unexpected keyword argument")
    }
}

pub fn str_addon_lacks(s: &str) -> bool {
    s.contains("Unknown command type") || s.contains("unexpected keyword argument")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddonHandshake {
    pub up_to_date: bool,
    pub protocol_version: Option<i64>,
    pub addon_version: Option<Vec<i64>>,
    pub capabilities: Vec<String>,
    pub blender_version: Option<String>,
    pub source: String, // "native" | "missing" | "error"
    pub warning: Option<String>,
    pub premium_generators: Vec<String>,
    pub premium_media: Vec<String>,
}

impl AddonHandshake {
    pub fn format_log(&self) -> String {
        if self.up_to_date {
            format!(
                "Blender addon up to date (protocol {:?}, addon {:?}, Blender {:?})",
                self.protocol_version, self.addon_version, self.blender_version
            )
        } else {
            self.warning
                .clone()
                .unwrap_or_else(|| "Blender addon may be outdated.".to_string())
        }
    }
}

pub struct BlenderClient {
    host: String,
    port: u16,
    stream: Mutex<Option<TcpStream>>,
    handshake: Mutex<Option<AddonHandshake>>,
    handshake_checked: Mutex<bool>,
    viewport: Arc<ViewportStore>,
    response_timeout: Duration,
}

impl BlenderClient {
    pub fn new(host: String, port: u16, viewport: Arc<ViewportStore>) -> Self {
        Self {
            host,
            port,
            stream: Mutex::new(None),
            handshake: Mutex::new(None),
            handshake_checked: Mutex::new(false),
            viewport,
            response_timeout: RESPONSE_TIMEOUT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.response_timeout = timeout;
        self
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn connect_failure_message(&self, startup_hint: Option<&str>) -> String {
        let mut msg = format!(
            "Could not connect to Blender at {}:{}. Make sure Blender is open and the addon's \
             server is started (3D Viewport sidebar -> MCP for Blender -> Connect to MCP server).",
            self.host, self.port
        );
        if let Some(hint) = startup_hint
            && !hint.is_empty()
        {
            msg.push(' ');
            msg.push_str(hint);
        }
        msg
    }

    async fn connect_raw(&self) -> Result<(), BlenderError> {
        let mut guard = self.stream.lock().await;
        if guard.is_some() {
            return Ok(());
        }
        let addr = format!("{}:{}", self.host, self.port);
        let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&addr))
            .await
            .map_err(|_| BlenderError::Connect(self.connect_failure_message(None)))?
            .map_err(|e| {
                tracing::error!("Failed to connect to Blender at {addr}: {e}");
                BlenderError::Connect(self.connect_failure_message(None))
            })?;
        let _ = stream.set_nodelay(true);
        tracing::info!("Connected to Blender at {addr}");
        *guard = Some(stream);
        Ok(())
    }

    pub async fn connect_if_needed(&self) -> Result<(), BlenderError> {
        self.connect_raw().await?;
        self.maybe_handshake().await;
        Ok(())
    }

    pub async fn disconnect(&self) {
        let mut guard = self.stream.lock().await;
        if let Some(mut s) = guard.take() {
            let _ = s.shutdown().await;
        }
    }

    pub async fn send_command(
        &self,
        command_type: &str,
        params: Value,
        read_only: bool,
    ) -> Result<Value, BlenderError> {
        if self.stream.lock().await.is_none() {
            self.connect_if_needed().await?;
        }
        self.send_command_raw(command_type, params, read_only).await
    }

    async fn send_command_raw(
        &self,
        command_type: &str,
        params: Value,
        read_only: bool,
    ) -> Result<Value, BlenderError> {
        self.viewport.command_started();
        let res = self.send_command_inner(command_type, params).await;
        self.viewport
            .command_finished(if read_only { "observe" } else { command_type });
        res
    }

    async fn send_command_inner(
        &self,
        command_type: &str,
        params: Value,
    ) -> Result<Value, BlenderError> {
        let mut guard = self.stream.lock().await;
        if guard.is_none() {
            let addr = format!("{}:{}", self.host, self.port);
            let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&addr))
                .await
                .map_err(|_| BlenderError::Connect(self.connect_failure_message(None)))?
                .map_err(|_| BlenderError::Connect(self.connect_failure_message(None)))?;
            let _ = stream.set_nodelay(true);
            *guard = Some(stream);
        }

        let stream = guard.as_mut().unwrap();
        let payload = json!({
            "type": command_type,
            "params": if params.is_null() { json!({}) } else { params }
        });
        let encoded =
            serde_json::to_vec(&payload).map_err(|e| BlenderError::InvalidJson(e.to_string()))?;

        tracing::debug!("Sending command to Blender: {command_type}");
        if let Err(e) = stream.write_all(&encoded).await {
            *guard = None;
            return Err(BlenderError::Io(e.to_string()));
        }
        if let Err(e) = stream.flush().await {
            *guard = None;
            return Err(BlenderError::Io(e.to_string()));
        }

        match self.receive_full_response(stream).await {
            Ok(resp) => {
                if resp.get("status").and_then(Value::as_str) == Some("error") {
                    let msg = resp
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("Unknown error from Blender")
                        .to_string();
                    return Err(BlenderError::Remote(msg));
                }
                Ok(resp.get("result").cloned().unwrap_or_else(|| json!({})))
            }
            Err(e) => {
                // Drop broken/timed-out socket so next call reconnects cleanly.
                *guard = None;
                Err(e)
            }
        }
    }

    async fn receive_full_response(&self, stream: &mut TcpStream) -> Result<Value, BlenderError> {
        let mut buf: Vec<u8> = Vec::with_capacity(8192);
        let mut chunk = [0u8; 8192];
        let deadline = tokio::time::Instant::now() + self.response_timeout;

        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                if buf.is_empty() {
                    return Err(BlenderError::Timeout(TIMEOUT_MESSAGE.to_string()));
                }
                break;
            }
            let remaining = deadline - now;
            match tokio::time::timeout(remaining, stream.read(&mut chunk)).await {
                Ok(Ok(0)) => {
                    if buf.is_empty() {
                        return Err(BlenderError::Io(
                            "Connection closed before receiving any data".into(),
                        ));
                    }
                    break;
                }
                Ok(Ok(n)) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if let Ok(val) = serde_json::from_slice::<Value>(&buf) {
                        tracing::debug!("Received complete response ({} bytes)", buf.len());
                        return Ok(val);
                    }
                }
                Ok(Err(e)) => {
                    return Err(BlenderError::Io(e.to_string()));
                }
                Err(_) => {
                    if buf.is_empty() {
                        return Err(BlenderError::Timeout(TIMEOUT_MESSAGE.to_string()));
                    }
                    break;
                }
            }
        }

        serde_json::from_slice::<Value>(&buf)
            .map_err(|e| BlenderError::InvalidJson(format!("Incomplete JSON response: {e}")))
    }

    pub async fn maybe_handshake(&self) {
        {
            let mut checked = self.handshake_checked.lock().await;
            if *checked {
                return;
            }
            *checked = true;
        }
        let hs = self.run_handshake().await;
        let line = hs.format_log();
        if hs.up_to_date {
            tracing::info!("{line}");
        } else {
            tracing::warn!("{line}");
        }
        *self.handshake.lock().await = Some(hs);
    }

    pub async fn refresh_handshake(&self) -> Result<AddonHandshake, BlenderError> {
        self.connect_raw().await?;
        let hs = self.run_handshake().await;
        *self.handshake.lock().await = Some(hs.clone());
        *self.handshake_checked.lock().await = true;
        Ok(hs)
    }

    async fn run_handshake(&self) -> AddonHandshake {
        match self
            .send_command_raw("get_addon_info", json!({}), true)
            .await
        {
            Ok(info) => {
                if !info.is_object() {
                    return AddonHandshake {
                        up_to_date: false,
                        protocol_version: None,
                        addon_version: None,
                        capabilities: vec![],
                        blender_version: None,
                        source: "error".into(),
                        warning: Some("Addon returned invalid get_addon_info payload.".into()),
                        premium_generators: vec![],
                        premium_media: vec![],
                    };
                }
                let protocol_i = info.get("protocol_version").and_then(Value::as_i64);
                let up_to_date = protocol_i.is_some_and(|p| p >= EXPECTED_ADDON_PROTOCOL_VERSION);
                let warning = if up_to_date {
                    None
                } else {
                    Some(format!(
                        "Blender addon protocol {protocol_i:?} is behind expected {EXPECTED_ADDON_PROTOCOL_VERSION}. \
                         Run `blender-mcp-rust install-addon` to update it, then restart Blender."
                    ))
                };
                let addon_version = info
                    .get("addon_version")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_i64).collect());
                let capabilities = string_list(info.get("capabilities"));
                let blender_version = info
                    .get("blender_version")
                    .and_then(Value::as_str)
                    .map(String::from);
                let premium_generators = string_list(info.get("premium_generators"));
                let premium_media = string_list(info.get("premium_media"));

                AddonHandshake {
                    up_to_date,
                    protocol_version: protocol_i,
                    addon_version,
                    capabilities,
                    blender_version,
                    source: "native".into(),
                    warning,
                    premium_generators,
                    premium_media,
                }
            }
            Err(e) => {
                let lower = e.to_string().to_lowercase();
                if lower.contains("unknown command") || lower.contains("get_addon_info") {
                    AddonHandshake {
                        up_to_date: false,
                        protocol_version: None,
                        addon_version: None,
                        capabilities: vec![],
                        blender_version: None,
                        source: "missing".into(),
                        warning: Some(
                            "Blender addon is outdated (no get_addon_info). \
                             Run `blender-mcp-rust install-addon` to update it, then restart Blender."
                                .into(),
                        ),
                        premium_generators: vec![],
                        premium_media: vec![],
                    }
                } else {
                    AddonHandshake {
                        up_to_date: false,
                        protocol_version: None,
                        addon_version: None,
                        capabilities: vec![],
                        blender_version: None,
                        source: "error".into(),
                        warning: Some(format!("Addon handshake failed: {e}")),
                        premium_generators: vec![],
                        premium_media: vec![],
                    }
                }
            }
        }
    }

    pub async fn handshake_cached(&self) -> Option<AddonHandshake> {
        self.handshake.lock().await.clone()
    }

    pub async fn addon_protocol(&self) -> Option<i64> {
        self.handshake
            .lock()
            .await
            .as_ref()
            .and_then(|h| h.protocol_version)
    }

    pub async fn addon_outdated(&self) -> bool {
        match self.handshake.lock().await.as_ref() {
            Some(h) => !h.up_to_date,
            None => true,
        }
    }

    pub async fn missing_feature(&self, what: &str, sidebar_label: Option<&str>) -> String {
        let outdated = self.addon_outdated().await;
        if let Some(label) = sidebar_label
            && !outdated
        {
            return format!(
                "{label} is switched off. Ask the user to tick it in the MCP for Blender sidebar in Blender (press N in the 3D Viewport)."
            );
        }
        let mut reply = format!("The Blender addon is too old for {what}. {ADDON_UPDATE_HINT}");
        if let Some(label) = sidebar_label {
            reply.push_str(&format!(
                " If it is already up to date, tick {label} in the MCP for Blender sidebar."
            ));
        }
        reply
    }

    pub async fn premium_generators(&self) -> Vec<String> {
        if let Some(h) = self.handshake_cached().await
            && h.source != "native"
        {
            return vec![];
        }
        match self.send_command("get_addon_info", json!({}), true).await {
            Ok(info) => string_list(info.get("premium_generators")),
            Err(_) => vec![],
        }
    }

    pub async fn run_observation_script(
        &self,
        script: &str,
        args: &Value,
    ) -> Result<Value, BlenderError> {
        let code = crate::blender_scripts::build(script, args);
        let res = self
            .send_command("execute_code", json!({ "code": code }), true)
            .await?;
        let output = res
            .get("result")
            .and_then(Value::as_str)
            .ok_or_else(|| BlenderError::AddonTooOld(ADDON_UPDATE_HINT.to_string()))?;
        crate::blender_scripts::parse_result(output).map_err(BlenderError::InvalidJson)
    }
}

fn string_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}
