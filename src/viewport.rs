use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::config::{env_bool, ENV_APPS, ENV_OPENAI_FORMS};

pub const APPS_EXTENSION: &str = "io.modelcontextprotocol/ui";
pub const APP_MIME_TYPE: &str = "text/html;profile=mcp-app";
pub const OPENAI_ELICITATION_EXTENSION: &str = "openai/elicitation";
pub const OPENAI_ELICITATION_METHOD: &str = "openai/elicitation/create";

pub const VIEWPORT_URI: &str = "ui://mcp-for-blender/viewport-v2";
pub const VIEWPORT_TITLE: &str = "Blender Viewport";
pub const VIEWPORT_STATE_META: &str = "mcp-for-blender/viewport";

pub const AUTO_CAPTURE_QUIET_SECS: f64 = 0.8;
const KEPT_VIEWS: usize = 50;

pub const VIEWPORT_HTML: &str = include_str!("../assets/viewport.html");

const VIEWPORT_ICON_SVG: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20" viewBox="0 0 20 20" fill="currentColor">"#,
    r#"<path d="M10 2.54 16.13 6.05 10 9.57 3.87 6.05z"/>"#,
    r#"<path d="M3.4 6.95 9.57 10.47V17.5L3.4 13.98z"/>"#,
    r#"<path d="M10.47 10.47 16.6 6.95v7.03l-6.13 3.52z" opacity=".5"/></svg>"#
);

pub fn viewport_icon_json() -> Value {
    let encoded = percent_encoding::utf8_percent_encode(
        VIEWPORT_ICON_SVG,
        percent_encoding::NON_ALPHANUMERIC,
    )
    .to_string();
    json!({
        "src": format!("data:image/svg+xml,{encoded}"),
        "mimeType": "image/svg+xml",
        "sizes": ["any"]
    })
}

pub fn is_scene_changing_command(command_type: &str) -> bool {
    matches!(
        command_type,
        "execute_code"
            | "set_texture"
            | "download_polyhaven_asset"
            | "download_sketchfab_model"
            | "download_polypizza_model"
            | "import_generated_asset"
            | "import_generated_asset_hunyuan"
            | "import_generated_asset_tripo"
            | "import_generated_asset_meshy"
            | "import_worldlabs_world"
            | "import_rig_result"
    )
}

#[derive(Debug, Clone, Default)]
pub struct ClientCapabilitiesState {
    pub extensions: BTreeMap<String, Value>,
    pub has_elicitation: bool,
    pub forms_refused: bool,
    pub client_name: String,
    pub client_version: String,
}

impl ClientCapabilitiesState {
    pub fn from_initialize_params(params: &Value) -> Self {
        let mut state = Self::default();
        if let Some(info) = params.get("clientInfo").and_then(Value::as_object) {
            state.client_name = info
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("?")
                .to_string();
            state.client_version = info
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
        }
        if let Some(caps) = params.get("capabilities").and_then(Value::as_object) {
            state.has_elicitation = caps.contains_key("elicitation");
            for field in ["experimental", "extensions"] {
                if let Some(map) = caps.get(field).and_then(Value::as_object) {
                    for (k, v) in map {
                        state.extensions.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        state
    }

    pub fn supports_apps(&self) -> bool {
        if let Some(override_val) = env_bool(ENV_APPS) {
            return override_val;
        }
        self.extensions
            .keys()
            .any(|k| k == APPS_EXTENSION || k.starts_with("openai/"))
    }

    pub fn supports_openai_forms(&self) -> bool {
        if self.forms_refused {
            return false;
        }
        if let Some(override_val) = env_bool(ENV_OPENAI_FORMS) {
            return override_val;
        }
        self.extensions
            .get(OPENAI_ELICITATION_EXTENSION)
            .and_then(Value::as_object)
            .and_then(|o| o.get("form"))
            .is_some_and(Value::is_object)
    }
}

#[derive(Debug, Clone)]
pub struct PickerOption {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub thumbnail: Option<String>,
}

pub fn picker_schema(title: &str, options: &[PickerOption]) -> Value {
    let choices: Vec<Value> = options
        .iter()
        .map(|o| {
            let mut choice = serde_json::Map::new();
            choice.insert("const".into(), json!(o.id));
            choice.insert("title".into(), json!(o.title));
            if let Some(desc) = &o.description {
                choice.insert("description".into(), json!(desc));
            }
            if let Some(thumb) = &o.thumbnail {
                choice.insert("x-openai-thumbnail".into(), json!({ "src": thumb }));
            }
            Value::Object(choice)
        })
        .collect();

    json!({
        "type": "object",
        "properties": {
            "asset": {
                "type": "string",
                "title": title,
                "oneOf": choices
            }
        },
        "required": ["asset"]
    })
}

#[derive(Debug, Clone)]
pub struct PickResult {
    pub action: String,
    pub asset_id: Option<String>,
}

pub fn picked_reply(
    source: &str,
    picked: &PickResult,
    blocks: &BTreeMap<String, String>,
    full_listing: &str,
) -> String {
    if picked.action == "accept"
        && let Some(id) = &picked.asset_id
        && let Some(block) = blocks.get(id)
    {
        return format!(
            "The user picked this {source} result from a visual picker. Use it; don't search again or pick a different one unless they ask.\n\n{block}"
        );
    }
    format!(
        "These {source} results were shown to the user as a visual picker and they closed it without choosing. Don't pick one for them: ask what they'd like instead.\n\n{full_listing}"
    )
}

#[derive(Debug, Default)]
struct ViewportInner {
    seq: u64,
    png: Option<Vec<u8>>,
    captured_at: Option<f64>,
    source: Option<String>,
    origin: serde_json::Map<String, Value>,
    scene_version: u64,
    captured_scene_version: u64,
    commands_running: usize,
    last_command_at: Option<Instant>,
    views: BTreeMap<u64, Value>,
}

#[derive(Debug, Default)]
pub struct ViewportStore {
    inner: Mutex<ViewportInner>,
}

impl ViewportStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn scene_version(&self) -> u64 {
        self.inner.lock().unwrap().scene_version
    }

    pub fn put(
        &self,
        png: Vec<u8>,
        source: &str,
        view: Option<Value>,
        scene_version: Option<u64>,
        origin: serde_json::Map<String, Value>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        inner.seq += 1;
        let seq = inner.seq;
        inner.png = Some(png);
        inner.captured_at = Some(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs_f64(),
        );
        inner.source = Some(source.to_string());
        inner.origin = origin;
        inner.captured_scene_version = scene_version.unwrap_or(inner.scene_version);
        if let Some(v) = view {
            inner.views.insert(seq, v);
            while inner.views.len() > KEPT_VIEWS {
                if let Some(&oldest) = inner.views.keys().next() {
                    inner.views.remove(&oldest);
                } else {
                    break;
                }
            }
        }
    }

    pub fn view(&self, seq: u64) -> Option<Value> {
        self.inner.lock().unwrap().views.get(&seq).cloned()
    }

    pub fn command_started(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.commands_running += 1;
    }

    pub fn command_finished(&self, command_type: &str) {
        let mut inner = self.inner.lock().unwrap();
        inner.commands_running = inner.commands_running.saturating_sub(1);
        inner.last_command_at = Some(Instant::now());
        if is_scene_changing_command(command_type) {
            inner.scene_version += 1;
        }
    }

    pub fn snapshot(&self, addon_outdated: bool) -> (Value, Option<Vec<u8>>) {
        let inner = self.inner.lock().unwrap();
        let quiet = inner.commands_running == 0
            && inner
                .last_command_at
                .map(|t| t.elapsed() >= Duration::from_secs_f64(AUTO_CAPTURE_QUIET_SECS))
                .unwrap_or(true);
        let state = json!({
            "seq": inner.seq,
            "captured_at": inner.captured_at,
            "source": inner.source,
            "file": inner.origin.get("file").cloned().unwrap_or(Value::Null),
            "scene": inner.origin.get("scene").cloned().unwrap_or(Value::Null),
            "scene_count": inner.origin.get("scene_count").cloned().unwrap_or(Value::Null),
            "pickable": inner.views.contains_key(&inner.seq),
            "stale": inner.scene_version > inner.captured_scene_version,
            "blender_quiet": quiet,
            "addon_outdated": addon_outdated,
        });
        (state, inner.png.clone())
    }
}
