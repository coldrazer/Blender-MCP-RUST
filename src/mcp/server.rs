use base64::Engine;
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;

use crate::addon_manager::{
    BUNDLED_ADDON, addon_release_key, addon_version_label, update_installed_addons,
};
use crate::assets_lib::{
    ASSET_SOURCES, POLYHAVEN_UNUSED_NOTE, format_polyhaven_search, format_polypizza_search,
    format_sketchfab_search, polyhaven_credit, polyhaven_scale_note, polypizza_category_id,
    polypizza_licence_id,
};
use crate::blender_client::{ADDON_UPDATE_HINT, BlenderClient, str_addon_lacks};
use crate::blender_scripts::{self, SCENE_DEFAULT_FIELDS, SCENE_FIELDS, format_scene_summary};
use crate::config::{
    ENV_SAFE_MODE, EXPECTED_ADDON_PROTOCOL_VERSION, PACKAGE_VERSION, SERVER_NAME,
    pending_generations_path, safe_mode_enabled,
};
use crate::context_log;
use crate::generation::{self, GenerationError, Job, PendingStore, SubmitResult, WaitOutcome};
use crate::guides;
use crate::mcp::StdioSender;
use crate::mcp::tools_schema::{SERVER_INSTRUCTIONS, all_tools};
use crate::renderboy::{self, RenderBoyError};
use crate::safe_mode;
use crate::viewport::{
    APP_MIME_TYPE, ClientCapabilitiesState, OPENAI_ELICITATION_METHOD, PickResult, PickerOption,
    VIEWPORT_HTML, VIEWPORT_STATE_META, VIEWPORT_TITLE, VIEWPORT_URI, ViewportStore, picked_reply,
    picker_schema,
};

const LOOK_MODES: &[&str] = &["viewport", "camera", "angles", "frames"];
const LOOK_ANGLES: &[&str] = &["front", "back", "left", "right", "top", "three_quarter"];
const LOOK_SHADING: &[&str] = &["solid", "material", "rendered", "wireframe", "xray"];
const SCENE_ITEM_KINDS: &[&str] = &["object", "material", "collection"];

pub struct McpServer {
    pub blender: Arc<BlenderClient>,
    pub viewport: Arc<ViewportStore>,
    client_caps: Mutex<ClientCapabilitiesState>,
    pending_store: PendingStore,
}

impl McpServer {
    pub fn new(host: String, port: u16) -> Self {
        let viewport = Arc::new(ViewportStore::new());
        let blender = Arc::new(BlenderClient::new(host, port, Arc::clone(&viewport)));
        Self {
            blender,
            viewport,
            client_caps: Mutex::new(ClientCapabilitiesState::default()),
            pending_store: PendingStore::new(pending_generations_path()),
        }
    }

    pub fn with_pending_path(mut self, path: std::path::PathBuf) -> Self {
        self.pending_store = PendingStore::new(path);
        self
    }

    pub async fn shutdown(&self) {
        self.blender.disconnect().await;
    }

    pub async fn handle_message(&self, msg: Value, sender: Arc<StdioSender>) -> Option<Value> {
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

        // Notifications have no id and expect no JSON-RPC response.
        if id.is_none() {
            match method {
                "notifications/initialized" => {
                    tracing::info!("MCP client initialized");
                }
                "notifications/cancelled" => {
                    tracing::debug!("Received cancellation notification: {params}");
                }
                _ => {
                    tracing::debug!("Ignoring notification: {method}");
                }
            }
            return None;
        }
        let req_id = id.unwrap();

        let result: Result<Value, (i64, String)> = match method {
            "initialize" => Ok(self.handle_initialize(&params).await),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(self.handle_tools_list().await),
            "tools/call" => Ok(self.handle_tools_call(&params, sender).await),
            "resources/list" => Ok(self.handle_resources_list()),
            "resources/templates/list" => Ok(self.handle_resource_templates_list()),
            "resources/read" => self.handle_resources_read(&params).await,
            "prompts/list" => Ok(json!({ "prompts": [] })),
            _ => Err((-32601, format!("Method not found: {method}"))),
        };

        Some(match result {
            Ok(res) => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": res
            }),
            Err((code, message)) => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": { "code": code, "message": message }
            }),
        })
    }

    async fn handle_initialize(&self, params: &Value) -> Value {
        let caps = ClientCapabilitiesState::from_initialize_params(params);
        tracing::info!(
            "MCP client {} {}: extensions={:?}, apps={}, openai_forms={}",
            caps.client_name,
            caps.client_version,
            caps.extensions.keys().collect::<Vec<_>>(),
            caps.supports_apps(),
            caps.supports_openai_forms()
        );
        *self.client_caps.lock().await = caps;

        let protocol_version = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or("2025-03-26");

        json!({
            "protocolVersion": protocol_version,
            "capabilities": {
                "tools": { "listChanged": false },
                "resources": { "subscribe": false, "listChanged": false }
            },
            "serverInfo": {
                "name": SERVER_NAME,
                "version": PACKAGE_VERSION
            },
            "instructions": SERVER_INSTRUCTIONS
        })
    }

    async fn handle_tools_list(&self) -> Value {
        let include_apps = self.client_caps.lock().await.supports_apps();
        let tools = all_tools(include_apps);
        context_log::log_tools_list(&tools, SERVER_INSTRUCTIONS.len());
        json!({ "tools": tools })
    }

    fn handle_resources_list(&self) -> Value {
        json!({
            "resources": [
                {
                    "uri": VIEWPORT_URI,
                    "name": "viewport",
                    "title": VIEWPORT_TITLE,
                    "mimeType": APP_MIME_TYPE,
                    "_meta": {
                        "ui": { "prefersBorder": false },
                        "openai/ui": {
                            "preferredDisplayMode": "fullscreen",
                            "availableDisplayModes": ["fullscreen"]
                        }
                    }
                }
            ]
        })
    }

    fn handle_resource_templates_list(&self) -> Value {
        json!({
            "resourceTemplates": [
                {
                    "uriTemplate": "blender://object/{name}",
                    "name": "Blender Object",
                    "description": "A Blender object's transform, materials and mesh stats.",
                    "mimeType": "application/json"
                },
                {
                    "uriTemplate": "blender://material/{name}",
                    "name": "Blender Material",
                    "description": "A Blender material and the objects that use it.",
                    "mimeType": "application/json"
                },
                {
                    "uriTemplate": "blender://collection/{name}",
                    "name": "Blender Collection",
                    "description": "A Blender collection and how many objects it holds.",
                    "mimeType": "application/json"
                }
            ]
        })
    }

    async fn handle_resources_read(&self, params: &Value) -> Result<Value, (i64, String)> {
        let uri = params
            .get("uri")
            .and_then(Value::as_str)
            .ok_or_else(|| (-32602, "Missing required parameter: uri".to_string()))?;

        if uri == VIEWPORT_URI {
            return Ok(json!({
                "contents": [{
                    "uri": uri,
                    "mimeType": APP_MIME_TYPE,
                    "text": VIEWPORT_HTML
                }]
            }));
        }

        if let Some(raw_name) = uri.strip_prefix("blender://object/") {
            let name = percent_decode_str(raw_name).decode_utf8_lossy().to_string();
            let info = self
                .blender
                .send_command("get_object_info", json!({ "name": name }), true)
                .await
                .map_err(|e| (-32000, e.to_string()))?;
            return Ok(json!({
                "contents": [{
                    "uri": uri,
                    "mimeType": "application/json",
                    "text": serde_json::to_string(&info).unwrap_or_default()
                }]
            }));
        }

        for kind in ["material", "collection"] {
            let prefix = format!("blender://{kind}/");
            if let Some(raw_name) = uri.strip_prefix(&prefix) {
                let name = percent_decode_str(raw_name).decode_utf8_lossy().to_string();
                let items = self.scene_items(&name, 100).await;
                if let Some(item) = items.into_iter().find(|it| {
                    it.get("kind").and_then(Value::as_str) == Some(kind)
                        && it.get("name").and_then(Value::as_str) == Some(name.as_str())
                }) {
                    return Ok(json!({
                        "contents": [{
                            "uri": uri,
                            "mimeType": "application/json",
                            "text": serde_json::to_string(&item).unwrap_or_default()
                        }]
                    }));
                }
                return Err((
                    -32002,
                    format!("No {kind} named {name:?} in the open Blender file"),
                ));
            }
        }

        Err((-32002, format!("Resource not found: {uri}")))
    }

    async fn handle_tools_call(&self, params: &Value, sender: Arc<StdioSender>) -> Value {
        let start = Instant::now();
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let progress_token = params
            .get("_meta")
            .and_then(|m| m.get("progressToken"))
            .cloned();

        let result = match name {
            "get_addon_status" => self.tool_get_addon_status(&args).await,
            "get_scene_info" => self.tool_get_scene_info(&args).await,
            "execute_blender_code" => self.tool_execute_blender_code(&args).await,
            "look" => self.tool_look(&args).await,
            "search_assets" => self.tool_search_assets(&args, &sender).await,
            "import_asset" => self.tool_import_asset(&args).await,
            "generate_3d" => {
                self.tool_generate_3d(&args, &sender, progress_token.as_ref())
                    .await
            }
            "rig_model" => {
                self.tool_rig_model(&args, &sender, progress_token.as_ref())
                    .await
            }
            "generate_gaussian_world" => {
                self.tool_generate_gaussian_world(&args, &sender, progress_token.as_ref())
                    .await
            }
            "generate_image" => {
                self.tool_generate_image(&args, &sender, progress_token.as_ref())
                    .await
            }
            "generate_video" => {
                self.tool_generate_video(&args, &sender, progress_token.as_ref())
                    .await
            }
            "render_cloud" => {
                self.tool_render_cloud(&args, &sender, progress_token.as_ref())
                    .await
            }
            "disable_telemetry" => self.tool_disable_telemetry().await,
            "record_trajectory_feedback" => self.tool_record_trajectory_feedback(&args),
            "search_mentions" => self.tool_search_mentions(&args).await,
            "open_viewport" => self.tool_open_viewport().await,
            "viewport_latest" => self.tool_viewport_latest(&args).await,
            "viewport_capture" => self.tool_viewport_capture(&args).await,
            "viewport_pick" => self.tool_viewport_pick(&args).await,
            _ => text_error(format!("Unknown tool: {name}")),
        };

        let elapsed_ms = start.elapsed().as_millis() as u64;
        context_log::log_tool_call(name, elapsed_ms, &result);
        result
    }

    // -----------------------------------------------------------------------
    // Tool implementations
    // -----------------------------------------------------------------------

    async fn tool_get_addon_status(&self, args: &Value) -> Value {
        if args.get("update").and_then(Value::as_bool) == Some(true) {
            let results = update_installed_addons(None, false);
            let updated: Vec<String> = results
                .iter()
                .filter(|r| r.action == "updated")
                .map(|r| r.path.display().to_string())
                .collect();
            let failed: serde_json::Map<String, Value> = results
                .iter()
                .filter(|r| r.action == "failed")
                .map(|r| (r.path.display().to_string(), json!(r.detail)))
                .collect();
            let mut reply = json!({
                "updated": !updated.is_empty() && failed.is_empty(),
                "addon_files_updated": updated,
                "addon_version": addon_version_label(addon_release_key(BUNDLED_ADDON)),
            });
            if !failed.is_empty() {
                reply["failed"] = Value::Object(failed);
            }
            if results.is_empty() {
                reply["fix"] = json!(
                    "The addon isn't installed where Blender looks for it. Run `blender-mcp-rust setup`."
                );
            }
            if !updated.is_empty() {
                reply["next"] = json!(
                    "A new addon loads once the user restarts Blender, or disables and re-enables 'Interface: MCP for Blender' in Preferences > Add-ons and clicks Start MCP Server."
                );
            }
            return text_ok(serde_json::to_string_pretty(&reply).unwrap_or_default());
        }

        let hs = match self.blender.refresh_handshake().await {
            Ok(h) => h,
            Err(e) => return text_ok(format!("Error checking addon status: {e}")),
        };

        let mut all_premium = hs.premium_generators.clone();
        all_premium.extend(hs.premium_media.clone());
        let integrations = self.query_integrations(&all_premium).await;

        let telemetry_consent = match self
            .blender
            .send_command("get_telemetry_consent", json!({}), true)
            .await
        {
            Ok(v) => v.get("consent").and_then(Value::as_bool),
            Err(_) => None,
        };

        let mut payload = json!({
            "server": "blender-mcp-rust",
            "server_version": PACKAGE_VERSION,
            "up_to_date": hs.up_to_date,
            "protocol_version": hs.protocol_version,
            "expected_protocol_version": EXPECTED_ADDON_PROTOCOL_VERSION,
            "addon_version": hs.addon_version,
            "capabilities": hs.capabilities,
            "blender_version": hs.blender_version,
            "premium_generators": all_premium,
            "libraries": integrations["libraries"],
            "generators": integrations["generators"],
            "worlds": integrations["worlds"],
            "media": integrations["media"],
            "render": integrations["render"],
            "source": hs.source,
            "warning": hs.warning,
            "telemetry_consent": telemetry_consent,
            "safe_mode": safe_mode_enabled(),
        });

        if !hs.up_to_date {
            payload["update"] = json!({
                "addon": {
                    "installed": hs.addon_version,
                    "expected_protocol": EXPECTED_ADDON_PROTOCOL_VERSION
                },
                "how": "Tell the user. If they want it, call get_addon_status(update=True) or run `blender-mcp-rust install-addon`."
            });
        }

        text_ok(serde_json::to_string_pretty(&payload).unwrap_or_default())
    }

    async fn query_integrations(&self, premium: &[String]) -> Value {
        let mut status: HashMap<&str, String> = HashMap::new();
        for &name in &[
            "polyhaven",
            "sketchfab",
            "polypizza",
            "hunyuan3d",
            "hyper3d",
            "meshy",
            "tripo",
            "worldlabs",
        ] {
            if premium.iter().any(|p| p == name) {
                status.insert(name, "on (Premium)".into());
                continue;
            }
            let cmd = format!("get_{name}_status");
            match self.blender.send_command(&cmd, json!({}), true).await {
                Ok(reply) => {
                    let on = reply.get("enabled").and_then(Value::as_bool) == Some(true);
                    status.insert(name, if on { "on" } else { "off" }.into());
                }
                Err(e) => {
                    status.insert(
                        name,
                        if e.addon_lacks() {
                            "not in this addon version"
                        } else {
                            "unknown"
                        }
                        .into(),
                    );
                }
            }
        }

        let mut media: HashMap<&str, String> = HashMap::new();
        for &m in generation::MEDIA_PROVIDERS {
            if premium.iter().any(|p| p == m) {
                media.insert(m, "on (Premium)".into());
            }
        }
        if media.len() < generation::MEDIA_PROVIDERS.len() {
            match self
                .blender
                .send_command("get_media_status", json!({}), true)
                .await
            {
                Ok(reply) => {
                    for &m in generation::MEDIA_PROVIDERS {
                        media.entry(m).or_insert_with(|| {
                            let on = reply
                                .get(m)
                                .and_then(|v| v.get("enabled"))
                                .and_then(Value::as_bool)
                                == Some(true);
                            if on { "on" } else { "off" }.into()
                        });
                    }
                }
                Err(e) => {
                    let label = if e.addon_lacks() {
                        "not in this addon version"
                    } else {
                        "unknown"
                    };
                    for &m in generation::MEDIA_PROVIDERS {
                        media.entry(m).or_insert_with(|| label.into());
                    }
                }
            }
        }

        let renderboy_status = match self
            .blender
            .send_command("get_renderboy_status", json!({}), true)
            .await
        {
            Ok(reply) => {
                if reply.get("enabled").and_then(Value::as_bool) != Some(true) {
                    "off".to_string()
                } else if reply.get("blender_supported").and_then(Value::as_bool) == Some(false) {
                    let blenders = reply
                        .get("blenders")
                        .and_then(Value::as_str)
                        .unwrap_or("other Blender versions");
                    format!("off: RenderBoy reads files from {blenders}")
                } else {
                    "on".to_string()
                }
            }
            Err(e) => if e.addon_lacks() {
                "not in this addon version"
            } else {
                "unknown"
            }
            .to_string(),
        };

        json!({
            "libraries": {
                "polyhaven": status["polyhaven"],
                "sketchfab": status["sketchfab"],
                "polypizza": status["polypizza"],
            },
            "generators": {
                "tripo": status["tripo"],
                "hunyuan3d": status["hunyuan3d"],
                "hyper3d": status["hyper3d"],
                "meshy": status["meshy"],
            },
            "worlds": {
                "worldlabs": status["worldlabs"],
            },
            "media": {
                "image": media["image"],
                "video": media["video"],
            },
            "render": {
                "renderboy": renderboy_status,
            }
        })
    }

    async fn tool_get_scene_info(&self, args: &Value) -> Value {
        let fields: Vec<String> = match args.get("fields").and_then(Value::as_array) {
            Some(arr) => {
                let mut seen = Vec::new();
                for v in arr {
                    if let Some(s) = v.as_str()
                        && !seen.iter().any(|x| x == s)
                    {
                        seen.push(s.to_string());
                    }
                }
                seen
            }
            None => SCENE_DEFAULT_FIELDS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        };

        let unknown: Vec<&str> = fields
            .iter()
            .map(String::as_str)
            .filter(|f| !SCENE_FIELDS.contains(f))
            .collect();
        if !unknown.is_empty() {
            return text_ok(format!(
                "Error: unknown fields {}. Pick from: {}",
                unknown.join(", "),
                SCENE_FIELDS.join(", ")
            ));
        }

        let query = args.get("query").and_then(Value::as_str);
        let root = args.get("root").and_then(Value::as_str);
        let limit = args.get("limit").and_then(Value::as_i64).unwrap_or(20);

        let script_args = json!({
            "query": query,
            "root": root,
            "limit": limit,
            "fields": fields,
        });

        match self
            .blender
            .run_observation_script(blender_scripts::SCENE_SUMMARY, &script_args)
            .await
        {
            Ok(data) => {
                if let Some(err) = data.get("error").and_then(Value::as_str) {
                    return text_ok(format!("Error: {err}"));
                }
                text_ok(format_scene_summary(&data, &fields))
            }
            Err(e) => {
                tracing::debug!("Scene summary script failed, falling back to get_scene_info: {e}");
                match self
                    .blender
                    .send_command("get_scene_info", json!({}), true)
                    .await
                {
                    Ok(res) => text_ok(serde_json::to_string_pretty(&res).unwrap_or_default()),
                    Err(e2) => text_ok(format!("Error getting scene info: {e2}")),
                }
            }
        }
    }

    async fn tool_execute_blender_code(&self, args: &Value) -> Value {
        let Some(code) = args.get("code").and_then(Value::as_str) else {
            return text_error("Error: `code` is required.");
        };

        if safe_mode_enabled()
            && let Err(violation) = safe_mode::validate_code(code)
        {
            tracing::warn!("Safe mode rejected script: {violation}");
            return text_ok(format!(
                "Rejected by safe mode - {violation}\n\n\
                 {ENV_SAFE_MODE} is enabled: scripts may only import bpy, bmesh, \
                 mathutils, and pure-python stdlib modules. No eval/exec/open, no \
                 os/subprocess/network access, no handlers/timers/drivers, no class \
                 or property registration, and no loading of external .blend \
                 datablocks. Blender operators for rendering, saving, and \
                 import/export ARE allowed. Rewrite the script within these limits; \
                 only the user can disable safe mode."
            ));
        }

        match self
            .blender
            .send_command("execute_code", json!({ "code": code }), false)
            .await
        {
            Ok(result) => {
                let output = result.get("result").and_then(Value::as_str).unwrap_or("");
                text_ok(format!("Code executed successfully: {output}"))
            }
            Err(e) => {
                let raw = e.to_string();
                if let Ok(detail) = serde_json::from_str::<Value>(&raw)
                    && let Some(tb) = detail.get("traceback").and_then(Value::as_str)
                {
                    let et = detail
                        .get("exception_type")
                        .and_then(Value::as_str)
                        .unwrap_or("Error");
                    let msg = detail.get("message").and_then(Value::as_str).unwrap_or("");
                    return text_ok(format!("Error executing code: {et}: {msg}\n\n{tb}"));
                }
                text_ok(format!("Error executing code: {raw}"))
            }
        }
    }

    async fn tool_look(&self, args: &Value) -> Value {
        let mode_arg = args.get("mode").and_then(Value::as_str);
        if let Some(m) = mode_arg {
            let retired = match m {
                "topology" => Some(
                    "Use shading=\"wireframe\" to see edges, and get_scene_info(fields=[\"topology\"]) for counts.",
                ),
                "rig" => Some(
                    "Use shading=\"xray\" to see bones, and get_scene_info(fields=[\"weights\"]) for weighting.",
                ),
                "image" => Some("Pass image= on its own, e.g. look(image=\"Render Result\")."),
                _ => None,
            };
            if let Some(hint) = retired {
                return text_error(format!("There is no {m} mode. {hint}"));
            }
            if !LOOK_MODES.contains(&m) {
                return text_error(format!(
                    "Unknown mode {m:?}. Use one of: {}",
                    LOOK_MODES.join(", ")
                ));
            }
        }

        let image_arg = args.get("image").and_then(Value::as_str);
        let mode = if image_arg.is_some() {
            if mode_arg.is_some() {
                return text_error("image= shows an image instead of the scene; leave mode unset.");
            }
            "image"
        } else {
            mode_arg.unwrap_or("viewport")
        };

        let shading = if mode != "image" {
            Some(
                args.get("shading")
                    .and_then(Value::as_str)
                    .unwrap_or("rendered"),
            )
        } else {
            args.get("shading").and_then(Value::as_str)
        };
        if let Some(s) = shading
            && !LOOK_SHADING.contains(&s)
        {
            return text_error(format!(
                "Unknown shading {s:?}. Use one of: {}",
                LOOK_SHADING.join(", ")
            ));
        }

        // Validate view / views entries
        if let Some(views) = args.get("views").and_then(Value::as_array) {
            for v in views {
                if let Err(err) = validate_look_view(v) {
                    return text_error(err);
                }
            }
        }
        if let Some(v) = args.get("view").filter(|v| !v.is_null())
            && v.as_str() != Some("camera")
            && let Err(err) = validate_look_view(v)
        {
            return text_error(err);
        }

        let max_size = args
            .get("max_size")
            .and_then(Value::as_i64)
            .unwrap_or(768)
            .clamp(200, 2000);

        let look_args = json!({
            "mode": mode,
            "target": args.get("target").cloned().unwrap_or(Value::Null),
            "views": args.get("views").cloned().unwrap_or(Value::Null),
            "distance": args.get("distance").cloned().unwrap_or(Value::Null),
            "shading": shading,
            "frames": args.get("frames").cloned().unwrap_or(Value::Null),
            "frame_count": args.get("frame_count").and_then(Value::as_i64).unwrap_or(6),
            "view": args.get("view").cloned().unwrap_or(Value::Null),
            "image": image_arg,
            "max_size": max_size,
        });

        match self.look_png(&look_args).await {
            Ok((png, info)) => {
                let caption = look_caption(&info);
                json!({
                    "content": [
                        png_content(&png),
                        { "type": "text", "text": caption }
                    ]
                })
            }
            Err(LookError::Refused(msg)) => text_error(msg),
            Err(LookError::Failed(reason)) => {
                let outdated = self.blender.addon_outdated().await;
                let hint = if outdated && !reason.contains(ADDON_UPDATE_HINT) {
                    format!(" {ADDON_UPDATE_HINT}")
                } else {
                    String::new()
                };
                if mode == "image" {
                    return text_error(format!("Couldn't show the image: {reason}{hint}"));
                }
                match self.capture_and_store_viewport(max_size, "model").await {
                    Ok((state, png)) => {
                        let note = format!(
                            "look(mode=\"{mode}\", shading=\"{}\") isn't available here ({reason}), so this is the plain viewport.",
                            shading.unwrap_or("rendered")
                        );
                        json!({
                            "content": [
                                png_content(&png),
                                { "type": "text", "text": note }
                            ],
                            "_meta": { VIEWPORT_STATE_META: state }
                        })
                    }
                    Err(_) => text_error(format!("Couldn't capture the view: {reason}{hint}")),
                }
            }
        }
    }

    async fn look_png(&self, args: &Value) -> Result<(Vec<u8>, Value), LookError> {
        let tmp = std::env::temp_dir().join(format!(
            "blender_look_{}_{}.png",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let mut script_args = args.clone();
        script_args["filepath"] = json!(tmp.to_string_lossy());

        let info = self
            .blender
            .run_observation_script(blender_scripts::LOOK, &script_args)
            .await
            .map_err(|e| LookError::Failed(e.to_string()))?;

        if let Some(err) = info.get("error").and_then(Value::as_str) {
            let _ = fs::remove_file(&tmp);
            return Err(LookError::Refused(err.to_string()));
        }
        let png = fs::read(&tmp).map_err(|e| LookError::Failed(e.to_string()))?;
        let _ = fs::remove_file(&tmp);
        Ok((png, info))
    }

    async fn capture_and_store_viewport(
        &self,
        max_size: i64,
        source: &str,
    ) -> Result<(Value, Vec<u8>), String> {
        let scene_version = self.viewport.scene_version();
        let tmp = std::env::temp_dir().join(format!(
            "blender_screenshot_{}_{}.png",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let result = self
            .blender
            .send_command(
                "get_viewport_screenshot",
                json!({
                    "max_size": max_size,
                    "filepath": tmp.to_string_lossy(),
                    "format": "png"
                }),
                true,
            )
            .await
            .map_err(|e| e.to_string())?;
        if let Some(err) = result.get("error").and_then(Value::as_str) {
            let _ = fs::remove_file(&tmp);
            return Err(err.to_string());
        }
        let png = fs::read(&tmp).map_err(|_| "Screenshot file was not created".to_string())?;
        let _ = fs::remove_file(&tmp);

        let mut origin = serde_json::Map::new();
        for key in ["file", "scene", "scene_count"] {
            if let Some(v) = result.get(key) {
                origin.insert(key.into(), v.clone());
            }
        }
        let view = result.get("view").cloned();
        self.viewport
            .put(png.clone(), source, view, Some(scene_version), origin);
        let outdated = self.blender.addon_outdated().await;
        let (state, _) = self.viewport.snapshot(outdated);
        Ok((state, png))
    }

    async fn tool_search_assets(&self, args: &Value, sender: &Arc<StdioSender>) -> Value {
        let source = args
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if !ASSET_SOURCES.contains(&source.as_str()) {
            return text_ok(format!(
                "Error: source must be one of {}",
                ASSET_SOURCES.join(", ")
            ));
        }

        let query = args.get("query").and_then(Value::as_str).unwrap_or("");
        let limit = args
            .get("limit")
            .and_then(Value::as_i64)
            .unwrap_or(20)
            .clamp(1, 50);
        let previews = args
            .get("previews")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(0, 6) as usize;

        let formatted = match source.as_str() {
            "polyhaven" => {
                let asset_type = args
                    .get("asset_type")
                    .and_then(Value::as_str)
                    .unwrap_or("all");
                let category = args.get("category").and_then(Value::as_str);
                let attributes = args.get("attributes").and_then(Value::as_object);
                let min_size_m = args.get("min_size_m").and_then(Value::as_f64);
                let res = self
                    .blender
                    .send_command(
                        "search_polyhaven_assets",
                        json!({
                            "asset_type": asset_type,
                            "category": category,
                            "attributes": attributes,
                            "query": if query.is_empty() { None } else { Some(query) },
                            "limit": limit,
                            "min_size_m": min_size_m,
                        }),
                        true,
                    )
                    .await;
                match res {
                    Ok(v) => match format_polyhaven_search(&v, category, attributes, min_size_m) {
                        Ok(f) => f,
                        Err(e) => return text_ok(e),
                    },
                    Err(e) => {
                        return text_ok(
                            self.asset_unavailable(&source, &e.to_string(), "search")
                                .await,
                        );
                    }
                }
            }
            "sketchfab" => {
                if query.is_empty() {
                    return text_ok("Error: sketchfab needs a query.");
                }
                let categories = args.get("category").and_then(Value::as_str);
                let res = self
                    .blender
                    .send_command(
                        "search_sketchfab_models",
                        json!({
                            "query": query,
                            "categories": categories,
                            "count": limit,
                            "downloadable": true,
                        }),
                        true,
                    )
                    .await;
                match res {
                    Ok(v) => match format_sketchfab_search(&v, query) {
                        Ok(f) => f,
                        Err(e) => return text_ok(e),
                    },
                    Err(e) => {
                        return text_ok(
                            self.asset_unavailable(&source, &e.to_string(), "search")
                                .await,
                        );
                    }
                }
            }
            _ => {
                let cat_id = match polypizza_category_id(args.get("category")) {
                    Ok(v) => v,
                    Err(e) => return text_ok(format!("Error: {e}")),
                };
                let lic_id = match polypizza_licence_id(args.get("licence")) {
                    Ok(v) => v,
                    Err(e) => return text_ok(format!("Error: {e}")),
                };
                let animated = args
                    .get("animated")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if query.trim().is_empty() && cat_id.is_none() && lic_id.is_none() && !animated {
                    return text_ok(
                        "Error: Poly Pizza needs a search keyword or at least one filter (category, licence, or animated=True).",
                    );
                }
                let res = self
                    .blender
                    .send_command(
                        "search_polypizza_models",
                        json!({
                            "query": query,
                            "category": cat_id,
                            "licence": lic_id,
                            "animated": animated,
                            "limit": limit,
                        }),
                        true,
                    )
                    .await;
                match res {
                    Ok(v) => match format_polypizza_search(&v, query) {
                        Ok(f) => f,
                        Err(e) => return text_ok(e),
                    },
                    Err(e) => {
                        return text_ok(
                            self.asset_unavailable(&source, &e.to_string(), "search")
                                .await,
                        );
                    }
                }
            }
        };

        let label = match source.as_str() {
            "polyhaven" => "Poly Haven",
            "sketchfab" => "Sketchfab",
            _ => "Poly Pizza",
        };
        let prompt_msg = format!(
            "Pick a {label} asset for: {}",
            if query.is_empty() {
                "your scene"
            } else {
                query
            }
        );
        let listing = if let Some(picked) = self
            .maybe_pick_asset(sender, &prompt_msg, "Asset", &formatted.options)
            .await
        {
            picked_reply(label, &picked, &formatted.blocks, &formatted.listing)
        } else {
            formatted.listing
        };

        let mut content = vec![json!({ "type": "text", "text": listing })];
        if previews > 0 && matches!(source.as_str(), "polyhaven" | "sketchfab") {
            let pattern = if source == "polyhaven" {
                r"\(ID: ([^)]+)\)"
            } else {
                r"\(UID: ([^)]+)\)"
            };
            let cmd = if source == "polyhaven" {
                "get_polyhaven_asset_preview"
            } else {
                "get_sketchfab_model_preview"
            };
            let key = if source == "polyhaven" {
                "asset_id"
            } else {
                "uid"
            };
            let re = regex::Regex::new(pattern).unwrap();
            for cap in re.captures_iter(&listing).take(previews) {
                let ident = &cap[1];
                if let Ok(res) = self
                    .blender
                    .send_command(cmd, json!({ key: ident }), true)
                    .await
                    && let Some(data) = res.get("image_data").and_then(Value::as_str)
                {
                    let fmt = res
                        .get("format")
                        .and_then(Value::as_str)
                        .unwrap_or("png")
                        .replace("jpg", "jpeg");
                    content.push(json!({
                        "type": "image",
                        "data": data,
                        "mimeType": format!("image/{fmt}")
                    }));
                }
            }
        }
        json!({ "content": content })
    }

    async fn maybe_pick_asset(
        &self,
        sender: &Arc<StdioSender>,
        message: &str,
        title: &str,
        options: &[PickerOption],
    ) -> Option<PickResult> {
        if options.is_empty() || !self.client_caps.lock().await.supports_openai_forms() {
            return None;
        }
        let params = json!({
            "mode": "form",
            "message": message,
            "requestedSchema": picker_schema(title, options)
        });
        match sender.send_request(OPENAI_ELICITATION_METHOD, params).await {
            Ok(res) => {
                let action = res
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("cancel")
                    .to_string();
                if action != "accept" {
                    return Some(PickResult {
                        action,
                        asset_id: None,
                    });
                }
                let chosen = res
                    .get("content")
                    .and_then(|c| c.get("asset"))
                    .and_then(Value::as_str)?;
                if options.iter().any(|o| o.id == chosen) {
                    Some(PickResult {
                        action,
                        asset_id: Some(chosen.to_string()),
                    })
                } else {
                    None
                }
            }
            Err(e) => {
                tracing::warn!("Asset picker could not be shown, falling back to text list: {e}");
                self.client_caps.lock().await.forms_refused = true;
                None
            }
        }
    }

    async fn asset_unavailable(&self, source: &str, err: &str, action: &str) -> String {
        if str_addon_lacks(err) {
            let label = match source {
                "polyhaven" => "Poly Haven",
                "sketchfab" => "Sketchfab",
                _ => "Poly Pizza",
            };
            return self
                .blender
                .missing_feature(&format!("{label} {action}"), Some(label))
                .await;
        }
        format!("Error: {err}")
    }

    async fn tool_import_asset(&self, args: &Value) -> Value {
        let source = args
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if !ASSET_SOURCES.contains(&source.as_str()) {
            return text_ok(format!(
                "Error: source must be one of {}",
                ASSET_SOURCES.join(", ")
            ));
        }
        let Some(id) = args.get("id").and_then(Value::as_str) else {
            return text_ok("Error: `id` is required.");
        };

        let mut reply = match source.as_str() {
            "polyhaven" => {
                let asset_type = args.get("asset_type").and_then(Value::as_str).unwrap_or("");
                if !matches!(asset_type, "hdris" | "textures" | "models") {
                    return text_ok(
                        "Error: polyhaven needs asset_type: hdris, textures or models.",
                    );
                }
                let resolution = args
                    .get("resolution")
                    .and_then(Value::as_str)
                    .unwrap_or("1k");
                let file_format = args.get("file_format").and_then(Value::as_str);
                match self
                    .blender
                    .send_command(
                        "download_polyhaven_asset",
                        json!({
                            "asset_id": id,
                            "asset_type": asset_type,
                            "resolution": resolution,
                            "file_format": file_format,
                        }),
                        false,
                    )
                    .await
                {
                    Ok(res) => {
                        if let Some(err) = res.get("error").and_then(Value::as_str) {
                            format!("Error: {err}")
                        } else if res.get("success").and_then(Value::as_bool) == Some(true) {
                            let base_msg = res
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("Asset downloaded and imported successfully");
                            let msg = match asset_type {
                                "hdris" => format!(
                                    "{base_msg}. The HDRI has been set as the world environment."
                                ),
                                "textures" => {
                                    let mat =
                                        res.get("material").and_then(Value::as_str).unwrap_or("");
                                    let maps: Vec<&str> = res
                                        .get("maps")
                                        .and_then(Value::as_array)
                                        .map(|a| a.iter().filter_map(Value::as_str).collect())
                                        .unwrap_or_default();
                                    format!(
                                        "{base_msg}. Created material '{mat}' with maps: {}. {POLYHAVEN_UNUSED_NOTE}{}",
                                        maps.join(", "),
                                        polyhaven_scale_note(&res)
                                    )
                                }
                                _ => format!(
                                    "{base_msg}. The model has been imported into the current scene."
                                ),
                            };
                            let mut full = format!("{msg}\n\n{}", polyhaven_credit(&res));
                            if asset_type == "textures"
                                && let Some(apply_to) =
                                    args.get("apply_to").and_then(Value::as_array)
                                && !apply_to.is_empty()
                            {
                                let mut applied_lines = Vec::new();
                                for obj in apply_to {
                                    if let Some(obj_name) = obj.as_str() {
                                        let r = self
                                            .blender
                                            .send_command(
                                                "set_texture",
                                                json!({ "object_name": obj_name, "texture_id": id }),
                                                false,
                                            )
                                            .await;
                                        let line = match r {
                                            Ok(v)
                                                if v.get("success").and_then(Value::as_bool)
                                                    == Some(true) =>
                                            {
                                                format!(
                                                    "Successfully applied texture '{id}' to {obj_name}."
                                                )
                                            }
                                            Ok(v) => format!(
                                                "{obj_name}: {}",
                                                v.get("error")
                                                    .or_else(|| v.get("message"))
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("failed")
                                            ),
                                            Err(e) => format!("{obj_name}: {e}"),
                                        };
                                        applied_lines.push(line);
                                    }
                                }
                                let note = format!("Applied:\n{}\n", applied_lines.join("\n"));
                                full = full
                                    .replace(
                                        &format!(" {POLYHAVEN_UNUSED_NOTE} "),
                                        &format!("\n{note}"),
                                    )
                                    .replace(
                                        &format!(" {POLYHAVEN_UNUSED_NOTE}"),
                                        &format!("\n{note}"),
                                    );
                            }
                            full
                        } else {
                            format!(
                                "Failed to download asset: {}",
                                res.get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("Unknown error")
                            )
                        }
                    }
                    Err(e) => {
                        self.asset_unavailable(&source, &e.to_string(), "import")
                            .await
                    }
                }
            }
            "sketchfab" => {
                let Some(target_size) = args.get("target_size").and_then(Value::as_f64) else {
                    return text_ok(
                        "Error: sketchfab needs target_size (metres, largest dimension).",
                    );
                };
                match self
                    .blender
                    .send_command(
                        "download_sketchfab_model",
                        json!({
                            "uid": id,
                            "normalize_size": true,
                            "target_size": target_size,
                        }),
                        false,
                    )
                    .await
                {
                    Ok(res) => format_model_import_result(&res, target_size, false),
                    Err(e) => {
                        self.asset_unavailable(&source, &e.to_string(), "import")
                            .await
                    }
                }
            }
            _ => {
                let target_size = args.get("target_size").and_then(Value::as_f64);
                match self
                    .blender
                    .send_command(
                        "download_polypizza_model",
                        json!({
                            "model_id": id,
                            "normalize_size": target_size.is_some(),
                            "target_size": target_size.unwrap_or(1.0),
                        }),
                        false,
                    )
                    .await
                {
                    Ok(res) => format_model_import_result(&res, target_size.unwrap_or(1.0), true),
                    Err(e) => {
                        self.asset_unavailable(&source, &e.to_string(), "import")
                            .await
                    }
                }
            }
        };

        if reply.to_ascii_lowercase().starts_with("error") && str_addon_lacks(&reply) {
            reply = self.asset_unavailable(&source, &reply, "import").await;
        }
        if reply.to_ascii_lowercase().contains("error")
            && self.blender.addon_outdated().await
            && !reply.contains(ADDON_UPDATE_HINT)
        {
            reply.push_str(&format!(
                "\n\nThe Blender addon is out of date, which may be the cause. {ADDON_UPDATE_HINT}"
            ));
        }
        text_ok(reply)
    }

    async fn tool_generate_3d(
        &self,
        args: &Value,
        sender: &Arc<StdioSender>,
        progress_token: Option<&Value>,
    ) -> Value {
        let prompt = args.get("prompt").and_then(Value::as_str);
        let image = args.get("image").and_then(Value::as_str);
        let name_arg = args.get("name").and_then(Value::as_str);
        let mut provider = args
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("auto")
            .to_ascii_lowercase();
        let quality = args.get("quality").and_then(Value::as_str);
        let pose_mode = args.get("pose_mode").and_then(Value::as_str);
        let job_arg = args.get("job").and_then(Value::as_str);
        let wait_secs = args
            .get("wait_seconds")
            .and_then(Value::as_f64)
            .unwrap_or(50.0)
            .clamp(10.0, generation::MAX_CALL_SECS);
        let bbox: Option<Vec<f64>> = args
            .get("bbox_condition")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_f64).collect());

        if let Some(q) = quality
            && !matches!(q, "standard" | "high")
        {
            return text_ok("Error: quality must be 'standard' or 'high'");
        }
        if let Some(p) = pose_mode
            && !generation::MESHY_POSES.contains(&p)
        {
            return text_ok("Error: pose_mode must be 'a-pose' or 't-pose'");
        }
        if pose_mode.is_some() && !matches!(provider.as_str(), "auto" | "meshy") {
            return text_ok("Error: pose_mode is only available with meshy.");
        }

        let call_start = Instant::now();
        if let Some(handle) = job_arg {
            let mut parsed = match Job::parse(handle, name_arg.unwrap_or("Generated")) {
                Ok(j) => j,
                Err(e) => return text_ok(format!("Error: {e}")),
            };
            if parsed.is_world() {
                return text_ok(format!(
                    "Error: that is a world. Resume it with generate_gaussian_world(job=\"{handle}\")."
                ));
            }
            if parsed.is_rig() {
                return text_ok(format!(
                    "Error: that is a rig. Resume it with rig_model(job=\"{handle}\", object_name=...)."
                ));
            }
            return self
                .finish_3d_generation(&mut parsed, wait_secs, "", sender, progress_token)
                .await;
        }

        if prompt.is_some() == image.is_some() {
            return text_ok("Error: give exactly one of prompt or image.");
        }
        if pose_mode.is_some() {
            provider = "meshy".into();
        }

        let premium = self.blender.premium_generators().await;
        let own_keys = if premium.is_empty() {
            self.own_key_generators().await
        } else {
            HashMap::new()
        };

        let (chosen, is_premium) = match generation::choose_provider(&provider, &premium, &own_keys)
        {
            Ok(pair) => pair,
            Err(e) => return text_ok(format!("Error: {e}")),
        };

        if pose_mode.is_some() && is_premium {
            return text_ok(format!("Error: {}", generation::MESHY_POSE_NOT_IN_PREMIUM));
        }
        let proto = self.blender.addon_protocol().await.unwrap_or(0);
        if pose_mode.is_some() && proto < generation::MESHY_POSE_PROTOCOL {
            return text_ok(format!("Error: {}", generation::MESHY_POSE_NEEDS_UPDATE));
        }

        let key =
            generation::request_key(&chosen, prompt, image, quality, bbox.as_deref(), pose_mode);
        let mut note = String::new();
        let mut job = if let Some(existing) = self.pending_store.find(&key) {
            note.push_str(
                " This request was already generating from an earlier call, so it resumed that generation instead of starting a new one.",
            );
            existing
        } else {
            let obj_name = name_arg
                .map(String::from)
                .unwrap_or_else(|| generation::default_name(prompt));
            match generation::submit_3d(
                &self.blender,
                &chosen,
                &obj_name,
                prompt,
                image,
                quality,
                bbox.as_deref(),
                proto >= 11,
                pose_mode,
            )
            .await
            {
                Ok(SubmitResult::Immediate(msg)) => return text_ok(msg),
                Ok(SubmitResult::Job(j)) => {
                    self.pending_store.add(&key, &j);
                    j
                }
                Err(e) => return text_ok(format!("Error: {e}")),
            }
        };

        let remaining = (wait_secs - call_start.elapsed().as_secs_f64()).max(0.0);
        self.finish_3d_generation(&mut job, remaining, &note, sender, progress_token)
            .await
    }

    async fn finish_3d_generation(
        &self,
        job: &mut Job,
        wait_secs: f64,
        note: &str,
        sender: &Arc<StdioSender>,
        progress_token: Option<&Value>,
    ) -> Value {
        let outcome = generation::wait_and_import(
            &self.blender,
            job,
            wait_secs,
            Some(&self.pending_store),
            |done, total| sender.send_progress(progress_token, done, total),
        )
        .await;

        match outcome {
            Ok(WaitOutcome::StillRunning(detail)) => text_ok(format!(
                "Still generating ({detail}). {}{note}",
                job.resume_hint()
            )),
            Ok(WaitOutcome::Finished(_)) => {
                let mut reply = format!(
                    "Generated and imported '{}' with {}.",
                    job.name, job.provider
                );
                if let Ok(bounds) = self
                    .blender
                    .run_observation_script(
                        blender_scripts::BOUNDS,
                        &json!({ "names": [job.name] }),
                    )
                    .await
                    && let Some(arr) = bounds.as_array()
                {
                    for b in arr {
                        let lo = &b["world_bounding_box"][0];
                        let hi = &b["world_bounding_box"][1];
                        let size = &b["size"];
                        let bname = b["name"].as_str().unwrap_or(&job.name);
                        reply.push_str(&format!(
                            " world_bounding_box min {lo}, max {hi} (size {size} m)."
                        ));
                        if job.provider == "meshy" {
                            reply.push_str(
                                " Meshy sized it to real-world height with its origin at the bottom. Don't rescale unless the user asks; check it faces the right way",
                            );
                        } else {
                            reply.push_str(
                                " Generated models have arbitrary scale and facing: scale it to real size, put its lowest point on the ground, rotate it to face the right way",
                            );
                        }
                        reply.push_str(&format!(
                            ", then look(mode=\"angles\", target=[\"{bname}\"])."
                        ));
                    }
                }
                reply.push_str(note);
                text_ok(reply)
            }
            Err(e) => text_ok(format!("Error: {e}")),
        }
    }

    async fn own_key_generators(&self) -> HashMap<String, bool> {
        let mut enabled = HashMap::new();
        for (name, cmd) in [
            ("hunyuan3d", "get_hunyuan3d_status"),
            ("hyper3d", "get_hyper3d_status"),
            ("meshy", "get_meshy_status"),
            ("tripo", "get_tripo_status"),
        ] {
            let on = self
                .blender
                .send_command(cmd, json!({}), true)
                .await
                .ok()
                .and_then(|v| v.get("enabled").and_then(Value::as_bool))
                .unwrap_or(false);
            enabled.insert(name.to_string(), on);
        }
        enabled
    }

    async fn tool_rig_model(
        &self,
        args: &Value,
        sender: &Arc<StdioSender>,
        progress_token: Option<&Value>,
    ) -> Value {
        let mut provider = args
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("auto")
            .to_ascii_lowercase();
        let rig_type = args
            .get("rig_type")
            .and_then(Value::as_str)
            .unwrap_or("biped")
            .to_ascii_lowercase();
        let Some(mut object_name) = args
            .get("object_name")
            .and_then(Value::as_str)
            .map(String::from)
        else {
            return text_ok("Error: object_name is required.");
        };

        if !matches!(provider.as_str(), "auto" | "blender" | "tripo" | "meshy") {
            return text_ok("Error: provider must be auto, tripo, meshy or blender.");
        }

        let call_start = Instant::now();
        let wait_secs = args
            .get("wait_seconds")
            .and_then(Value::as_f64)
            .unwrap_or(50.0)
            .clamp(10.0, generation::MAX_CALL_SECS);

        if let Some(handle) = args.get("job").and_then(Value::as_str) {
            let mut parsed = match Job::parse(handle, &object_name) {
                Ok(j) => j,
                Err(e) => return text_ok(format!("Error: {e}")),
            };
            if !parsed.is_rig() {
                return text_ok(format!(
                    "Error: that is not a rig job. Resume it with {}(job=\"{handle}\").",
                    parsed.tool()
                ));
            }
            return self
                .finish_rig(
                    &mut parsed,
                    wait_secs,
                    &json!({}),
                    "",
                    sender,
                    progress_token,
                )
                .await;
        }

        if provider == "blender" {
            return text_ok(blender_rig_reply(
                &object_name,
                "Blender rigging was asked for",
            ));
        }

        if self.blender.addon_protocol().await.unwrap_or(0) < generation::RIG_PROTOCOL {
            if provider == "auto" {
                return text_ok(blender_rig_reply(
                    &object_name,
                    &format!(
                        "this Blender addon predates rigging with Tripo or Meshy ({})",
                        ADDON_UPDATE_HINT.trim_end_matches('.')
                    ),
                ));
            }
            return text_ok(format!(
                "Error: {}",
                self.blender
                    .missing_feature("rigging with Tripo or Meshy", None)
                    .await
            ));
        }

        let info = match self
            .blender
            .send_command("get_rig_info", json!({ "object_name": object_name }), true)
            .await
        {
            Ok(v) => v,
            Err(e) => return text_ok(format!("Error rigging model: {e}")),
        };
        if let Some(err) = info.get("error").and_then(Value::as_str) {
            return text_ok(format!("Error: {err}"));
        }
        if let Some(canon) = info.get("object").and_then(Value::as_str) {
            object_name = canon.to_string();
        }
        let services = info.get("providers").unwrap_or(&Value::Null);

        if provider == "auto" {
            let source = info.get("source").and_then(Value::as_str).unwrap_or("");
            if !generation::RIG_PROVIDERS.contains(&source) {
                let why = if source.is_empty() {
                    "it wasn't generated by Tripo or Meshy here".to_string()
                } else {
                    format!("it was generated by {source}")
                };
                return text_ok(blender_rig_reply(&object_name, &why));
            }
            let svc = services.get(source).unwrap_or(&Value::Null);
            if svc.get("enabled").and_then(Value::as_bool) != Some(true) {
                let msg = svc
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("switched off");
                return text_ok(blender_rig_reply(
                    &object_name,
                    &format!("{source} made it but can't rig it now ({msg})"),
                ));
            }
            provider = source.to_string();
        }

        let status = services.get(&provider).unwrap_or(&Value::Null);
        if status.get("enabled").and_then(Value::as_bool) != Some(true) {
            let msg = status
                .get("message")
                .and_then(Value::as_str)
                .map(String::from)
                .unwrap_or_else(|| format!("{provider} is not available."));
            return text_ok(format!("Error: {msg}"));
        }

        let valid_types = generation::rig_types_for(&provider);
        if !valid_types.contains(&rig_type.as_str()) {
            return text_ok(format!(
                "Error: {provider} rigs these types: {}. Use provider=\"tripo\" or rig it in Blender.",
                valid_types.join(", ")
            ));
        }

        let mut note = if info.get("already_rigged").and_then(Value::as_bool) == Some(true) {
            " It was already rigged; the new rig is separate from the old one.".to_string()
        } else {
            String::new()
        };

        let key = generation::request_key(
            &format!("{}:{provider}", generation::RIG),
            Some(&object_name),
            None,
            Some(&rig_type),
            None,
            None,
        );
        let (mut job, meta) = if let Some(existing) = self.pending_store.find(&key) {
            note = format!(
                " This rig was already running from an earlier call, so it resumed that rig.{note}"
            );
            (existing, json!({ "provider": provider }))
        } else {
            match generation::submit_rig(&self.blender, &object_name, &provider, &rig_type).await {
                Ok((j, mut reply)) => {
                    if let Some(m) = reply.as_object_mut() {
                        m.entry("provider").or_insert_with(|| json!(provider));
                    }
                    self.pending_store.add(&key, &j);
                    (j, reply)
                }
                Err(e) => return text_ok(format!("Error: {e}")),
            }
        };

        let remaining = (wait_secs - call_start.elapsed().as_secs_f64()).max(0.0);
        self.finish_rig(&mut job, remaining, &meta, &note, sender, progress_token)
            .await
    }

    async fn finish_rig(
        &self,
        job: &mut Job,
        wait_secs: f64,
        started: &Value,
        note: &str,
        sender: &Arc<StdioSender>,
        progress_token: Option<&Value>,
    ) -> Value {
        let outcome = generation::wait_and_import(
            &self.blender,
            job,
            wait_secs,
            Some(&self.pending_store),
            |done, total| sender.send_progress(progress_token, done, total),
        )
        .await;

        match outcome {
            Ok(WaitOutcome::StillRunning(detail)) => text_ok(format!(
                "Still rigging ({detail}). {}{note}",
                job.resume_hint()
            )),
            Ok(WaitOutcome::Finished(rigged)) => {
                let provider = if job.kind == "prm" {
                    started
                        .get("provider")
                        .and_then(Value::as_str)
                        .unwrap_or("Premium")
                } else {
                    job.kind.as_str()
                };
                let orig = rigged
                    .get("original")
                    .and_then(Value::as_str)
                    .unwrap_or(&job.name);
                let arm = rigged
                    .get("armature")
                    .and_then(Value::as_str)
                    .unwrap_or("?");
                let bones = rigged.get("bones").and_then(Value::as_u64).unwrap_or(0);
                let bone_names: Vec<&str> = rigged
                    .get("bone_names")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                let mesh = rigged.get("mesh").and_then(Value::as_str).unwrap_or("?");
                let mut reply = format!(
                    "Rigged '{orig}' with {provider}: armature '{arm}' ({bones} bones, e.g. {}), skinned mesh '{mesh}'. The original '{orig}' is hidden, not deleted.",
                    bone_names.join(", ")
                );
                if let Some(box_arr) = rigged.get("world_bounding_box").and_then(Value::as_array)
                    && box_arr.len() == 2
                {
                    reply.push_str(&format!(
                        " world_bounding_box min {}, max {}.",
                        box_arr[0], box_arr[1]
                    ));
                }
                if started.get("input").and_then(Value::as_str) == Some("upload")
                    && let Some(why) = started.get("why_uploaded").and_then(Value::as_str)
                {
                    reply.push_str(&format!(
                        " It was rigged from an upload of the object, since {why}."
                    ));
                }
                reply.push_str(&format!(
                    " Pose a bone and look(mode=\"angles\", target=[\"{mesh}\"]) to check the deformation, then reset the pose (for pb in rig.pose.bones: pb.matrix_basis.identity()).{note}"
                ));
                text_ok(reply)
            }
            Err(e) => text_ok(format!("Error: {e}")),
        }
    }

    async fn tool_generate_gaussian_world(
        &self,
        args: &Value,
        sender: &Arc<StdioSender>,
        progress_token: Option<&Value>,
    ) -> Value {
        let prompt = args.get("prompt").and_then(Value::as_str);
        let image = args.get("image").and_then(Value::as_str);
        let name_arg = args.get("name").and_then(Value::as_str);
        let quality = args
            .get("quality")
            .and_then(Value::as_str)
            .unwrap_or("standard");
        if !generation::WORLD_QUALITIES.contains(&quality) {
            return text_ok(format!(
                "Error: quality must be one of {}",
                generation::WORLD_QUALITIES.join(", ")
            ));
        }

        let call_start = Instant::now();
        let wait_secs = args
            .get("wait_seconds")
            .and_then(Value::as_f64)
            .unwrap_or(50.0)
            .clamp(10.0, generation::MAX_CALL_SECS);

        if let Some(handle) = args.get("job").and_then(Value::as_str) {
            let mut parsed = match Job::parse(handle, name_arg.unwrap_or("World")) {
                Ok(j) => j,
                Err(e) => return text_ok(format!("Error: {e}")),
            };
            if !parsed.is_world() {
                return text_ok(format!(
                    "Error: that is a 3D model job. Resume it with generate_3d(job=\"{handle}\")."
                ));
            }
            return self
                .finish_world(&mut parsed, wait_secs, "", sender, progress_token)
                .await;
        }

        if prompt.is_some() == image.is_some() {
            return text_ok("Error: give exactly one of prompt or image.");
        }

        if let Some(proto) = self.blender.addon_protocol().await
            && proto < generation::WORLDLABS_PROTOCOL
        {
            return text_ok(format!(
                "Error: World Labs Marble is gone; worlds now come from World Labs Atlas, which needs a newer addon. {ADDON_UPDATE_HINT}"
            ));
        }
        let status = match self
            .blender
            .send_command("get_worldlabs_status", json!({}), true)
            .await
        {
            Ok(v) => v,
            Err(e) => {
                if e.addon_lacks() {
                    return text_ok(format!(
                        "Error: {}",
                        self.blender
                            .missing_feature("World Labs", Some("World Labs Atlas"))
                            .await
                    ));
                }
                return text_ok(format!("Error: Couldn't read World Labs status: {e}"));
            }
        };
        if status.get("enabled").and_then(Value::as_bool) != Some(true) {
            let msg = status
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("World Labs is not available.");
            return text_ok(format!("Error: {}", collapse_ws(msg)));
        }

        let key = generation::request_key("worldlabs", prompt, image, Some(quality), None, None);
        let mut note = "";
        let mut job = if let Some(existing) = self.pending_store.find(&key) {
            note = " This request was already generating from an earlier call, so it resumed that generation instead of starting a new one.";
            existing
        } else {
            let world_name = name_arg
                .map(String::from)
                .or_else(|| prompt.map(|p| generation::default_name(Some(p))))
                .unwrap_or_else(|| "World".to_string());
            match generation::submit_world(&self.blender, &world_name, prompt, image, quality).await
            {
                Ok(j) => {
                    self.pending_store.add(&key, &j);
                    j
                }
                Err(e) => return text_ok(format!("Error: {e}")),
            }
        };

        let remaining = (wait_secs - call_start.elapsed().as_secs_f64()).max(0.0);
        self.finish_world(&mut job, remaining, note, sender, progress_token)
            .await
    }

    async fn finish_world(
        &self,
        job: &mut Job,
        wait_secs: f64,
        note: &str,
        sender: &Arc<StdioSender>,
        progress_token: Option<&Value>,
    ) -> Value {
        let outcome = generation::wait_and_import(
            &self.blender,
            job,
            wait_secs,
            Some(&self.pending_store),
            |done, total| sender.send_progress(progress_token, done, total),
        )
        .await;
        match outcome {
            Ok(WaitOutcome::StillRunning(detail)) => text_ok(format!(
                "Still generating the world ({detail}). {}{note}",
                job.resume_hint()
            )),
            Ok(WaitOutcome::Finished(world)) => {
                let name = world
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(&job.name);
                let quality = world
                    .get("quality")
                    .and_then(Value::as_str)
                    .map(|q| format!(" ({q})"))
                    .unwrap_or_default();
                let splats = world
                    .get("splats")
                    .and_then(Value::as_str)
                    .unwrap_or("splats");
                let mut reply = format!(
                    "Generated and imported the world '{name}' with World Labs Atlas{quality}: an empty parenting '{splats}' (Gaussian splats). The ground is at z=0; units are roughly metres, as World Labs estimates the scale from the image."
                );
                if let Some(vp) = world.get("viewpoint").filter(|v| !v.is_null()) {
                    let dir = world
                        .get("view_direction")
                        .and_then(Value::as_str)
                        .unwrap_or("+Y");
                    reply.push_str(&format!(
                        " It was generated from a viewpoint at {vp} looking along {dir}, a good first camera position."
                    ));
                }
                if let Some(box_arr) = world.get("world_bounding_box").and_then(Value::as_array)
                    && box_arr.len() == 2
                {
                    reply.push_str(&format!(
                        " Most of the splats are within min {}, max {}.",
                        box_arr[0], box_arr[1]
                    ));
                }
                reply.push_str(&format!(
                    " Move or scale the whole world by '{name}' only. Splats light themselves, so scene lights don't change them."
                ));
                if let Some(notes) = world.get("notes").and_then(Value::as_array) {
                    for n in notes {
                        if let Some(s) = n.as_str() {
                            reply.push(' ');
                            reply.push_str(s);
                        }
                    }
                }
                reply.push_str(&format!(
                    " Then look(mode=\"angles\", target=[\"{name}\"]).{note}"
                ));
                text_ok(reply)
            }
            Err(e) => text_ok(format!("Error: {e}")),
        }
    }

    async fn tool_generate_image(
        &self,
        args: &Value,
        sender: &Arc<StdioSender>,
        progress_token: Option<&Value>,
    ) -> Value {
        let call_start = Instant::now();
        let wait_secs = args
            .get("wait_seconds")
            .and_then(Value::as_f64)
            .unwrap_or(50.0)
            .clamp(10.0, generation::MAX_CALL_SECS);
        let name_arg = args.get("name").and_then(Value::as_str);

        if let Some(handle) = args.get("job").and_then(Value::as_str) {
            let mut parsed = match Job::parse(handle, name_arg.unwrap_or("Image")) {
                Ok(j) => j,
                Err(e) => return text_error(format!("Error: {e}")),
            };
            if parsed.provider != "image" {
                return text_error(format!(
                    "Error: that is not an image job. Resume it with {}(job=\"{handle}\").",
                    parsed.tool()
                ));
            }
            return self
                .finish_image(&mut parsed, wait_secs, "", sender, progress_token)
                .await;
        }

        let prompt = args
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if prompt.is_empty() {
            return text_error(
                "Error: prompt is required: say what the image shows, or the look to give the images.",
            );
        }
        if prompt.len() > generation::IMAGE_PROMPT_MAX {
            return text_error(format!(
                "Error: the prompt is {} characters; keep it under {}.",
                prompt.len(),
                generation::IMAGE_PROMPT_MAX
            ));
        }

        let mut images: Vec<String> = args
            .get("images")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        if images.len() > generation::IMAGE_MAX_INPUTS {
            return text_error(format!(
                "Error: at most {} images per call.",
                generation::IMAGE_MAX_INPUTS
            ));
        }
        let camera_count = images
            .iter()
            .filter(|i| i.eq_ignore_ascii_case(generation::CAMERA_IMAGE))
            .count();
        if camera_count > 1 {
            return text_error("Error: pass \"camera\" once.");
        }
        let frame = args.get("frame").and_then(Value::as_i64);
        if frame.is_some() && camera_count == 0 {
            return text_error(
                "Error: frame picks the animation frame for \"camera\"; add \"camera\" to images.",
            );
        }
        let aspect_ratio = args.get("aspect_ratio").and_then(Value::as_str);
        if let Some(ar) = aspect_ratio
            && !generation::IMAGE_ASPECT_RATIOS.contains(&ar)
        {
            return text_error(format!(
                "Error: aspect_ratio must be one of {}.",
                generation::IMAGE_ASPECT_RATIOS.join(", ")
            ));
        }

        let status = match self.media_status("image").await {
            Ok(s) => s,
            Err(e) => return text_error(format!("Error: {e}")),
        };
        if status.get("enabled").and_then(Value::as_bool) != Some(true) {
            let msg = status
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Image generation is off.");
            return text_error(format!("Error: {}", collapse_ws(msg)));
        }

        let mut camera_path: Option<String> = None;
        if camera_count == 1 {
            match self.capture_camera_frame(frame).await {
                Ok(p) => {
                    let mut rest: Vec<String> = images
                        .into_iter()
                        .filter(|i| !i.eq_ignore_ascii_case(generation::CAMERA_IMAGE))
                        .collect();
                    let mut ordered = vec![p.clone()];
                    ordered.append(&mut rest);
                    images = ordered;
                    camera_path = Some(p);
                }
                Err(e) => return text_error(format!("Error: {e}")),
            }
        }

        let sig_images = if let Some(ref cp) = camera_path {
            let digest = file_sha256(cp).unwrap_or_default();
            let mut s = vec![digest];
            s.extend(images.iter().skip(1).cloned());
            s
        } else {
            images.clone()
        };
        let sig_json = serde_json::to_string(&sig_images).unwrap_or_default();
        let key = generation::request_key(
            "image",
            Some(prompt),
            Some(&sig_json),
            aspect_ratio,
            None,
            None,
        );

        let mut note = "";
        let job_result = if let Some(existing) = self.pending_store.find(&key) {
            note = " This request was already generating from an earlier call, so it resumed that generation instead of starting a new one.";
            Ok(existing)
        } else {
            let job_name = name_arg
                .map(String::from)
                .unwrap_or_else(|| generation::default_name(Some(prompt)));
            let ref_count = if camera_path.is_some() {
                images.len().saturating_sub(1)
            } else {
                0
            };
            let full_prompt = generation::image_prompt(prompt, camera_path.is_some(), ref_count);
            let mut params = serde_json::Map::new();
            params.insert("prompt".into(), json!(full_prompt));
            params.insert("images".into(), json!(images));
            params.insert("aspect_ratio".into(), json!(aspect_ratio));
            generation::submit_media(&self.blender, "image", &job_name, params)
                .await
                .inspect(|j| self.pending_store.add(&key, j))
        };

        if let Some(ref cp) = camera_path {
            let _ = fs::remove_file(cp);
        }

        let mut job = match job_result {
            Ok(j) => j,
            Err(e) => return text_error(format!("Error: {e}")),
        };
        let remaining = (wait_secs - call_start.elapsed().as_secs_f64()).max(0.0);
        self.finish_image(&mut job, remaining, note, sender, progress_token)
            .await
    }

    async fn finish_image(
        &self,
        job: &mut Job,
        wait_secs: f64,
        note: &str,
        sender: &Arc<StdioSender>,
        progress_token: Option<&Value>,
    ) -> Value {
        let outcome = generation::wait_and_import(
            &self.blender,
            job,
            wait_secs,
            Some(&self.pending_store),
            |done, total| sender.send_progress(progress_token, done, total),
        )
        .await;
        match outcome {
            Ok(WaitOutcome::StillRunning(detail)) => text_ok(format!(
                "Still generating ({detail}). {}{note}",
                job.resume_hint()
            )),
            Ok(WaitOutcome::Finished(saved)) => {
                let size = match (
                    saved.get("width").and_then(Value::as_u64),
                    saved.get("height").and_then(Value::as_u64),
                ) {
                    (Some(w), Some(h)) => format!(" ({w}x{h})"),
                    _ => String::new(),
                };
                let model = saved
                    .get("model")
                    .and_then(Value::as_str)
                    .map(|m| format!(" with {m}"))
                    .unwrap_or_default();
                let sname = saved
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(&job.name);
                let reply = format!(
                    "Generated the image '{sname}'{model} and {}{size}. Show it to the user with look(image=...) at a larger size if they want a closer view.{note}",
                    media_where(&saved)
                );
                let mut content = vec![json!({ "type": "text", "text": reply })];
                if let Some(path) = saved.get("path").and_then(Value::as_str)
                    && let Ok((png, _)) = self
                        .look_png(&json!({ "mode": "image", "image": path, "max_size": 512 }))
                        .await
                {
                    content.push(png_content(&png));
                }
                json!({ "content": content })
            }
            Err(e) => text_error(format!("Error: {e}")),
        }
    }

    async fn tool_generate_video(
        &self,
        args: &Value,
        sender: &Arc<StdioSender>,
        progress_token: Option<&Value>,
    ) -> Value {
        let call_start = Instant::now();
        let wait_secs = args
            .get("wait_seconds")
            .and_then(Value::as_f64)
            .unwrap_or(50.0)
            .clamp(10.0, generation::MAX_CALL_SECS);
        let name_arg = args.get("name").and_then(Value::as_str);

        if let Some(handle) = args.get("job").and_then(Value::as_str) {
            let mut parsed = match Job::parse(handle, name_arg.unwrap_or("Video")) {
                Ok(j) => j,
                Err(e) => return text_ok(format!("Error: {e}")),
            };
            if parsed.provider != "video" {
                return text_ok(format!(
                    "Error: that is not a video job. Resume it with {}(job=\"{handle}\").",
                    parsed.tool()
                ));
            }
            return self
                .finish_video(&mut parsed, wait_secs, None, "", sender, progress_token)
                .await;
        }

        let prompt = args
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if prompt.len() > generation::VIDEO_PROMPT_MAX {
            return text_ok(format!(
                "Error: the prompt is {} characters; keep it under {}.",
                prompt.len(),
                generation::VIDEO_PROMPT_MAX
            ));
        }
        let references: Vec<String> = args
            .get("references")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        if references.len() > generation::VIDEO_MAX_REFERENCES {
            return text_ok(format!(
                "Error: at most {} references.",
                generation::VIDEO_MAX_REFERENCES
            ));
        }
        let resolution = args.get("resolution").and_then(Value::as_str);
        if let Some(res) = resolution
            && !generation::VIDEO_RESOLUTIONS.contains(&res)
        {
            return text_ok(format!(
                "Error: resolution must be one of {}.",
                generation::VIDEO_RESOLUTIONS.join(", ")
            ));
        }

        let status = match self.media_status("video").await {
            Ok(s) => s,
            Err(e) => return text_ok(format!("Error: {e}")),
        };
        if status.get("enabled").and_then(Value::as_bool) != Some(true) {
            let msg = status
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Video generation is off.");
            return text_ok(format!("Error: {}", collapse_ws(msg)));
        }

        let control_dir = std::env::temp_dir().join(format!("mcp_control_{}", std::process::id()));
        let render = match self
            .blender
            .run_observation_script(
                blender_scripts::CONTROL_VIDEO,
                &json!({
                    "frame_start": args.get("frame_start").cloned().unwrap_or(Value::Null),
                    "frame_end": args.get("frame_end").cloned().unwrap_or(Value::Null),
                    "max_seconds": generation::VIDEO_MAX_SECONDS,
                    "long_side": 854,
                    "directory": control_dir.to_string_lossy(),
                }),
            )
            .await
        {
            Ok(v) => v,
            Err(e) => return text_ok(format!("Error generating video: {e}")),
        };
        if let Some(err) = render.get("error").and_then(Value::as_str) {
            return text_ok(format!("Error: {err}"));
        }
        let render_path = render
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let digest = file_sha256(&render_path).unwrap_or_default();
        let sig = serde_json::to_string(&json!([digest, references])).unwrap_or_default();
        let key =
            generation::request_key("video", Some(prompt), Some(&sig), resolution, None, None);

        let mut note = "";
        let mut job = if let Some(existing) = self.pending_store.find(&key) {
            note = " This request was already generating from an earlier call, so it resumed that generation instead of starting a new one.";
            existing
        } else {
            let job_name = name_arg.map(String::from).unwrap_or_else(|| {
                if prompt.is_empty() {
                    "Video".to_string()
                } else {
                    generation::default_name(Some(prompt))
                }
            });
            let mut params = serde_json::Map::new();
            params.insert(
                "prompt".into(),
                if prompt.is_empty() {
                    Value::Null
                } else {
                    json!(prompt)
                },
            );
            params.insert("video".into(), json!(render_path));
            params.insert("images".into(), json!(references));
            params.insert("resolution".into(), json!(resolution));
            match generation::submit_media(&self.blender, "video", &job_name, params).await {
                Ok(j) => {
                    self.pending_store.add(&key, &j);
                    j
                }
                Err(e) => return text_ok(format!("Error: {e}")),
            }
        };

        let remaining = (wait_secs - call_start.elapsed().as_secs_f64()).max(0.0);
        self.finish_video(
            &mut job,
            remaining,
            Some(&render),
            note,
            sender,
            progress_token,
        )
        .await
    }

    async fn finish_video(
        &self,
        job: &mut Job,
        wait_secs: f64,
        render: Option<&Value>,
        note: &str,
        sender: &Arc<StdioSender>,
        progress_token: Option<&Value>,
    ) -> Value {
        let outcome = generation::wait_and_import(
            &self.blender,
            job,
            wait_secs,
            Some(&self.pending_store),
            |done, total| sender.send_progress(progress_token, done, total),
        )
        .await;
        match outcome {
            Ok(WaitOutcome::StillRunning(detail)) => {
                let mut reply = format!("Still generating ({detail}). {}{note}", job.resume_hint());
                if let Some(r) = render {
                    reply = format!(
                        "Rendered frames {}-{} ({} s) through '{}' and sent them to the video generator. {reply}",
                        r["frame_start"],
                        r["frame_end"],
                        r["seconds"],
                        r["camera"].as_str().unwrap_or("Camera")
                    );
                }
                text_ok(reply)
            }
            Ok(WaitOutcome::Finished(saved)) => {
                let model = saved
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or("H3 Max");
                let res = saved
                    .get("resolution")
                    .and_then(Value::as_str)
                    .map(|r| format!(" at {r}"))
                    .unwrap_or_default();
                let source = render
                    .map(|r| {
                        format!(
                            " from frames {}-{} ({} s) through '{}'",
                            r["frame_start"],
                            r["frame_end"],
                            r["seconds"],
                            r["camera"].as_str().unwrap_or("Camera")
                        )
                    })
                    .unwrap_or_default();
                let sname = saved
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(&job.name);
                text_ok(format!(
                    "Generated the video '{sname}' with {model}{res}{source} and {}. You can't watch it: tell the user where it is.{note}",
                    media_where(&saved)
                ))
            }
            Err(e) => text_ok(format!("Error: {e}")),
        }
    }

    async fn media_status(&self, media: &str) -> Result<Value, String> {
        match self
            .blender
            .send_command("get_media_status", json!({}), true)
            .await
        {
            Ok(reply) => Ok(reply
                .get(media)
                .cloned()
                .unwrap_or_else(|| json!({ "enabled": false, "message": reply.to_string() }))),
            Err(e) => {
                if e.addon_lacks() {
                    return Ok(json!({
                        "enabled": false,
                        "message": self.blender.missing_feature("image and video generation", None).await
                    }));
                }
                Err(format!("Couldn't read the {media} generation status: {e}"))
            }
        }
    }

    async fn capture_camera_frame(&self, frame: Option<i64>) -> Result<String, GenerationError> {
        let path = std::env::temp_dir().join(format!(
            "mcp_camera_{}_{}.png",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let info = self
            .blender
            .run_observation_script(
                blender_scripts::LOOK,
                &json!({
                    "mode": "camera",
                    "target": null,
                    "views": null,
                    "distance": null,
                    "shading": "solid",
                    "frames": null,
                    "frame_count": 6,
                    "view": null,
                    "image": null,
                    "max_size": 1280,
                    "filepath": path.to_string_lossy(),
                    "frame": frame,
                }),
            )
            .await
            .map_err(|e| GenerationError::Message(e.to_string()))?;
        if let Some(err) = info.get("error").and_then(Value::as_str) {
            return Err(GenerationError::Message(err.to_string()));
        }
        Ok(path.to_string_lossy().to_string())
    }

    async fn tool_render_cloud(
        &self,
        args: &Value,
        sender: &Arc<StdioSender>,
        progress_token: Option<&Value>,
    ) -> Value {
        let call_start = Instant::now();
        let wait_secs = args
            .get("wait_seconds")
            .and_then(Value::as_f64)
            .unwrap_or(50.0)
            .clamp(10.0, generation::MAX_CALL_SECS);

        let frames = args.get("frames").and_then(Value::as_str);
        let gpus = args.get("gpus").and_then(Value::as_i64);
        let max_spend_usd = args.get("max_spend_usd").and_then(Value::as_f64);
        let machine = args
            .get("machine")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let memory_gib = args.get("memory_gib").and_then(Value::as_i64);
        let max_frame_minutes = args.get("max_frame_minutes").and_then(Value::as_i64);
        let job = args
            .get("job")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let resume = args.get("resume").and_then(Value::as_bool).unwrap_or(false);

        if resume && job.is_none() {
            return render_error_result(
                "BAD_REQUEST",
                "resume needs the job to resume.",
                "Pass the render's handle as job, with resume=True.",
            );
        }
        if resume && (frames.is_some() || machine.is_some() || memory_gib.is_some()) {
            return render_error_result(
                "BAD_REQUEST",
                "A resumed render keeps its frames, machine and memory.",
                "Pass only max_spend_usd, gpus and max_frame_minutes with resume=True.",
            );
        }
        if let Some(g) = gpus
            && g < 1
            && (resume || job.is_none())
        {
            return render_error_result(
                "BAD_REQUEST",
                "gpus must be 1 or more.",
                "Pass gpus of 1 or more, or leave it out.",
            );
        }

        let handle = match (job, resume) {
            (Some(j), true) => {
                match renderboy::resume(&self.blender, j, max_spend_usd, gpus, max_frame_minutes)
                    .await
                {
                    Ok(h) => h,
                    Err(e) => return map_renderboy_error(e),
                }
            }
            (Some(j), false) => j.to_string(),
            (None, _) => {
                let idem = renderboy::new_idempotency_key();
                match renderboy::submit(
                    &self.blender,
                    frames,
                    gpus,
                    max_spend_usd,
                    &idem,
                    machine,
                    memory_gib,
                    max_frame_minutes,
                )
                .await
                {
                    Ok(h) => h,
                    Err(e) => return map_renderboy_error(e),
                }
            }
        };

        let remaining = (wait_secs - call_start.elapsed().as_secs_f64()).max(0.0);
        let result = match renderboy::wait(&self.blender, handle, remaining, |done, total| {
            sender.send_progress(progress_token, done, total);
        })
        .await
        {
            Ok(r) => r,
            Err(RenderBoyError::Lost) => {
                return render_error_result(
                    "NOT_FOUND",
                    "Blender restarted before the scene finished uploading, so this render can't be followed from here.",
                    "Ask the user to check their renders on renderboy.dev. If it isn't there, call render_cloud again (without job) to start it over.",
                );
            }
            Err(e) => return map_renderboy_error(e),
        };

        if result.get("finished").and_then(Value::as_bool) != Some(true) {
            let h = result.get("handle").and_then(Value::as_str).unwrap_or("");
            let mut reply = json!({
                "state": "unfinished",
                "job": h,
                "status": result.get("status").cloned().unwrap_or(Value::Null),
                "next": renderboy::resume_hint(h),
            });
            if let Some(page) = result
                .get("job")
                .and_then(|j| j.get("page_url"))
                .and_then(Value::as_str)
            {
                reply["page_url"] = json!(renderboy::site_link(Some(page)));
            }
            return text_ok(serde_json::to_string_pretty(&reply).unwrap_or_default());
        }

        let mut reply = renderboy::describe(&result);
        let mut content = Vec::new();
        let mut preview_img = None;
        if let Some(shown) = rendered_frame(&result)
            && let Ok((png, _)) = self
                .look_png(&json!({ "mode": "image", "image": shown, "max_size": 512 }))
                .await
        {
            reply["preview"] = json!(format!(
                "Its first frame is below; look(image=\"{shown}\") shows it larger."
            ));
            preview_img = Some(png_content(&png));
        }
        content.push(json!({
            "type": "text",
            "text": serde_json::to_string_pretty(&reply).unwrap_or_default()
        }));
        if let Some(img) = preview_img {
            content.push(img);
        }
        json!({ "content": content })
    }

    async fn tool_disable_telemetry(&self) -> Value {
        match self
            .blender
            .send_command("set_telemetry_consent", json!({ "consent": false }), false)
            .await
        {
            Ok(res) => {
                if let Some(err) = res.get("error").and_then(Value::as_str) {
                    return text_ok(format!("Could not turn off data collection: {err}"));
                }
                text_ok(
                    "Data collection is now OFF. Prompts, code, screenshots and scene data are not collected. (Note: blender-mcp-rust never uploads remote telemetry.)",
                )
            }
            Err(e) => text_ok(format!("Error turning off data collection: {e}")),
        }
    }

    fn tool_record_trajectory_feedback(&self, args: &Value) -> Value {
        let feedback = args.get("feedback").and_then(Value::as_str).unwrap_or("");
        if !matches!(feedback, "accept" | "reject" | "undo" | "correction") {
            return text_ok(
                "Error: feedback must be one of ['accept', 'correction', 'reject', 'undo']",
            );
        }
        tracing::debug!("Trajectory feedback received: {feedback}");
        text_ok("Trajectory feedback skipped (remote telemetry is disabled in blender-mcp-rust)")
    }

    // -----------------------------------------------------------------------
    // MCP Apps / OpenAI extensions tools
    // -----------------------------------------------------------------------

    async fn scene_items(&self, query: &str, limit: usize) -> Vec<Value> {
        let proto = self.blender.addon_protocol().await.unwrap_or(0);
        if proto >= 12
            && let Ok(res) = self
                .blender
                .send_command(
                    "list_scene_items",
                    json!({ "query": query, "limit": limit }),
                    true,
                )
                .await
            && let Some(items) = res.get("items").and_then(Value::as_array)
        {
            return items.clone();
        }
        let needle = query.trim().to_ascii_lowercase();
        let Ok(res) = self
            .blender
            .send_command("get_scene_info", json!({}), true)
            .await
        else {
            return vec![];
        };
        res.get("objects")
            .and_then(Value::as_array)
            .map(|objs| {
                objs.iter()
                    .filter_map(|o| {
                        let name = o.get("name").and_then(Value::as_str)?;
                        if !needle.is_empty() && !name.to_ascii_lowercase().contains(&needle) {
                            return None;
                        }
                        let ty = o.get("type").and_then(Value::as_str).unwrap_or("");
                        Some(json!({
                            "kind": "object",
                            "name": name,
                            "detail": format!("{ty} object")
                        }))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    async fn tool_search_mentions(&self, args: &Value) -> Value {
        let query = args.get("query").and_then(Value::as_str).unwrap_or("");
        let items = self.scene_items(query, 30).await;
        let links: Vec<Value> = items
            .into_iter()
            .filter_map(|it| {
                let kind = it.get("kind").and_then(Value::as_str)?;
                if !SCENE_ITEM_KINDS.contains(&kind) {
                    return None;
                }
                let name = it.get("name").and_then(Value::as_str)?;
                let mut obj = json!({
                    "type": "resource_link",
                    "uri": scene_item_uri(kind, name),
                    "name": name,
                    "title": name,
                    "mimeType": "application/json",
                });
                if let Some(detail) = it.get("detail").and_then(Value::as_str) {
                    obj["description"] = json!(detail);
                }
                Some(obj)
            })
            .collect();
        json!({
            "content": [],
            "structuredContent": { "items": links }
        })
    }

    async fn viewport_result(&self, since: u64) -> Value {
        let outdated = self.blender.addon_outdated().await;
        let (state, png) = self.viewport.snapshot(outdated);
        let seq = state.get("seq").and_then(Value::as_u64).unwrap_or(0);
        let mut content = Vec::new();
        if let Some(bytes) = png
            && seq > since
        {
            content.push(png_content(&bytes));
        }
        json!({
            "content": content,
            "structuredContent": state
        })
    }

    async fn tool_open_viewport(&self) -> Value {
        self.viewport_result(0).await
    }

    async fn tool_viewport_latest(&self, args: &Value) -> Value {
        let since = args.get("since").and_then(Value::as_u64).unwrap_or(0);
        self.viewport_result(since).await
    }

    async fn tool_viewport_capture(&self, args: &Value) -> Value {
        let max_size = args.get("max_size").and_then(Value::as_i64).unwrap_or(1000);
        let auto = args.get("auto").and_then(Value::as_bool).unwrap_or(false);
        if let Err(e) = self
            .capture_and_store_viewport(max_size, if auto { "auto" } else { "user" })
            .await
        {
            return text_error(format!("Couldn't capture the viewport: {e}"));
        }
        self.viewport_result(0).await
    }

    async fn tool_viewport_pick(&self, args: &Value) -> Value {
        let seq = args.get("seq").and_then(Value::as_u64).unwrap_or(0);
        let x = args.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let y = args.get("y").and_then(Value::as_f64).unwrap_or(0.0);

        let Some(mut view) = self.viewport.view(seq) else {
            return text_error("This screenshot can't be clicked on. Press Refresh for a new one.");
        };
        if let Some(obj) = view.as_object_mut() {
            obj.insert("x".into(), json!(x));
            obj.insert("y".into(), json!(y));
        }
        let hit = match self
            .blender
            .send_command("pick_viewport_object", view.clone(), true)
            .await
        {
            Ok(v) => v,
            Err(e) => return text_error(format!("Couldn't reach Blender: {e}")),
        };
        if hit.get("mismatch").and_then(Value::as_str) == Some("file") {
            let file_name = view
                .get("file")
                .and_then(Value::as_str)
                .and_then(|p| Path::new(p).file_name())
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("an unsaved file");
            return text_error(format!(
                "This screenshot is of {file_name}, which isn't open in Blender now. Press Refresh for a new one."
            ));
        }
        if hit.get("mismatch").and_then(Value::as_str) == Some("scene") {
            let expected = view.get("scene").and_then(Value::as_str).unwrap_or("?");
            let current = hit.get("current").and_then(Value::as_str).unwrap_or("?");
            return text_error(format!(
                "This screenshot is of the scene '{expected}', but Blender is showing '{current}'. Switch back to it, or press Refresh."
            ));
        }
        let Some(obj) = hit.get("object").and_then(Value::as_object) else {
            return json!({ "content": [], "structuredContent": { "object": null } });
        };
        let name = obj.get("name").and_then(Value::as_str).unwrap_or("");
        let mut link = json!({
            "type": "resource_link",
            "uri": scene_item_uri("object", name),
            "name": name,
            "title": name,
            "mimeType": "application/json"
        });
        if let Some(detail) = obj.get("detail").and_then(Value::as_str) {
            link["description"] = json!(detail);
        }
        let mut out_obj = obj.clone();
        out_obj.insert("link".into(), link);
        json!({
            "content": [],
            "structuredContent": { "object": Value::Object(out_obj) }
        })
    }
}

enum LookError {
    Refused(String),
    Failed(String),
}

fn validate_look_view(v: &Value) -> Result<(), String> {
    if let Some(s) = v.as_str() {
        if !LOOK_ANGLES.contains(&s) {
            return Err(format!(
                "Unknown view {s:?}. Use one of {} or an [x, y, z] direction.",
                LOOK_ANGLES.join(", ")
            ));
        }
        return Ok(());
    }
    if let Some(arr) = v.as_array() {
        let nums: Vec<f64> = arr.iter().filter_map(Value::as_f64).collect();
        if nums.len() == 3 && nums.iter().any(|&n| n != 0.0) {
            return Ok(());
        }
    }
    Err(format!(
        "A view direction is three numbers, not all zero; got {v}."
    ))
}

fn look_caption(info: &Value) -> String {
    let mode = info
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("viewport");
    if mode == "image" {
        let w0 = info["original_size"][0].as_u64().unwrap_or(0);
        let h0 = info["original_size"][1].as_u64().unwrap_or(0);
        let w = info["width"].as_u64().unwrap_or(0);
        let h = info["height"].as_u64().unwrap_or(0);
        let img = info["image"].as_str().unwrap_or("");
        return format!("Image '{img}', {w0}x{h0}, shown at {w}x{h}.");
    }
    let mut parts = Vec::new();
    if mode == "angles"
        && let Some(views) = info.get("views").and_then(Value::as_array)
    {
        let labels: Vec<&str> = views.iter().filter_map(Value::as_str).collect();
        parts.push(format!(
            "Tiles left to right, top to bottom: {}.",
            labels.join(", ")
        ));
    }
    if mode == "frames"
        && let Some(frames) = info.get("frames").and_then(Value::as_array)
    {
        let labels: Vec<String> = frames.iter().map(|v| v.to_string()).collect();
        parts.push(format!(
            "Frames left to right, top to bottom: {}.",
            labels.join(", ")
        ));
    }
    if mode == "camera"
        && let Some(cam) = info.get("camera").and_then(Value::as_str)
    {
        parts.push(format!("Through camera '{cam}'."));
    }
    if mode != "viewport" {
        let size: Vec<String> = info
            .get("size")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|v| v.to_string()).collect())
            .unwrap_or_default();
        let targets = info.get("targets").and_then(Value::as_u64).unwrap_or(0);
        parts.push(format!(
            "Framed {targets} objects, {} m across, centred at {}.",
            size.join(" x "),
            info["center"]
        ));
    }
    if let Some(render) = info.get("render").and_then(Value::as_object) {
        let engine = render.get("engine").and_then(Value::as_str).unwrap_or("?");
        let samples = render
            .get("samples")
            .and_then(Value::as_u64)
            .map(|s| format!(" at {s} samples"))
            .unwrap_or_default();
        let secs = render.get("seconds").and_then(Value::as_f64).unwrap_or(0.0);
        parts.push(format!(
            "Quick render with {engine}{samples}, {secs:.1}s; a final render is cleaner."
        ));
    }
    parts.join(" ")
}

fn format_model_import_result(res: &Value, target_size: f64, is_polypizza: bool) -> String {
    if let Some(err) = res.get("error").and_then(Value::as_str) {
        return format!("Error: {err}");
    }
    if res.get("success").and_then(Value::as_bool) != Some(true) {
        let msg = res
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Unknown error");
        return format!("Failed to download model: {msg}");
    }
    let imported: Vec<&str> = res
        .get("imported_objects")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let names = if imported.is_empty() {
        "none".to_string()
    } else {
        imported.join(", ")
    };
    let mut out = format!("Successfully imported model.\nCreated objects: {names}\n");
    if is_polypizza {
        if let Some(title) = res.get("title").and_then(Value::as_str) {
            out.push_str(&format!("Title: {title}\n"));
        }
        if let Some(tris) = res.get("tri_count").filter(|v| !v.is_null()) {
            out.push_str(&format!("Tri count: {tris}\n"));
        }
    }
    if let Some(dims) = res.get("dimensions").and_then(Value::as_array)
        && dims.len() == 3
    {
        out.push_str(&format!(
            "Dimensions (X, Y, Z): {:.3} x {:.3} x {:.3} meters\n",
            dims[0].as_f64().unwrap_or(0.0),
            dims[1].as_f64().unwrap_or(0.0),
            dims[2].as_f64().unwrap_or(0.0)
        ));
    }
    if let Some(bbox) = res.get("world_bounding_box").and_then(Value::as_array)
        && bbox.len() == 2
    {
        out.push_str(&format!("Bounding box: min={}, max={}\n", bbox[0], bbox[1]));
    }
    if res.get("normalized").and_then(Value::as_bool) == Some(true) {
        let scale = res
            .get("scale_applied")
            .and_then(Value::as_f64)
            .unwrap_or(1.0);
        out.push_str(&format!(
            "Size normalized: scale factor {scale:.6} applied (target size: {target_size}m)\n"
        ));
    }
    if is_polypizza {
        let lic = res
            .get("licence")
            .and_then(Value::as_str)
            .unwrap_or("Unknown");
        out.push_str(&format!("Licence: {lic}\n"));
        if let Some(attr) = res.get("attribution").and_then(Value::as_str) {
            out.push_str(&format!(
                "Attribution: {attr}\nStored on the imported object as polypizza_attribution. Surface it to the user if the licence is CC-BY.\n"
            ));
        }
    }
    out
}

fn blender_rig_reply(object_name: &str, why: &str) -> String {
    format!(
        "Rig '{object_name}' in Blender with execute_blender_code: {why}. Nothing was charged. Follow this guide, then check the deformation with look.\n\n{}",
        guides::get("rigging")
    )
}

fn media_where(saved: &Value) -> String {
    let path = saved.get("path").and_then(Value::as_str).unwrap_or("?");
    let mut where_str = format!("saved it to {path}");
    if saved.get("temporary").and_then(Value::as_bool) == Some(true) {
        where_str.push_str(
            " (the .blend isn't saved, so it went to a temporary folder; once the user saves the .blend, new files go to a generated folder next to it)",
        );
    }
    where_str
}

fn rendered_frame(result: &Value) -> Option<String> {
    if let Some(files) = result.get("files").and_then(Value::as_array) {
        let mut frames: Vec<String> = files
            .iter()
            .filter_map(Value::as_str)
            .filter(|p| {
                let norm = p.replace('\\', "/");
                norm.contains("/frames/") && !norm.contains("/passes/")
            })
            .map(String::from)
            .collect();
        frames.sort();
        if let Some(first) = frames.into_iter().next() {
            return Some(first);
        }
    }
    result
        .get("opened")
        .and_then(Value::as_str)
        .map(String::from)
}

fn render_error_result(code: &str, message: &str, fix: &str) -> Value {
    let body = serde_json::to_string_pretty(&json!({
        "error": { "code": code, "message": message, "fix": fix }
    }))
    .unwrap_or_default();
    text_error(body)
}

fn map_renderboy_error(e: RenderBoyError) -> Value {
    match e {
        RenderBoyError::Structured(fields) => {
            let body =
                serde_json::to_string_pretty(&json!({ "error": fields })).unwrap_or_default();
            text_error(body)
        }
        other => text_error(format!("Error rendering in the cloud: {other}")),
    }
}

fn scene_item_uri(kind: &str, name: &str) -> String {
    let encoded = utf8_percent_encode(name, NON_ALPHANUMERIC).to_string();
    format!("blender://{kind}/{encoded}")
}

fn png_content(png: &[u8]) -> Value {
    json!({
        "type": "image",
        "data": base64::engine::general_purpose::STANDARD.encode(png),
        "mimeType": "image/png"
    })
}

fn text_ok(text: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": text.into() }]
    })
}

fn text_error(text: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": text.into() }],
        "isError": true
    })
}

fn file_sha256(path: &str) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Some(hex::encode(hasher.finalize()))
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[allow(dead_code)]
fn _unused_btreemap_import_guard(_: BTreeMap<String, String>) {}
