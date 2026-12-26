use serde_json::{Value, json};
use std::time::{Duration, Instant};
use thiserror::Error;
use url::Url;
use uuid::Uuid;

use crate::blender_client::{ADDON_UPDATE_HINT, BlenderClient, BlenderError};

pub const FINAL_STATES: &[&str] = &["done", "failed", "cancelled"];
pub const SUBMISSION_PREFIX: &str = "rbsub_";
pub const POLL_INTERVAL: Duration = Duration::from_secs(1);
pub const RENDERBOY_PROTOCOL: i64 = 20;
pub const REF: &str = "mcp-for-blender";

pub const UNAVAILABLE: &str = "Cloud rendering is switched off. Ask the user to tick RenderBoy under Cloud Rendering in the MCP for Blender sidebar in Blender (press N in the 3D Viewport) and click Connect RenderBoy.";

#[derive(Debug, Error)]
pub enum RenderBoyError {
    #[error("RenderBoy error: {0}")]
    Structured(Value),
    #[error("RenderBoy upload lost")]
    Lost,
    #[error("{0}")]
    Other(String),
}

pub fn site_link(raw: Option<&str>) -> Option<String> {
    let url_str = raw?;
    let Ok(mut parsed) = Url::parse(url_str) else {
        return Some(url_str.to_string());
    };
    let host = parsed.host_str().unwrap_or("");
    if host != "renderboy.dev" && host != "www.renderboy.dev" {
        return Some(url_str.to_string());
    }
    let has_ref = parsed.query_pairs().any(|(k, _)| k == "ref");
    if has_ref {
        return Some(url_str.to_string());
    }
    parsed.query_pairs_mut().append_pair("ref", REF);
    Some(parsed.to_string())
}

pub fn new_idempotency_key() -> String {
    format!("mcp-{}", Uuid::new_v4().simple())
}

pub fn resume_hint(handle: &str) -> String {
    format!(
        "Call render_cloud(job=\"{handle}\") to keep waiting; it downloads the frames into Blender when the render ends. Don't start a new render."
    )
}

pub fn resumable_hint(handle: &str) -> String {
    format!(
        "RenderBoy can resume this render: render_cloud(job=\"{handle}\", resume=True) renders only the frames it hasn't stored, from the scene as it was uploaded (add max_spend_usd, the new total, if it stopped at its spend limit). Ask the user first; if the scene has changed since, start a new render instead."
    )
}

fn relay(result: Value) -> Result<Value, RenderBoyError> {
    if !result.is_object() {
        return Err(RenderBoyError::Structured(json!({
            "code": "BAD_RESPONSE",
            "message": format!("Unexpected reply from Blender: {result}"),
            "fix": "Update the Blender addon and try again."
        })));
    }
    if let Some(err) = result.get("error").filter(|v| v.is_object()) {
        return Err(RenderBoyError::Structured(err.clone()));
    }
    Ok(result)
}

async fn send(
    client: &BlenderClient,
    command: &str,
    params: Value,
) -> Result<Value, RenderBoyError> {
    match client.send_command(command, params, false).await {
        Ok(v) => Ok(v),
        Err(e) => {
            if e.addon_lacks() {
                let proto = client.addon_protocol().await.unwrap_or(0);
                let fix = if proto < RENDERBOY_PROTOCOL
                    || e.to_string().contains("unexpected keyword")
                {
                    format!(
                        "{ADDON_UPDATE_HINT} Then tick RenderBoy under Cloud Rendering in the MCP for Blender sidebar."
                    )
                } else {
                    UNAVAILABLE.to_string()
                };
                return Err(RenderBoyError::Structured(json!({
                    "code": "NOT_ENABLED",
                    "message": "RenderBoy isn't on in Blender.",
                    "fix": fix
                })));
            }
            match e {
                BlenderError::Remote(m) => Err(RenderBoyError::Other(m)),
                other => Err(RenderBoyError::Other(other.to_string())),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn submit(
    client: &BlenderClient,
    frames: Option<&str>,
    gpus: Option<i64>,
    max_spend_usd: Option<f64>,
    idempotency_key: &str,
    machine: Option<&str>,
    memory_gib: Option<i64>,
    max_frame_minutes: Option<i64>,
) -> Result<String, RenderBoyError> {
    let mut params = serde_json::Map::new();
    params.insert("frames".into(), json!(frames));
    params.insert("gpus".into(), json!(gpus));
    params.insert("max_spend_usd".into(), json!(max_spend_usd));
    params.insert("idempotency_key".into(), json!(idempotency_key));
    if let Some(m) = machine {
        params.insert("machine".into(), json!(m));
    }
    if let Some(mem) = memory_gib {
        params.insert("memory_gib".into(), json!(mem));
    }
    if let Some(mfm) = max_frame_minutes {
        params.insert("max_frame_minutes".into(), json!(mfm));
    }

    let reply = relay(send(client, "renderboy_submit", Value::Object(params)).await?)?;
    if let Some(jid) = reply
        .get("job")
        .and_then(|j| j.get("job_id"))
        .and_then(Value::as_str)
    {
        return Ok(jid.to_string());
    }
    reply
        .get("submission")
        .and_then(Value::as_str)
        .map(String::from)
        .ok_or_else(|| RenderBoyError::Other(format!("Missing RenderBoy handle in reply: {reply}")))
}

pub async fn resume(
    client: &BlenderClient,
    handle: &str,
    max_spend_usd: Option<f64>,
    gpus: Option<i64>,
    max_frame_minutes: Option<i64>,
) -> Result<String, RenderBoyError> {
    let mut params = serde_json::Map::new();
    params.insert("job_id".into(), json!(handle));
    if let Some(s) = max_spend_usd {
        params.insert("max_spend_usd".into(), json!(s));
    }
    if let Some(g) = gpus {
        params.insert("gpus".into(), json!(g));
    }
    if let Some(m) = max_frame_minutes {
        params.insert("max_frame_minutes".into(), json!(m));
    }
    let reply = relay(send(client, "renderboy_resume", Value::Object(params)).await?)?;
    Ok(reply
        .get("job_id")
        .and_then(Value::as_str)
        .unwrap_or(handle)
        .to_string())
}

fn format_status(reply: &Value, stage: &str) -> String {
    match stage {
        "upload" => {
            if reply.get("submission").is_none_or(Value::is_null) {
                return "waiting for RenderBoy's answer".to_string();
            }
            let sent = reply.get("bytes_sent").and_then(Value::as_u64).unwrap_or(0);
            let pct = reply
                .get("size")
                .and_then(Value::as_u64)
                .filter(|&sz| sz > 0)
                .map(|sz| format!(" {}%", sent * 100 / sz))
                .unwrap_or_default();
            let state = reply
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("preparing");
            let detail = reply
                .get("detail")
                .and_then(Value::as_str)
                .unwrap_or("preparing the scene");
            format!("{state}{pct}: {detail}")
        }
        "fetch" => {
            let size = reply
                .get("bytes_total")
                .and_then(Value::as_f64)
                .filter(|&t| t > 0.0)
                .map(|t| {
                    let done = reply
                        .get("bytes_done")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    format!(", {:.0} of {:.0} MB", done / 1e6, t / 1e6)
                })
                .unwrap_or_default();
            let done = reply.get("done").and_then(Value::as_u64).unwrap_or(0);
            let total = reply
                .get("total")
                .map(|v| v.to_string())
                .unwrap_or_else(|| "?".to_string());
            format!("downloading, {done} of {total} files{size}")
        }
        _ => {
            let job = reply.get("job").unwrap_or(&Value::Null);
            let frames = job
                .get("frames_total")
                .and_then(Value::as_u64)
                .filter(|&t| t > 0)
                .map(|t| {
                    let done = job.get("frames_done").and_then(Value::as_u64).unwrap_or(0);
                    format!(", {done}/{t} frames")
                })
                .unwrap_or_default();
            let detail = job
                .get("detail")
                .and_then(Value::as_str)
                .map(|d| format!(": {d}"))
                .unwrap_or_default();
            let state = job
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("running");
            format!("{state}{frames}{detail}")
        }
    }
}

pub async fn wait<F>(
    client: &BlenderClient,
    mut handle: String,
    wait_seconds: f64,
    mut on_progress: F,
) -> Result<Value, RenderBoyError>
where
    F: FnMut(f64, f64),
{
    let start = Instant::now();

    let tick = |on_progress: &mut F| -> Option<Duration> {
        let elapsed = start.elapsed().as_secs_f64();
        if elapsed + POLL_INTERVAL.as_secs_f64() > wait_seconds {
            return None;
        }
        on_progress(elapsed, wait_seconds);
        Some(POLL_INTERVAL)
    };

    // 1. Pack & upload
    let mut job: Value;
    loop {
        let reply = send(client, "renderboy_check", json!({ "job_id": handle })).await?;
        if let Some(err) = reply.get("error").filter(|v| v.is_object()) {
            if handle.starts_with(SUBMISSION_PREFIX)
                && err.get("code").and_then(Value::as_str) == Some("NOT_FOUND")
            {
                return Err(RenderBoyError::Lost);
            }
            return Err(RenderBoyError::Structured(err.clone()));
        }
        let reply = relay(reply)?;
        if let Some(j) = reply.get("job").filter(|v| v.is_object()) {
            if let Some(jid) = j.get("job_id").and_then(Value::as_str) {
                handle = jid.to_string();
            }
            job = j.clone();
            break;
        }
        match tick(&mut on_progress) {
            Some(d) => tokio::time::sleep(d).await,
            None => {
                return Ok(json!({
                    "finished": false,
                    "handle": handle,
                    "status": format_status(&reply, "upload")
                }));
            }
        }
    }

    // 2. Render
    while !FINAL_STATES.contains(&job.get("state").and_then(Value::as_str).unwrap_or("")) {
        match tick(&mut on_progress) {
            Some(d) => tokio::time::sleep(d).await,
            None => {
                let status = format_status(&json!({ "job": job }), "render");
                return Ok(json!({
                    "finished": false,
                    "handle": handle,
                    "status": status,
                    "job": job
                }));
            }
        }
        let reply = relay(send(client, "renderboy_check", json!({ "job_id": handle })).await?)?;
        if let Some(j) = reply.get("job").filter(|v| v.is_object()) {
            job = j.clone();
        }
    }

    // 3. Fetch downloaded frames
    let mut result = json!({ "finished": true, "job": job });
    let has_frames = job.get("state").and_then(Value::as_str) == Some("done")
        || job.get("frames_done").and_then(Value::as_u64).unwrap_or(0) > 0;
    if has_frames {
        let fetched = loop {
            let f = relay(send(client, "renderboy_fetch", json!({ "job_id": handle })).await?)?;
            if f.get("state").and_then(Value::as_str) == Some("failed")
                && let Some(err) = f.get("error").filter(|v| v.is_object())
            {
                return Err(RenderBoyError::Structured(err.clone()));
            }
            if f.get("state").and_then(Value::as_str) == Some("done") {
                break f;
            }
            match tick(&mut on_progress) {
                Some(d) => tokio::time::sleep(d).await,
                None => {
                    return Ok(json!({
                        "finished": false,
                        "handle": handle,
                        "status": format_status(&f, "fetch"),
                        "job": job
                    }));
                }
            }
        };
        if let Some(j) = fetched.get("job").filter(|v| v.is_object()) {
            result["job"] = j.clone();
        }
        result["folder"] = fetched.get("folder").cloned().unwrap_or(Value::Null);
        result["files"] = fetched.get("files").cloned().unwrap_or_else(|| json!([]));
        result["opened"] = fetched.get("opened").cloned().unwrap_or(Value::Null);
        result["on_screen"] = fetched.get("on_screen").cloned().unwrap_or(Value::Null);
        result["temporary"] = fetched.get("temporary").cloned().unwrap_or(Value::Null);
    }

    Ok(result)
}

pub fn describe(result: &Value) -> Value {
    let job = &result["job"];
    let frames_done = job.get("frames_done").and_then(Value::as_u64).unwrap_or(0);
    let frames_total = job.get("frames_total").and_then(Value::as_u64).unwrap_or(0);
    let mut reply = serde_json::Map::new();
    reply.insert(
        "state".into(),
        job.get("state").cloned().unwrap_or(Value::Null),
    );
    reply.insert(
        "job".into(),
        job.get("job_id").cloned().unwrap_or(Value::Null),
    );
    reply.insert(
        "frames".into(),
        json!(format!("{frames_done} of {frames_total}")),
    );
    reply.insert(
        "cost_usd".into(),
        job.get("cost_usd").cloned().unwrap_or(Value::Null),
    );
    reply.insert(
        "page_url".into(),
        json!(site_link(job.get("page_url").and_then(Value::as_str))),
    );

    if let Some(folder) = result.get("folder").and_then(Value::as_str)
        && !folder.is_empty()
    {
        reply.insert("folder".into(), json!(folder));
        let file_count = result
            .get("files")
            .and_then(Value::as_array)
            .map(|a| a.len())
            .unwrap_or(0);
        reply.insert("files".into(), json!(file_count));
        reply.insert(
            "opened_in_blender".into(),
            result.get("opened").cloned().unwrap_or(Value::Null),
        );
        let mut notes = Vec::new();
        if result.get("opened").is_some_and(|v| !v.is_null())
            && result.get("on_screen").and_then(Value::as_bool) != Some(true)
        {
            notes.push("It is loaded into Blender as an image, not shown: no Image Editor is open. The user can pick it in any Image Editor.");
        }
        if result.get("temporary").and_then(Value::as_bool) == Some(true) {
            notes.push("The .blend was never saved, so the files are in a temporary folder.");
        }
        if !notes.is_empty() {
            reply.insert("note".into(), json!(notes.join(" ")));
        }
    }

    if let Some(err) = job.get("error").filter(|v| !v.is_null()) {
        reply.insert("error".into(), err.clone());
    }
    if let Some(warnings) = job.get("warnings").filter(|v| !v.is_null()) {
        reply.insert("warnings".into(), warnings.clone());
    }
    if matches!(
        job.get("state").and_then(Value::as_str),
        Some("failed" | "cancelled")
    ) && job.get("resumable").and_then(Value::as_bool) == Some(true)
        && let Some(jid) = job.get("job_id").and_then(Value::as_str)
    {
        reply.insert("next".into(), json!(resumable_hint(jid)));
    }

    Value::Object(reply)
}
