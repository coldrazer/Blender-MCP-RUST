use serde_json::Value;
use std::collections::BTreeMap;

use crate::viewport::PickerOption;

pub const ASSET_SOURCES: &[&str] = &["polyhaven", "sketchfab", "polypizza"];

pub const POLYHAVEN_UNUSED_NOTE: &str = "Nothing is using it yet: assign the material to objects (import_asset's apply_to does it in the same call). Saving the file before then discards it, as Blender does with any unused datablock, and it would have to be downloaded again.";

pub const POLYPIZZA_CATEGORIES: &[(&str, i64)] = &[
    ("Food & Drink", 0),
    ("Clutter", 1),
    ("Weapons", 2),
    ("Transport", 3),
    ("Furniture & Decor", 4),
    ("Objects", 5),
    ("Nature", 6),
    ("Animals", 7),
    ("Buildings", 8),
    ("People & Characters", 9),
    ("Scenes & Levels", 10),
    ("Other", 11),
];

const POLYPIZZA_CATEGORY_ALIASES: &[(&str, i64)] = &[
    ("food", 0),
    ("drink", 0),
    ("drinks", 0),
    ("weapon", 2),
    ("vehicle", 3),
    ("vehicles", 3),
    ("transportation", 3),
    ("furniture", 4),
    ("decor", 4),
    ("object", 5),
    ("prop", 5),
    ("props", 5),
    ("plant", 6),
    ("plants", 6),
    ("animal", 7),
    ("building", 8),
    ("architecture", 8),
    ("buildingsarchitecture", 8),
    ("person", 9),
    ("character", 9),
    ("characters", 9),
    ("people", 9),
    ("scene", 10),
    ("scenes", 10),
    ("level", 10),
    ("levels", 10),
];

fn normalize_key(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

pub fn polypizza_category_id(category: Option<&Value>) -> Result<Option<i64>, String> {
    let Some(val) = category else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    if val.is_boolean() {
        return Err("Poly Pizza category must be a name or an id in 0-11".into());
    }
    if let Some(n) = val.as_i64() {
        if !(0..=11).contains(&n) {
            return Err(format!(
                "Poly Pizza category id {n} is out of range (valid ids are 0-11)"
            ));
        }
        return Ok(Some(n));
    }
    let s = val
        .as_str()
        .ok_or_else(|| "Poly Pizza category must be a name or an id in 0-11".to_string())?;
    if s.trim().is_empty() {
        return Ok(None);
    }
    if let Ok(n) = s.trim().parse::<i64>() {
        if !(0..=11).contains(&n) {
            return Err(format!(
                "Poly Pizza category id {n} is out of range (valid ids are 0-11)"
            ));
        }
        return Ok(Some(n));
    }
    let key = normalize_key(s);
    for &(name, id) in POLYPIZZA_CATEGORIES {
        if normalize_key(name) == key {
            return Ok(Some(id));
        }
    }
    for &(alias, id) in POLYPIZZA_CATEGORY_ALIASES {
        if alias == key {
            return Ok(Some(id));
        }
    }
    let valid: Vec<&str> = POLYPIZZA_CATEGORIES.iter().map(|(n, _)| *n).collect();
    Err(format!(
        "Unknown Poly Pizza category {s:?}. Valid categories: {}",
        valid.join(", ")
    ))
}

pub fn polypizza_licence_id(licence: Option<&Value>) -> Result<Option<i64>, String> {
    let Some(val) = licence else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    if val.is_boolean() {
        return Err("Poly Pizza licence must be 'CC0', 'CC-BY', 0 or 1".into());
    }
    if let Some(n) = val.as_i64() {
        if n != 0 && n != 1 {
            return Err(format!(
                "Poly Pizza licence id {n} is invalid (0 = CC-BY, 1 = CC0)"
            ));
        }
        return Ok(Some(n));
    }
    let s = val
        .as_str()
        .ok_or_else(|| "Poly Pizza licence must be 'CC0', 'CC-BY', 0 or 1".to_string())?;
    if s.trim().is_empty() {
        return Ok(None);
    }
    if let Ok(n) = s.trim().parse::<i64>() {
        if n != 0 && n != 1 {
            return Err(format!(
                "Poly Pizza licence id {n} is invalid (0 = CC-BY, 1 = CC0)"
            ));
        }
        return Ok(Some(n));
    }
    let key = normalize_key(s);
    if key.starts_with("ccby") {
        return Ok(Some(0));
    }
    if key.starts_with("cc0") || key == "publicdomain" {
        return Ok(Some(1));
    }
    Err(format!(
        "Unknown Poly Pizza licence {s:?}. Use 'CC0' or 'CC-BY'."
    ))
}

fn fmt_g(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

pub fn polyhaven_credit(result: &Value) -> String {
    let authors: Vec<&str> = result
        .get("authors")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let by = if authors.is_empty() {
        String::new()
    } else {
        format!(" by {}", authors.join(", "))
    };
    let url = result
        .get("url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://polyhaven.com");
    format!("From Poly Haven{by} - {url} (CC0, free to use for anything).")
}

pub fn polyhaven_scale_note(result: &Value) -> String {
    let Some(size) = result.get("scale_mm").and_then(Value::as_array) else {
        return String::new();
    };
    if size.len() != 2 {
        return String::new();
    }
    let Some(node) = result.get("mapping_node").and_then(Value::as_str) else {
        return String::new();
    };
    let w = size[0].as_f64().unwrap_or(0.0) / 1000.0;
    let h = size[1].as_f64().unwrap_or(0.0) / 1000.0;
    if w <= 0.0 || h <= 0.0 {
        return String::new();
    }
    format!(
        " The texture covers {}m x {}m in the real world. Its '{node}' node is in POINT mode, \
         where Scale multiplies the UV coordinates: the pattern repeats Scale times across whatever \
         span the UVs cover. For UVs that run 0-1 across a surface, life-sized tiling is Scale = \
         surface size in metres / {}.",
        fmt_g(w),
        fmt_g(h),
        fmt_g(w)
    )
}

fn polyhaven_thumbnail(asset: &Value) -> String {
    if let Some(u) = asset.get("thumbnail_url").and_then(Value::as_str)
        && !u.is_empty()
    {
        return u.to_string();
    }
    let id = asset.get("id").and_then(Value::as_str).unwrap_or("");
    format!("https://cdn.polyhaven.com/asset_img/thumbs/{id}.png?width=256&height=256")
}

pub struct FormattedSearch {
    pub listing: String,
    pub blocks: BTreeMap<String, String>,
    pub options: Vec<PickerOption>,
}

pub fn format_polyhaven_search(
    result: &Value,
    category: Option<&str>,
    attributes: Option<&serde_json::Map<String, Value>>,
    min_size_m: Option<f64>,
) -> Result<FormattedSearch, String> {
    if let Some(err) = result.get("error").and_then(Value::as_str) {
        return Err(format!("Error: {err}"));
    }
    let assets = result
        .get("assets")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let total_count = result
        .get("total_count")
        .and_then(Value::as_u64)
        .unwrap_or(assets.len() as u64);
    let returned_count = result
        .get("returned_count")
        .and_then(Value::as_u64)
        .unwrap_or(assets.len() as u64);

    let mut header = if let Some(q) = result
        .get("query")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        format!("{total_count} assets on Poly Haven match '{q}'")
    } else {
        let mut h = format!("{total_count} assets on Poly Haven");
        if let Some(c) = category.filter(|s| !s.is_empty()) {
            h.push_str(&format!(" in {c}"));
        }
        if let Some(attrs) = attributes.filter(|m| !m.is_empty()) {
            let pairs: Vec<String> = attrs
                .iter()
                .map(|(k, v)| format!("{k}={}", value_plain(v)))
                .collect();
            h.push_str(&format!(" ({})", pairs.join(", ")));
        }
        h.push_str(", most downloaded first");
        h
    };
    if let Some(ms) = min_size_m
        && ms > 0.0
    {
        header.push_str(&format!(" (at least {}m across)", fmt_g(ms)));
    }

    let mut lines = vec![header];
    if let Some(note) = result.get("note").and_then(Value::as_str) {
        lines.push(note.to_string());
    }
    lines.push(format!("Showing {returned_count}:"));
    lines.push(String::new());

    let credit = "Assets from Poly Haven (https://polyhaven.com), free and CC0.";
    let mut blocks = BTreeMap::new();
    let mut options = Vec::new();

    for asset in &assets {
        let name = asset
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Unnamed");
        let id = asset.get("id").and_then(Value::as_str).unwrap_or("");
        let kind = asset.get("type").and_then(Value::as_str).unwrap_or("");
        let url = asset.get("url").and_then(Value::as_str).unwrap_or("");
        let mut block = vec![
            format!("- {name} (ID: {id})"),
            format!("  Type: {kind}  |  {url}"),
        ];
        if let Some(authors) = asset.get("authors").and_then(Value::as_array) {
            let names: Vec<&str> = authors.iter().filter_map(Value::as_str).collect();
            if !names.is_empty() {
                block.push(format!("  By: {}", names.join(", ")));
            }
        }
        if let Some(cat) = asset
            .get("category")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            block.push(format!("  Category: {cat}"));
        }
        if let Some(tags) = asset.get("tags").and_then(Value::as_array) {
            let t: Vec<&str> = tags.iter().filter_map(Value::as_str).collect();
            if !t.is_empty() {
                block.push(format!("  Tags: {}", t.join(", ")));
            }
        }
        if let Some(attrs) = asset.get("attributes").and_then(Value::as_object)
            && !attrs.is_empty()
        {
            let formatted: Vec<String> = attrs
                .iter()
                .map(|(k, v)| {
                    if let Some(arr) = v.as_array() {
                        let joined: Vec<String> = arr.iter().map(value_plain).collect();
                        format!("{k}={}", joined.join("/"))
                    } else {
                        format!("{k}={}", value_plain(v))
                    }
                })
                .collect();
            block.push(format!("  Attributes: {}", formatted.join(", ")));
        }
        if let Some(dims) = asset.get("dimensions_mm").and_then(Value::as_array)
            && !dims.is_empty()
        {
            let metres: Vec<String> = dims
                .iter()
                .filter_map(Value::as_f64)
                .map(|v| format!("{}m", fmt_g(v / 1000.0)))
                .collect();
            let axes = if dims.len() == 3 { " (W x D x H)" } else { "" };
            block.push(format!("  Real-world size: {}{axes}", metres.join(" x ")));
        }
        if let Some(max_res) = asset.get("max_resolution").and_then(Value::as_array)
            && !max_res.is_empty()
        {
            let r: Vec<String> = max_res.iter().map(value_plain).collect();
            block.push(format!("  Up to: {}", r.join("x")));
        }
        if let Some(dl) = asset.get("downloads").and_then(Value::as_u64) {
            block.push(format!("  Downloads: {dl}"));
        }
        if let Some(desc) = asset
            .get("description")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            block.push(format!("  {desc}"));
        }
        let block_text = block.join("\n");
        lines.push(block_text.clone());
        lines.push(String::new());
        blocks.insert(id.to_string(), format!("{block_text}\n\n{credit}"));

        let desc_parts: Vec<&str> = [
            Some(kind).filter(|s| !s.is_empty()),
            asset
                .get("category")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty()),
        ]
        .into_iter()
        .flatten()
        .collect();
        options.push(PickerOption {
            id: id.to_string(),
            title: name.to_string(),
            description: if desc_parts.is_empty() {
                None
            } else {
                Some(desc_parts.join(" · "))
            },
            thumbnail: Some(polyhaven_thumbnail(asset)),
        });
    }

    lines.push(credit.to_string());
    Ok(FormattedSearch {
        listing: lines.join("\n"),
        blocks,
        options,
    })
}

fn sketchfab_thumbnail(model: &Value) -> Option<String> {
    let images = model
        .get("thumbnails")
        .and_then(|t| t.get("images"))
        .and_then(Value::as_array)?;
    let valid: Vec<(&str, u64)> = images
        .iter()
        .filter_map(|img| {
            let url = img.get("url").and_then(Value::as_str)?;
            if !url.starts_with("https://") {
                return None;
            }
            let w = img.get("width").and_then(Value::as_u64).unwrap_or(0);
            Some((url, w))
        })
        .collect();
    if valid.is_empty() {
        return None;
    }
    let chosen = valid
        .iter()
        .filter(|(_, w)| *w >= 256)
        .min_by_key(|(_, w)| *w)
        .or_else(|| valid.iter().max_by_key(|(_, w)| *w));
    chosen.map(|(u, _)| (*u).to_string())
}

pub fn format_sketchfab_search(result: &Value, query: &str) -> Result<FormattedSearch, String> {
    if let Some(err) = result.get("error").and_then(Value::as_str) {
        return Err(format!("Error: {err}"));
    }
    let models = result
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if models.is_empty() {
        return Ok(FormattedSearch {
            listing: format!("No models found matching '{query}'"),
            blocks: BTreeMap::new(),
            options: Vec::new(),
        });
    }

    let mut out = format!("Found {} models matching '{query}':\n\n", models.len());
    let mut blocks = BTreeMap::new();
    let mut options = Vec::new();

    for model in &models {
        if model.is_null() {
            continue;
        }
        let name = model
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Unnamed model");
        let uid = model
            .get("uid")
            .and_then(Value::as_str)
            .unwrap_or("Unknown ID");
        let username = model
            .get("user")
            .and_then(|u| u.get("username"))
            .and_then(Value::as_str)
            .unwrap_or("Unknown author");
        let license = model
            .get("license")
            .and_then(|l| l.get("label"))
            .and_then(Value::as_str)
            .unwrap_or("Unknown");
        let face_count = model
            .get("faceCount")
            .map(value_plain)
            .unwrap_or_else(|| "Unknown".to_string());
        let downloadable = if model
            .get("isDownloadable")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "Yes"
        } else {
            "No"
        };

        let block = format!(
            "- {name} (UID: {uid})\n  Author: {username}\n  License: {license}\n  Face count: {face_count}\n  Downloadable: {downloadable}\n"
        );
        out.push_str(&block);
        out.push('\n');
        blocks.insert(uid.to_string(), block);
        options.push(PickerOption {
            id: uid.to_string(),
            title: name.to_string(),
            description: Some(format!("{username} · {license} · {face_count} faces")),
            thumbnail: sketchfab_thumbnail(model),
        });
    }

    Ok(FormattedSearch {
        listing: out,
        blocks,
        options,
    })
}

pub fn format_polypizza_search(result: &Value, query: &str) -> Result<FormattedSearch, String> {
    if let Some(err) = result.get("error").and_then(Value::as_str) {
        return Err(format!("Error: {err}"));
    }
    let models = result
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if models.is_empty() {
        let described = if query.is_empty() {
            "the requested filters"
        } else {
            query
        };
        return Ok(FormattedSearch {
            listing: format!("No models found matching '{described}'"),
            blocks: BTreeMap::new(),
            options: Vec::new(),
        });
    }

    let total = result
        .get("total")
        .and_then(Value::as_u64)
        .unwrap_or(models.len() as u64);
    let label = if query.is_empty() {
        "the given filters"
    } else {
        query
    };
    let credit_note = "CC-BY models must be credited. import_asset stores the required attribution string on the imported object as a custom property.\n";
    let mut out = format!(
        "Found {} models (of {total} total) matching '{label}':\n\n",
        models.len()
    );
    let mut blocks = BTreeMap::new();
    let mut options = Vec::new();

    for model in &models {
        if model.is_null() {
            continue;
        }
        let title = model
            .get("Title")
            .and_then(Value::as_str)
            .unwrap_or("Unnamed model");
        let id = model
            .get("ID")
            .and_then(Value::as_str)
            .unwrap_or("Unknown ID");
        let creator = model
            .get("Creator")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown author");
        let licence = model
            .get("Licence")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown");
        let tri_val = model.get("Tri Count").filter(|v| !v.is_null());
        let tri_str = tri_val
            .map(value_plain)
            .unwrap_or_else(|| "Unknown".to_string());
        let category = model
            .get("Category")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown");
        let animated = if model
            .get("Animated")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "Yes"
        } else {
            "No"
        };

        let block = format!(
            "- {title} (ID: {id})\n  Author: {creator}\n  Licence: {licence}\n  Tri count: {tri_str}\n  Category: {category}\n  Animated: {animated}\n"
        );
        out.push_str(&block);
        out.push('\n');
        blocks.insert(id.to_string(), format!("{block}\n{credit_note}"));

        let thumb = model
            .get("Thumbnail")
            .and_then(Value::as_str)
            .filter(|u| u.starts_with("https://"))
            .map(String::from);
        let mut desc_parts = vec![creator.to_string(), licence.to_string()];
        if tri_val.is_some() {
            desc_parts.push(format!("{tri_str} tris"));
        }
        options.push(PickerOption {
            id: id.to_string(),
            title: title.to_string(),
            description: Some(desc_parts.join(" · ")),
            thumbnail: thumb,
        });
    }
    out.push_str(credit_note);

    Ok(FormattedSearch {
        listing: out,
        blocks,
        options,
    })
}

fn value_plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn resolves_polypizza_categories_and_aliases() {
        assert_eq!(
            polypizza_category_id(Some(&json!("Furniture & Decor"))).unwrap(),
            Some(4)
        );
        assert_eq!(
            polypizza_category_id(Some(&json!("vehicles"))).unwrap(),
            Some(3)
        );
        assert_eq!(polypizza_category_id(Some(&json!(11))).unwrap(), Some(11));
        assert!(polypizza_category_id(Some(&json!(12))).is_err());
        assert!(polypizza_category_id(Some(&json!("unknown_cat"))).is_err());
    }

    #[test]
    fn resolves_polypizza_licences() {
        assert_eq!(
            polypizza_licence_id(Some(&json!("CC-BY"))).unwrap(),
            Some(0)
        );
        assert_eq!(polypizza_licence_id(Some(&json!("CC0"))).unwrap(), Some(1));
        assert_eq!(
            polypizza_licence_id(Some(&json!("public domain"))).unwrap(),
            Some(1)
        );
        assert_eq!(polypizza_licence_id(Some(&json!(0))).unwrap(), Some(0));
        assert!(polypizza_licence_id(Some(&json!(2))).is_err());
    }
}
