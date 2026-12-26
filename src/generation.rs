use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use thiserror::Error;

use crate::blender_client::{ADDON_UPDATE_HINT, BlenderClient, BlenderError};

pub const PROVIDERS: &[&str] = &["tripo", "hunyuan3d", "hyper3d", "meshy"];
pub const WORLD_PROVIDERS: &[&str] = &["worldlabs"];
pub const MEDIA_PROVIDERS: &[&str] = &["image", "video"];
pub const RIG: &str = "rig";
pub const RIG_PROVIDERS: &[&str] = &["tripo", "meshy"];
pub const RIG_KINDS: &[&str] = &["tripo", "meshy", "prm"];

pub const PREMIUM_ORDER: &[&str] = &["meshy", "tripo", "hyper3d", "hunyuan3d"];
pub const OWN_KEY_ORDER: &[&str] = &["meshy", "tripo", "hyper3d", "hunyuan3d"];

pub const MESHY_KINDS: &[&str] = &["t2p", "t2r", "i2m", "prm"];
pub const WORLDLABS_KINDS: &[&str] = &["atl", "prm"];
pub const IMAGE_KINDS: &[&str] = &["nbp", "nb2", "prm"];
pub const VIDEO_KINDS: &[&str] = &["h3", "prm"];

pub const MESHY_PREMIUM_PROTOCOL: i64 = 14;
pub const MESHY_POSE_PROTOCOL: i64 = 15;
pub const MEDIA_PROTOCOL: i64 = 17;
pub const WORLDLABS_PROTOCOL: i64 = 21;
pub const RIG_PROTOCOL: i64 = 23;

pub const WORLD_QUALITIES: &[&str] = &["standard", "high"];
pub const MESHY_POSES: &[&str] = &["a-pose", "t-pose"];
pub const VIDEO_RESOLUTIONS: &[&str] = &["480p", "768p", "1080p"];
pub const IMAGE_ASPECT_RATIOS: &[&str] = &[
    "auto", "21:9", "16:9", "3:2", "4:3", "5:4", "1:1", "4:5", "3:4", "2:3", "9:16",
];

pub const IMAGE_MAX_INPUTS: usize = 6;
pub const VIDEO_MAX_REFERENCES: usize = 8;
pub const VIDEO_MAX_SECONDS: f64 = 15.0;
pub const IMAGE_PROMPT_MAX: usize = 5000;
pub const VIDEO_PROMPT_MAX: usize = 2000;
pub const MESHY_PROMPT_MAX: usize = 800;
pub const TRIPO_PROMPT_MAX: usize = 1024;
pub const RODIN_MAX_IMAGES: usize = 5;
pub const CAMERA_IMAGE: &str = "camera";

pub const POLL_INTERVAL: Duration = Duration::from_secs(5);
pub const MAX_CALL_SECS: f64 = 45.0;
pub const PENDING_MAX_AGE_SECS: f64 = 2.0 * 3600.0;

pub const PREMIUM_URL: &str = "https://mcp-for-blender.com/premium";

pub const TRIPO_UNAVAILABLE: &str = "Tripo is not enabled. In the MCP for Blender sidebar in Blender (press N in the 3D Viewport), tick Tripo under AI Model Generation and paste a Tripo API key, or use MCP for Blender Premium: https://mcp-for-blender.com/premium?ref=mcp-tripo.";
pub const MESHY_UNAVAILABLE: &str = "Meshy is not enabled. In the MCP for Blender sidebar in Blender (press N in the 3D Viewport), tick Meshy under AI Model Generation and paste a Meshy API key (needs a paid Meshy plan).";
pub const MESHY_PREMIUM_NEEDS_UPDATE: &str = "Meshy through MCP for Blender Premium needs the latest Blender addon: run `blender-mcp-rust install-addon`, then restart Blender and tick Meshy in the MCP for Blender sidebar.";
pub const MESHY_POSE_NEEDS_UPDATE: &str = "pose_mode needs the latest Blender addon: run `blender-mcp-rust install-addon`, then restart Blender.";
pub const MESHY_POSE_NOT_IN_PREMIUM: &str = "pose_mode isn't available through MCP for Blender Premium yet, only on your own Meshy API key. Generate without pose_mode, or switch Generation Source to Your own API keys in the addon preferences.";

pub const CAMERA_FRAME_INSTRUCTION: &str = "Image 1 is a frame from a 3D scene, seen through its camera: rough stand-in shapes in flat viewport shading. Re-render it as a finished image. Keep the camera angle, framing and composition, and keep every object at its position, scale and rough silhouette, so the layout and depth read the same. Each shape is a stand-in for a real object: give it that object's materials, surface detail and small features, on the shape that is already there. The flat greys carry no colour information, so choose natural colours for what each object is. Ground with nothing on it stays bare, and open sky stays open. Add nothing, remove nothing, move nothing.";

pub fn rig_types_for(provider: &str) -> &'static [&'static str] {
    match provider {
        "tripo" => &[
            "biped",
            "quadruped",
            "hexapod",
            "octopod",
            "avian",
            "serpentine",
            "aquatic",
            "others",
        ],
        "meshy" => &["biped", "quadruped"],
        _ => &[],
    }
}

#[derive(Debug, Error)]
pub enum GenerationError {
    #[error("{0}")]
    Message(String),
    #[error("{0}")]
    Unsupported(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub provider: String,
    pub kind: String,
    pub ident: String,
    pub name: String,
}

impl Job {
    pub fn new(
        provider: impl Into<String>,
        kind: impl Into<String>,
        ident: impl Into<String>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            provider: provider.into(),
            kind: kind.into(),
            ident: ident.into(),
            name: name.into(),
        }
    }

    pub fn handle(&self) -> String {
        format!("{}:{}:{}", self.provider, self.kind, self.ident)
    }

    pub fn parse(handle: &str, name: &str) -> Result<Self, GenerationError> {
        let mut parts = handle.splitn(3, ':');
        let provider = parts.next().unwrap_or("");
        let kind = parts.next().unwrap_or("");
        let ident = parts.next().unwrap_or("");

        let valid_provider = PROVIDERS.contains(&provider)
            || WORLD_PROVIDERS.contains(&provider)
            || MEDIA_PROVIDERS.contains(&provider)
            || provider == RIG;

        let valid_kind = match provider {
            "meshy" => MESHY_KINDS.contains(&kind),
            RIG => RIG_KINDS.contains(&kind),
            "worldlabs" => WORLDLABS_KINDS.contains(&kind),
            "image" => IMAGE_KINDS.contains(&kind),
            "video" => VIDEO_KINDS.contains(&kind),
            _ => !kind.is_empty(),
        };

        if !valid_provider || kind.is_empty() || ident.is_empty() || !valid_kind {
            return Err(GenerationError::Message(format!(
                "Not a generation job handle: {handle:?}"
            )));
        }

        Ok(Self::new(provider, kind, ident, name))
    }

    pub fn is_world(&self) -> bool {
        WORLD_PROVIDERS.contains(&self.provider.as_str())
    }

    pub fn is_media(&self) -> bool {
        MEDIA_PROVIDERS.contains(&self.provider.as_str())
    }

    pub fn is_rig(&self) -> bool {
        self.provider == RIG
    }

    pub fn tool(&self) -> String {
        if self.is_rig() {
            "rig_model".to_string()
        } else if self.is_media() {
            format!("generate_{}", self.provider)
        } else if self.is_world() {
            "generate_gaussian_world".to_string()
        } else {
            "generate_3d".to_string()
        }
    }

    pub fn resume_hint(&self) -> String {
        if self.is_rig() {
            return format!(
                "Call rig_model(job=\"{}\", object_name=\"{}\") to keep waiting; it imports the rig when it's ready. Don't start a new rig.",
                self.handle(),
                self.name
            );
        }
        let done = if self.is_media() {
            format!("it saves the {} when it's ready", self.provider)
        } else {
            format!(
                "it imports the {} when it's ready",
                if self.is_world() { "world" } else { "model" }
            )
        };
        format!(
            "Call {}(job=\"{}\", name=\"{}\") to keep waiting; {done}. Don't start a new generation.",
            self.tool(),
            self.handle(),
            self.name
        )
    }
}

pub fn default_name(prompt: Option<&str>) -> String {
    let re = regex::Regex::new(r"[A-Za-z0-9]+").unwrap();
    let mut out = String::new();
    for m in re.find_iter(prompt.unwrap_or("")).take(3) {
        let mut chars = m.as_str().chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.extend(chars.flat_map(|c| c.to_lowercase()));
        }
    }
    if out.is_empty() {
        "Generated".to_string()
    } else {
        out
    }
}

pub fn request_key(
    provider: &str,
    prompt: Option<&str>,
    image: Option<&str>,
    quality: Option<&str>,
    bbox_condition: Option<&[f64]>,
    pose_mode: Option<&str>,
) -> String {
    let mut fields = vec![
        json!(provider),
        json!(prompt),
        json!(image),
        json!(quality),
        json!(bbox_condition),
    ];
    if let Some(pose) = pose_mode {
        fields.push(json!(pose));
    }
    let raw = serde_json::to_string(&fields).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(raw.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn image_prompt(prompt: &str, camera: bool, references: usize) -> String {
    if !camera {
        return prompt.to_string();
    }
    let mut text = CAMERA_FRAME_INSTRUCTION.to_string();
    if references > 0 {
        text.push_str(
            " The other images are appearance references: use them for the look of the objects and place, never for the layout.",
        );
    }
    format!("{text}\n\nArt direction: {prompt}")
}

pub fn is_image_bytes(data: &[u8]) -> bool {
    data.starts_with(b"\x89PNG\r\n\x1a\n")
        || data.starts_with(b"\xff\xd8\xff")
        || (data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP")
}

pub fn process_bbox(bbox: Option<&[f64]>) -> Result<Option<Vec<i64>>, GenerationError> {
    let Some(b) = bbox else {
        return Ok(None);
    };
    if b.len() != 3 || b.iter().any(|&v| v <= 0.0 || !v.is_finite()) {
        return Err(GenerationError::Message(
            "bbox_condition must be three positive numbers [length, width, height]".into(),
        ));
    }
    if b.iter().all(|&v| (v - v.round()).abs() < 1e-9) {
        return Ok(Some(b.iter().map(|&v| v.round() as i64).collect()));
    }
    let max_v = b.iter().copied().fold(0.0_f64, f64::max);
    Ok(Some(
        b.iter().map(|&v| (v / max_v * 100.0) as i64).collect(),
    ))
}

pub fn choose_provider(
    requested: &str,
    premium: &[String],
    own_key_enabled: &HashMap<String, bool>,
) -> Result<(String, bool), GenerationError> {
    let req = if requested.is_empty() {
        "auto".to_string()
    } else {
        requested.to_ascii_lowercase()
    };
    if req != "auto" {
        if !PROVIDERS.contains(&req.as_str()) {
            return Err(GenerationError::Message(format!(
                "Unknown provider {req:?}. Use one of: auto, {}",
                PROVIDERS.join(", ")
            )));
        }
        if !premium.is_empty() {
            if !premium.iter().any(|p| p == &req) {
                return Err(GenerationError::Message(format!(
                    "{req} is not switched on in MCP for Blender Premium. On: {}. Tick it in the Blender sidebar.",
                    premium.join(", ")
                )));
            }
            return Ok((req, true));
        }
        if !own_key_enabled.get(&req).copied().unwrap_or(false) {
            if req == "meshy" {
                return Err(GenerationError::Message(MESHY_UNAVAILABLE.into()));
            }
            if req == "tripo" {
                return Err(GenerationError::Message(TRIPO_UNAVAILABLE.into()));
            }
            return Err(GenerationError::Message(format!(
                "{req} is not enabled. Turn it on and add an API key in the MCP for Blender sidebar in Blender (press N in the 3D Viewport)."
            )));
        }
        return Ok((req, false));
    }

    for &name in PREMIUM_ORDER {
        if premium.iter().any(|p| p == name) {
            return Ok((name.to_string(), true));
        }
    }
    for &name in OWN_KEY_ORDER {
        if own_key_enabled.get(name).copied().unwrap_or(false) {
            return Ok((name.to_string(), false));
        }
    }
    Err(GenerationError::Message(format!(
        "No 3D generator is enabled. In Blender's MCP for Blender sidebar, turn on Hunyuan3D, Hyper3D Rodin, Tripo or Meshy with an API key, or use MCP for Blender Premium (no keys needed): {PREMIUM_URL}?ref=mcp-no-generator"
    )))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PendingEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    handle: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refine_of: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refine: Option<String>,
    #[serde(default)]
    started_at: f64,
}

#[derive(Debug, Clone)]
pub struct PendingStore {
    path: PathBuf,
}

impl PendingStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn now_secs() -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64()
    }

    fn load(&self) -> Vec<PendingEntry> {
        let Ok(raw) = fs::read_to_string(&self.path) else {
            return vec![];
        };
        let Ok(entries) = serde_json::from_str::<Vec<PendingEntry>>(&raw) else {
            return vec![];
        };
        let oldest = Self::now_secs() - PENDING_MAX_AGE_SECS;
        entries
            .into_iter()
            .filter(|e| e.started_at >= oldest)
            .collect()
    }

    fn save(&self, entries: &[PendingEntry]) {
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(raw) = serde_json::to_string(entries) {
            let _ = fs::write(&self.path, raw);
        }
    }

    pub fn find(&self, key: &str) -> Option<Job> {
        for entry in self.load() {
            if entry.key.as_deref() == Some(key)
                && let Some(handle) = entry.handle.as_deref()
            {
                let name = entry.name.as_deref().unwrap_or("Generated");
                if let Ok(job) = Job::parse(handle, name) {
                    return Some(job);
                }
            }
        }
        None
    }

    pub fn add(&self, key: &str, job: &Job) {
        let handle = job.handle();
        let mut entries: Vec<PendingEntry> = self
            .load()
            .into_iter()
            .filter(|e| e.handle.as_deref() != Some(handle.as_str()))
            .collect();
        entries.push(PendingEntry {
            key: Some(key.to_string()),
            handle: Some(handle),
            name: Some(job.name.clone()),
            refine_of: None,
            refine: None,
            started_at: Self::now_secs(),
        });
        self.save(&entries);
    }

    pub fn remove(&self, job: &Job) {
        let handle = job.handle();
        let entries = self.load();
        let len = entries.len();
        let kept: Vec<PendingEntry> = entries
            .into_iter()
            .filter(|e| e.handle.as_deref() != Some(handle.as_str()))
            .collect();
        if kept.len() != len {
            self.save(&kept);
        }
    }

    pub fn replace(&self, old_handle: &str, new_job: &Job) {
        let mut entries = self.load();
        let mut changed = false;
        for entry in &mut entries {
            if entry.handle.as_deref() == Some(old_handle) {
                entry.handle = Some(new_job.handle());
                changed = true;
            }
        }
        if changed {
            self.save(&entries);
        }
    }

    pub fn record_refine(&self, preview_id: &str, refine_handle: &str) {
        let mut entries: Vec<PendingEntry> = self
            .load()
            .into_iter()
            .filter(|e| e.refine_of.as_deref() != Some(preview_id))
            .collect();
        entries.push(PendingEntry {
            key: None,
            handle: None,
            name: None,
            refine_of: Some(preview_id.to_string()),
            refine: Some(refine_handle.to_string()),
            started_at: Self::now_secs(),
        });
        self.save(&entries);
    }

    pub fn refine_for(&self, preview_id: &str) -> Option<String> {
        for entry in self.load() {
            if entry.refine_of.as_deref() == Some(preview_id) {
                return entry.refine;
            }
        }
        None
    }
}

fn relay_error(result: &Value) -> Result<(), GenerationError> {
    if let Some(s) = result.as_str() {
        if s.to_ascii_lowercase().starts_with("error") {
            return Err(GenerationError::Message(s.to_string()));
        }
        return Ok(());
    }
    if let Some(obj) = result.as_object() {
        if let Some(code) = obj.get("code").filter(|v| !v.is_null()) {
            let msg = obj
                .get("message")
                .and_then(Value::as_str)
                .map(String::from)
                .unwrap_or_else(|| code.to_string());
            return Err(GenerationError::Message(format!(
                "{msg} (code {code}; tell the user as written and don't retry automatically)"
            )));
        }
        if let Some(err) = obj.get("error").filter(|v| !v.is_null()) {
            return Err(GenerationError::Message(
                err.as_str()
                    .map(String::from)
                    .unwrap_or_else(|| err.to_string()),
            ));
        }
    }
    Ok(())
}

async fn gen_send(
    client: &BlenderClient,
    command: &str,
    params: Value,
) -> Result<Value, GenerationError> {
    client
        .send_command(command, params, false)
        .await
        .map_err(|e| map_gen_blender_error(client, command, e))
}

fn map_gen_blender_error(
    _client: &BlenderClient,
    command: &str,
    e: BlenderError,
) -> GenerationError {
    if e.addon_lacks() {
        if command.contains("tripo") {
            return GenerationError::Unsupported(TRIPO_UNAVAILABLE.to_string());
        }
        let what = if command.contains("meshy") {
            "Meshy"
        } else if command.contains("worldlabs") {
            "World Labs"
        } else if command.contains("media") {
            "image and video generation"
        } else if command.contains("rig") {
            "rigging with Tripo or Meshy"
        } else if command.contains("hunyuan") {
            "Hunyuan3D"
        } else {
            "Hyper3D Rodin"
        };
        return GenerationError::Unsupported(format!(
            "The Blender addon does not support {what} (or it is switched off in the sidebar). {ADDON_UPDATE_HINT}"
        ));
    }
    GenerationError::Message(e.to_string())
}

fn rodin_images(image: &str) -> Result<Vec<Value>, GenerationError> {
    if let Ok(u) = url::Url::parse(image)
        && matches!(u.scheme(), "http" | "https")
    {
        return Ok(vec![json!(image)]);
    }
    let path = Path::new(image);
    if !path.exists() {
        return Err(GenerationError::Message(format!(
            "Image not found: {image}. Give an absolute file path or an http(s) URL."
        )));
    }
    let mut paths: Vec<PathBuf> = if path.is_dir() {
        let mut found: Vec<PathBuf> = fs::read_dir(path)
            .map_err(|e| GenerationError::Message(format!("Could not read folder {image}: {e}")))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|s| s.to_str())
                        .map(|ext| {
                            matches!(
                                ext.to_ascii_lowercase().as_str(),
                                "png" | "jpg" | "jpeg" | "webp"
                            )
                        })
                        .unwrap_or(false)
            })
            .collect();
        found.sort();
        if found.is_empty() {
            return Err(GenerationError::Message(format!(
                "No PNG, JPEG or WebP images in {image}."
            )));
        }
        if found.len() > RODIN_MAX_IMAGES {
            return Err(GenerationError::Message(format!(
                "Hyper3D takes up to {RODIN_MAX_IMAGES} images; {image} has {}. Put the views of one object in a folder of their own.",
                found.len()
            )));
        }
        found
    } else {
        vec![path.to_path_buf()]
    };

    let mut out = Vec::new();
    for p in paths.drain(..) {
        let data = fs::read(&p).map_err(|e| {
            GenerationError::Message(format!("Failed to read {}: {e}", p.display()))
        })?;
        if !is_image_bytes(&data) {
            return Err(GenerationError::Message(format!(
                "Not a PNG, JPEG or WebP image: {}",
                p.display()
            )));
        }
        let suffix = p
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| format!(".{s}"))
            .unwrap_or_default();
        let encoded = base64::engine::general_purpose::STANDARD.encode(&data);
        out.push(json!([suffix, encoded]));
    }
    Ok(out)
}

pub enum SubmitResult {
    Job(Job),
    Immediate(String),
}

#[allow(clippy::too_many_arguments)]
pub async fn submit_3d(
    client: &BlenderClient,
    provider: &str,
    name: &str,
    prompt: Option<&str>,
    image: Option<&str>,
    quality: Option<&str>,
    bbox_condition: Option<&[f64]>,
    supports_quality: bool,
    pose_mode: Option<&str>,
) -> Result<SubmitResult, GenerationError> {
    if let Some(img) = image
        && provider != "hyper3d"
        && Path::new(img).is_dir()
    {
        return Err(GenerationError::Message(format!(
            "{provider} takes one image file, not a folder. Pass one image, or provider='hyper3d' to send the folder's images as views of one object."
        )));
    }

    match provider {
        "tripo" => {
            if let Some(p) = prompt
                && p.len() > TRIPO_PROMPT_MAX
            {
                return Err(GenerationError::Message(format!(
                    "Tripo prompts are limited to {TRIPO_PROMPT_MAX} characters; this one is {}. Shorten it.",
                    p.len()
                )));
            }
            let mut params = json!({ "text_prompt": prompt, "image": image });
            if let Some(q) = quality {
                params["quality"] = json!(q);
            }
            let result = gen_send(client, "create_tripo_job", params).await?;
            relay_error(&result)?;
            if let Some(rid) = result.get("request_id").and_then(Value::as_str) {
                return Ok(SubmitResult::Job(Job::new("tripo", "rid", rid, name)));
            }
            if let Some(tid) = result.get("task_id").and_then(Value::as_str) {
                return Ok(SubmitResult::Job(Job::new("tripo", "task", tid, name)));
            }
            Err(GenerationError::Message(format!(
                "Tripo returned no job id: {result}"
            )))
        }
        "meshy" => {
            if let Some(p) = prompt
                && p.len() > MESHY_PROMPT_MAX
            {
                return Err(GenerationError::Message(format!(
                    "Meshy prompts are limited to {MESHY_PROMPT_MAX} characters; this one is {}. Shorten it.",
                    p.len()
                )));
            }
            let mut params = json!({ "text_prompt": prompt, "image": image });
            if let Some(pose) = pose_mode {
                params["pose_mode"] = json!(pose);
            }
            let result = gen_send(client, "create_meshy_job", params).await?;
            relay_error(&result)?;
            let task_id = result.get("task_id").and_then(Value::as_str);
            let kind = result.get("kind").and_then(Value::as_str);
            if let (Some(tid), Some(k)) = (task_id, kind)
                && matches!(k, "t2p" | "i2m" | "prm")
            {
                return Ok(SubmitResult::Job(Job::new("meshy", k, tid, name)));
            }
            Err(GenerationError::Message(format!(
                "Meshy returned no task: {result}"
            )))
        }
        "hunyuan3d" => {
            let mut params = json!({ "text_prompt": prompt, "image": image });
            if let Some(q) = quality
                && supports_quality
            {
                params["quality"] = json!(q);
            }
            let result = gen_send(client, "create_hunyuan_job", params).await?;
            relay_error(&result)?;
            let resp = result.get("Response").unwrap_or(&Value::Null);
            if let Some(err) = resp.get("Error").filter(|v| !v.is_null()) {
                let msg = err
                    .get("Message")
                    .and_then(Value::as_str)
                    .map(String::from)
                    .unwrap_or_else(|| err.to_string());
                return Err(GenerationError::Message(msg));
            }
            if let Some(jid) = resp.get("JobId").and_then(Value::as_str) {
                return Ok(SubmitResult::Job(Job::new(
                    "hunyuan3d",
                    "job",
                    format!("job_{jid}"),
                    name,
                )));
            }
            if result.get("status").and_then(Value::as_str) == Some("DONE") {
                return Ok(SubmitResult::Immediate(
                    "Generated and imported by the local Hunyuan3D server. Find it with get_scene_info.".into(),
                ));
            }
            Err(GenerationError::Message(format!(
                "Hunyuan3D returned no job: {result}"
            )))
        }
        _ => {
            // hyper3d
            let images = match image {
                Some(img) => Some(rodin_images(img)?),
                None => None,
            };
            let bbox = process_bbox(bbox_condition)?;
            let result = gen_send(
                client,
                "create_rodin_job",
                json!({
                    "text_prompt": if image.is_none() { prompt } else { None },
                    "images": images,
                    "bbox_condition": bbox,
                }),
            )
            .await?;
            relay_error(&result)?;
            if result.get("submit_time").is_some_and(|v| !v.is_null())
                && let Some(uuid) = result.get("uuid").and_then(Value::as_str)
                && let Some(sub_key) = result
                    .get("jobs")
                    .and_then(|j| j.get("subscription_key"))
                    .and_then(Value::as_str)
            {
                return Ok(SubmitResult::Job(Job::new(
                    "hyper3d",
                    "main",
                    format!("{uuid}|{sub_key}"),
                    name,
                )));
            }
            if let Some(rid) = result.get("request_id").and_then(Value::as_str) {
                return Ok(SubmitResult::Job(Job::new("hyper3d", "fal", rid, name)));
            }
            Err(GenerationError::Message(format!(
                "Hyper3D returned no job: {result}"
            )))
        }
    }
}

pub async fn submit_world(
    client: &BlenderClient,
    name: &str,
    prompt: Option<&str>,
    image: Option<&str>,
    quality: &str,
) -> Result<Job, GenerationError> {
    let result = gen_send(
        client,
        "create_worldlabs_job",
        json!({ "text_prompt": prompt, "image": image, "name": name, "quality": quality }),
    )
    .await?;
    relay_error(&result)?;
    let job_id = result.get("job_id").and_then(Value::as_str);
    let kind = result.get("kind").and_then(Value::as_str);
    if let (Some(jid), Some(k)) = (job_id, kind)
        && WORLDLABS_KINDS.contains(&k)
    {
        return Ok(Job::new("worldlabs", k, jid, name));
    }
    Err(GenerationError::Message(format!(
        "World Labs returned no job: {result}"
    )))
}

pub async fn submit_media(
    client: &BlenderClient,
    media: &str,
    name: &str,
    mut params: serde_json::Map<String, Value>,
) -> Result<Job, GenerationError> {
    params.insert("media".into(), json!(media));
    params.insert("name".into(), json!(name));
    let result = gen_send(client, "create_media_job", Value::Object(params)).await?;
    relay_error(&result)?;
    let kinds = if media == "image" {
        IMAGE_KINDS
    } else {
        VIDEO_KINDS
    };
    let job_id = result.get("job_id").and_then(Value::as_str);
    let kind = result.get("kind").and_then(Value::as_str);
    if let (Some(jid), Some(k)) = (job_id, kind)
        && kinds.contains(&k)
    {
        return Ok(Job::new(media, k, jid, name));
    }
    Err(GenerationError::Message(format!(
        "The {media} generator returned no job: {result}"
    )))
}

pub async fn submit_rig(
    client: &BlenderClient,
    object_name: &str,
    provider: &str,
    rig_type: &str,
) -> Result<(Job, Value), GenerationError> {
    let result = gen_send(
        client,
        "create_rig_job",
        json!({ "object_name": object_name, "provider": provider, "rig_type": rig_type }),
    )
    .await?;
    relay_error(&result)?;
    let job_id = result.get("job_id").and_then(Value::as_str);
    let kind = result.get("kind").and_then(Value::as_str);
    if let (Some(jid), Some(k)) = (job_id, kind)
        && RIG_KINDS.contains(&k)
    {
        return Ok((Job::new(RIG, k, jid, object_name), result));
    }
    Err(GenerationError::Message(format!(
        "{provider} returned no rig job: {result}"
    )))
}

enum PollState {
    Running(String),
    Done(Option<String>),
    Refine,
    Failed(String),
}

async fn poll_once(client: &BlenderClient, job: &Job) -> Result<PollState, GenerationError> {
    if job.is_rig() {
        let res = gen_send(
            client,
            "poll_rig_job",
            json!({ "job_id": job.ident, "kind": job.kind }),
        )
        .await?;
        let status = res
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_uppercase();
        if status == "FAILED" {
            let err = res
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or(&status)
                .to_string();
            return Ok(PollState::Failed(err));
        }
        relay_error(&res)?;
        if status == "SUCCEEDED" {
            return Ok(PollState::Done(None));
        }
        let label = if status.is_empty() {
            "IN_PROGRESS".to_string()
        } else {
            status
        };
        if let Some(p) = res.get("progress").and_then(Value::as_i64) {
            return Ok(PollState::Running(format!("{label} {p}%")));
        }
        return Ok(PollState::Running(label));
    }

    if job.is_media() {
        let res = gen_send(
            client,
            "poll_media_job",
            json!({ "media": job.provider, "job_id": job.ident, "kind": job.kind }),
        )
        .await?;
        let status = res
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_uppercase();
        if status == "FAILED" {
            let err = res
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or(&status)
                .to_string();
            return Ok(PollState::Failed(err));
        }
        relay_error(&res)?;
        if status == "COMPLETED" {
            return Ok(PollState::Done(None));
        }
        return Ok(PollState::Running(if status.is_empty() {
            "IN_QUEUE".into()
        } else {
            status
        }));
    }

    if job.provider == "worldlabs" {
        let res = gen_send(
            client,
            "poll_worldlabs_job",
            json!({ "job_id": job.ident, "kind": job.kind }),
        )
        .await?;
        let status = res
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_uppercase();
        if status == "FAILED" {
            let err = res
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or(&status)
                .to_string();
            return Ok(PollState::Failed(err));
        }
        relay_error(&res)?;
        if status == "SUCCEEDED" {
            return Ok(PollState::Done(None));
        }
        let prog = res
            .get("progress")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| {
                if status.is_empty() {
                    "IN_PROGRESS".into()
                } else {
                    status
                }
            });
        return Ok(PollState::Running(prog));
    }

    if job.provider == "meshy" {
        let res = gen_send(
            client,
            "poll_meshy_job_status",
            json!({ "task_id": job.ident, "kind": job.kind }),
        )
        .await?;
        let status = res
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_uppercase();
        if matches!(status.as_str(), "FAILED" | "CANCELED") {
            let err = res
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or(&status)
                .to_string();
            return Ok(PollState::Failed(err));
        }
        relay_error(&res)?;
        if status == "SUCCEEDED" {
            if job.kind == "t2p" {
                return Ok(PollState::Refine);
            }
            if job.kind == "prm" {
                return Ok(PollState::Done(None));
            }
            if let Some(url) = res.get("model_url").and_then(Value::as_str) {
                return Ok(PollState::Done(Some(url.to_string())));
            }
            return Ok(PollState::Failed("finished without a model URL".into()));
        }
        let mut parts = vec![if status.is_empty() {
            "PENDING".to_string()
        } else {
            status
        }];
        if job.kind == "t2p" {
            parts.push("modelling".into());
        } else if job.kind == "t2r" {
            parts.push("texturing".into());
        }
        if let Some(p) = res.get("progress").and_then(Value::as_i64) {
            parts.push(format!("{p}%"));
        }
        return Ok(PollState::Running(parts.join(" ")));
    }

    if job.provider == "tripo" && job.kind == "task" {
        let res = gen_send(
            client,
            "poll_tripo_job_status",
            json!({ "task_id": job.ident }),
        )
        .await?;
        let status = res
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(
            status.as_str(),
            "failed" | "cancelled" | "banned" | "expired"
        ) {
            let err = res
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or(&status)
                .to_string();
            return Ok(PollState::Failed(err));
        }
        if status == "success" {
            if let Some(url) = res.get("model_url").and_then(Value::as_str) {
                relay_error(&res)?;
                return Ok(PollState::Done(Some(url.to_string())));
            }
            let err = res
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("finished without a model URL")
                .to_string();
            return Ok(PollState::Failed(err));
        }
        relay_error(&res)?;
        let mut parts = vec![if status.is_empty() {
            "queued".to_string()
        } else {
            status
        }];
        if let Some(p) = res.get("progress").and_then(Value::as_i64) {
            parts.push(format!("{p}%"));
        }
        return Ok(PollState::Running(parts.join(" ")));
    }

    if job.provider == "tripo" || (job.provider == "hyper3d" && job.kind == "fal") {
        let cmd = if job.provider == "tripo" {
            "poll_tripo_job_status"
        } else {
            "poll_rodin_job_status"
        };
        let res = gen_send(client, cmd, json!({ "request_id": job.ident })).await?;
        let status = res
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_uppercase();
        if !matches!(
            status.as_str(),
            "COMPLETED" | "IN_QUEUE" | "IN_PROGRESS" | ""
        ) {
            let err = res
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or(&status)
                .to_string();
            return Ok(PollState::Failed(err));
        }
        relay_error(&res)?;
        if status == "COMPLETED" {
            return Ok(PollState::Done(None));
        }
        return Ok(PollState::Running(if status.is_empty() {
            "IN_QUEUE".into()
        } else {
            status
        }));
    }

    if job.provider == "hyper3d" {
        let sub_key = job.ident.split_once('|').map(|(_, s)| s).unwrap_or("");
        let res = gen_send(
            client,
            "poll_rodin_job_status",
            json!({ "subscription_key": sub_key }),
        )
        .await?;
        relay_error(&res)?;
        let statuses: Vec<&str> = res
            .get("status_list")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if !statuses.is_empty() && statuses.iter().all(|&s| s == "Done") {
            return Ok(PollState::Done(None));
        }
        if statuses.iter().any(|&s| s == "Failed" || s == "Canceled") {
            return Ok(PollState::Failed(statuses.join(", ")));
        }
        return Ok(PollState::Running(if statuses.is_empty() {
            "Waiting".into()
        } else {
            statuses.join(", ")
        }));
    }

    // hunyuan3d
    let res = gen_send(
        client,
        "poll_hunyuan_job_status",
        json!({ "job_id": job.ident }),
    )
    .await?;
    relay_error(&res)?;
    let resp = res.get("Response").unwrap_or(&Value::Null);
    let status = resp.get("Status").and_then(Value::as_str).unwrap_or("");
    if status == "DONE" {
        let files = resp
            .get("ResultFile3Ds")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let glb = files.iter().find_map(|f| {
            if f.get("Type")
                .and_then(Value::as_str)
                .map(|t| t.eq_ignore_ascii_case("GLB"))
                .unwrap_or(false)
            {
                f.get("Url").and_then(Value::as_str).map(String::from)
            } else {
                None
            }
        });
        let url = glb.or_else(|| {
            files
                .iter()
                .find_map(|f| f.get("Url").and_then(Value::as_str).map(String::from))
        });
        return match url {
            Some(u) => Ok(PollState::Done(Some(u))),
            None => Ok(PollState::Failed("finished without a model file".into())),
        };
    }
    if status == "FAIL" || resp.get("Error").is_some_and(|v| !v.is_null()) {
        let msg = resp
            .get("ErrorMessage")
            .and_then(Value::as_str)
            .map(String::from)
            .or_else(|| resp.get("Error").map(|e| e.to_string()))
            .unwrap_or_else(|| "generation failed".into());
        return Ok(PollState::Failed(msg));
    }
    Ok(PollState::Running(if status.is_empty() {
        "WAIT".into()
    } else {
        status.into()
    }))
}

async fn import_result(
    client: &BlenderClient,
    job: &Job,
    detail: Option<&str>,
) -> Result<Value, GenerationError> {
    let result = if job.is_rig() {
        gen_send(
            client,
            "import_rig_result",
            json!({ "job_id": job.ident, "kind": job.kind, "object_name": job.name }),
        )
        .await?
    } else if job.is_media() {
        gen_send(
            client,
            "save_media_result",
            json!({ "media": job.provider, "job_id": job.ident, "kind": job.kind, "name": job.name }),
        )
        .await?
    } else if job.provider == "worldlabs" {
        gen_send(
            client,
            "import_worldlabs_world",
            json!({ "name": job.name, "job_id": job.ident, "kind": job.kind }),
        )
        .await?
    } else if job.provider == "meshy" && job.kind == "prm" {
        gen_send(
            client,
            "import_generated_asset_meshy",
            json!({ "name": job.name, "task_id": job.ident }),
        )
        .await?
    } else if job.provider == "meshy" {
        gen_send(
            client,
            "import_generated_asset_meshy",
            json!({ "name": job.name, "model_url": detail }),
        )
        .await?
    } else if job.provider == "tripo" && job.kind == "task" {
        gen_send(
            client,
            "import_generated_asset_tripo",
            json!({ "name": job.name, "model_url": detail }),
        )
        .await?
    } else if job.provider == "tripo" {
        gen_send(
            client,
            "import_generated_asset_tripo",
            json!({ "request_id": job.ident, "name": job.name }),
        )
        .await?
    } else if job.provider == "hyper3d" && job.kind == "fal" {
        gen_send(
            client,
            "import_generated_asset",
            json!({ "request_id": job.ident, "name": job.name }),
        )
        .await?
    } else if job.provider == "hyper3d" {
        let uuid = job
            .ident
            .split_once('|')
            .map(|(u, _)| u)
            .unwrap_or(&job.ident);
        gen_send(
            client,
            "import_generated_asset",
            json!({ "task_uuid": uuid, "name": job.name }),
        )
        .await?
    } else {
        gen_send(
            client,
            "import_generated_asset_hunyuan",
            json!({ "name": job.name, "zip_file_url": detail }),
        )
        .await?
    };

    relay_error(&result)?;
    if result.get("succeed").and_then(Value::as_bool) == Some(false) {
        let err = result
            .get("error")
            .or_else(|| result.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("Import failed");
        return Err(GenerationError::Message(err.to_string()));
    }
    Ok(result)
}

async fn start_refine(
    client: &BlenderClient,
    job: &mut Job,
    pending: Option<&PendingStore>,
) -> Result<(), GenerationError> {
    let preview_id = job.ident.clone();
    let old_handle = job.handle();
    let refine_job = if let Some(existing) = pending.and_then(|p| p.refine_for(&preview_id)) {
        Job::parse(&existing, &job.name)?
    } else {
        let res = gen_send(
            client,
            "refine_meshy_job",
            json!({ "preview_task_id": preview_id }),
        )
        .await?;
        relay_error(&res)?;
        let tid = res.get("task_id").and_then(Value::as_str).ok_or_else(|| {
            GenerationError::Message(format!("Meshy returned no refine task: {res}"))
        })?;
        let rj = Job::new("meshy", "t2r", tid, &job.name);
        if let Some(p) = pending {
            p.record_refine(&preview_id, &rj.handle());
        }
        rj
    };
    if let Some(p) = pending {
        p.replace(&old_handle, &refine_job);
    }
    job.kind = refine_job.kind;
    job.ident = refine_job.ident;
    Ok(())
}

pub enum WaitOutcome {
    Finished(Value),
    StillRunning(String),
}

pub async fn wait_and_import<F>(
    client: &BlenderClient,
    job: &mut Job,
    wait_seconds: f64,
    pending: Option<&PendingStore>,
    mut on_progress: F,
) -> Result<WaitOutcome, GenerationError>
where
    F: FnMut(f64, f64),
{
    let start = Instant::now();
    loop {
        let state = match poll_once(client, job).await {
            Ok(s) => s,
            Err(GenerationError::Unsupported(u)) => return Err(GenerationError::Unsupported(u)),
            Err(e) => {
                return Err(GenerationError::Message(format!(
                    "{e}. The generation may still be running or finished. {}",
                    job.resume_hint()
                )));
            }
        };

        match state {
            PollState::Refine => {
                if let Err(e) = start_refine(client, job, pending).await {
                    return Err(GenerationError::Message(format!(
                        "{e}. The generation may still be running or finished. {}",
                        job.resume_hint()
                    )));
                }
                continue;
            }
            PollState::Done(detail) => {
                let imported = match import_result(client, job, detail.as_deref()).await {
                    Ok(v) => v,
                    Err(GenerationError::Unsupported(u)) => {
                        return Err(GenerationError::Unsupported(u));
                    }
                    Err(e) => {
                        return Err(GenerationError::Message(format!(
                            "{e}. The generation may still be running or finished. {}",
                            job.resume_hint()
                        )));
                    }
                };
                if let Some(p) = pending {
                    p.remove(job);
                }
                return Ok(WaitOutcome::Finished(imported));
            }
            PollState::Failed(detail) => {
                if let Some(p) = pending {
                    p.remove(job);
                }
                let trimmed = detail.trim_end_matches('.');
                if job.is_rig() {
                    return Err(GenerationError::Message(format!(
                        "Rigging failed: {trimmed}. Nothing was imported."
                    )));
                }
                return Err(GenerationError::Message(format!(
                    "Generation failed: {trimmed}. This attempt was not imported."
                )));
            }
            PollState::Running(detail) => {
                let elapsed = start.elapsed().as_secs_f64();
                if elapsed + POLL_INTERVAL.as_secs_f64() > wait_seconds {
                    return Ok(WaitOutcome::StillRunning(detail));
                }
                on_progress(elapsed, wait_seconds);
                tokio::time::sleep(POLL_INTERVAL).await;
            }
        }
    }
}
