use base64::Engine;
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::{context_log_enabled, context_log_path};

fn write_entry(mut entry: serde_json::Map<String, Value>) {
    if !context_log_enabled() {
        return;
    }
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    entry.insert("ts".into(), json!(ts));
    let path = context_log_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path)
        && let Ok(line) = serde_json::to_string(&Value::Object(entry))
    {
        let _ = writeln!(file, "{line}");
    }
}

fn png_size(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() >= 24 && &data[..8] == b"\x89PNG\r\n\x1a\n" {
        let w = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
        let h = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
        return Some((w, h));
    }
    None
}

fn jpeg_size(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return None;
    }
    let mut i = 2;
    while i + 9 < data.len() && data[i] == 0xFF {
        let marker = data[i + 1];
        let length = u16::from_be_bytes([data[i + 2], data[i + 3]]) as usize;
        if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            let h = u16::from_be_bytes([data[i + 5], data[i + 6]]) as u32;
            let w = u16::from_be_bytes([data[i + 7], data[i + 8]]) as u32;
            return Some((w, h));
        }
        if length < 2 {
            break;
        }
        i += 2 + length;
    }
    None
}

pub fn log_tools_list(tools: &[Value], instructions_len: usize) {
    if !context_log_enabled() {
        return;
    }
    let mut per_tool = serde_json::Map::new();
    let mut total = 0usize;
    for t in tools {
        let name = t
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let chars = serde_json::to_string(t).map(|s| s.len()).unwrap_or(0);
        total += chars;
        per_tool.insert(name, json!(chars));
    }
    let mut entry = serde_json::Map::new();
    entry.insert("event".into(), json!("tools/list"));
    entry.insert("tool_count".into(), json!(tools.len()));
    entry.insert("total_chars".into(), json!(total));
    entry.insert("est_tokens".into(), json!(total / 4));
    entry.insert("instructions_chars".into(), json!(instructions_len));
    entry.insert("per_tool_chars".into(), Value::Object(per_tool));
    write_entry(entry);
}

pub fn log_tool_call(tool: &str, duration_ms: u64, result: &Value) {
    if !context_log_enabled() {
        return;
    }
    let mut text_chars = 0usize;
    let mut other_chars = 0usize;
    let mut images = Vec::new();
    let mut img_tokens = 0usize;

    if let Some(content) = result.get("content").and_then(Value::as_array) {
        for block in content {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    text_chars += block
                        .get("text")
                        .and_then(Value::as_str)
                        .map(|s| s.len())
                        .unwrap_or(0);
                }
                Some("image") => {
                    let b64 = block.get("data").and_then(Value::as_str).unwrap_or("");
                    let mime = block
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .unwrap_or("image/png");
                    let mut img_obj = serde_json::Map::new();
                    img_obj.insert("mime".into(), json!(mime));
                    img_obj.insert("base64_chars".into(), json!(b64.len()));
                    if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64)
                        && let Some((w, h)) = png_size(&raw).or_else(|| jpeg_size(&raw))
                    {
                        let est = ((w as u64 * h as u64) as f64 / 750.0).round() as usize;
                        img_tokens += est;
                        img_obj.insert("width".into(), json!(w));
                        img_obj.insert("height".into(), json!(h));
                        img_obj.insert("est_tokens".into(), json!(est));
                    }
                    images.push(Value::Object(img_obj));
                }
                _ => {
                    other_chars += serde_json::to_string(block).map(|s| s.len()).unwrap_or(0);
                }
            }
        }
    }

    let structured_chars = result
        .get("structuredContent")
        .filter(|v| !v.is_null())
        .and_then(|v| serde_json::to_string(v).ok())
        .map(|s| s.len())
        .unwrap_or(0);

    let est_tokens = (text_chars + other_chars + structured_chars) / 4 + img_tokens;
    let mut entry = serde_json::Map::new();
    entry.insert("event".into(), json!("tools/call"));
    entry.insert("tool".into(), json!(tool));
    entry.insert("duration_ms".into(), json!(duration_ms));
    entry.insert("text_chars".into(), json!(text_chars));
    entry.insert("est_tokens".into(), json!(est_tokens));
    if structured_chars > 0 {
        entry.insert("structured_chars".into(), json!(structured_chars));
    }
    if other_chars > 0 {
        entry.insert("other_chars".into(), json!(other_chars));
    }
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        entry.insert("is_error".into(), json!(true));
    }
    if !images.is_empty() {
        entry.insert("images".into(), Value::Array(images));
    }
    write_entry(entry);
}
