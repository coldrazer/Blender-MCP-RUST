use regex::Regex;
use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{ENV_ADDONS_DIR, ENV_BLENDER_USER_ADDONS, EXPECTED_ADDON_PROTOCOL_VERSION};

pub const BUNDLED_ADDON: &str = include_str!("../addon/blender_mcp_rust.py");
const INSTALLED_FILENAME: &str = "blender_mcp.py";

pub type ReleaseKey = (u32, u32, u32, u32);

#[derive(Debug, Clone)]
pub struct AddonStatusReport {
    pub checked: bool,
    pub outdated_paths: Vec<String>,
    pub missing: bool,
    pub message: String,
    pub reason: String,
}

impl AddonStatusReport {
    pub fn needs_action(&self) -> bool {
        !self.outdated_paths.is_empty() || self.missing
    }
}

#[derive(Debug, Clone)]
pub struct AddonInstallResult {
    pub success: bool,
    pub message: String,
    pub target_path: Option<PathBuf>,
    pub addons_dir: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct AddonUpdate {
    pub path: PathBuf,
    pub action: String, // "updated" | "current" | "newer" | "failed"
    pub installed: Option<ReleaseKey>,
    pub detail: String,
}

pub fn addon_release_key(text: &str) -> Option<ReleaseKey> {
    let bl_pos = text.find("bl_info = {")?;
    let version_re =
        Regex::new(r#""version":\s*\((\d+)\s*,\s*(\d+)(?:\s*,\s*(\d+))?\s*\)"#).ok()?;
    let proto_re = Regex::new(r"ADDON_PROTOCOL_VERSION\s*=\s*(\d+)").ok()?;
    let ver = version_re.captures(&text[bl_pos..])?;
    let proto = proto_re.captures(text)?;
    Some((
        ver[1].parse().ok()?,
        ver[2].parse().ok()?,
        ver.get(3)
            .and_then(|m| m.as_str().parse().ok())
            .unwrap_or(0),
        proto[1].parse().ok()?,
    ))
}

pub fn addon_version_label(key: Option<ReleaseKey>) -> String {
    match key {
        None => "an older release".to_string(),
        Some((maj, min, patch, _)) => {
            if patch > 0 {
                format!("{maj}.{min}.{patch}")
            } else {
                format!("{maj}.{min}")
            }
        }
    }
}

pub fn read_addon_protocol_version(path: &Path) -> Option<i64> {
    let text = fs::read_to_string(path).ok()?;
    let re = Regex::new(r"ADDON_PROTOCOL_VERSION\s*=\s*(\d+)").ok()?;
    re.captures(&text)?.get(1)?.as_str().parse().ok()
}

pub fn addon_file_needs_update(path: &Path) -> bool {
    if !path.is_file() {
        return true;
    }
    match read_addon_protocol_version(path) {
        Some(v) => v < EXPECTED_ADDON_PROTOCOL_VERSION,
        None => true,
    }
}

pub fn blender_config_base() -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    if cfg!(target_os = "macos") {
        Some(home.join("Library/Application Support/Blender"))
    } else if cfg!(target_os = "windows") {
        env::var("APPDATA")
            .ok()
            .map(|p| PathBuf::from(p).join("Blender Foundation").join("Blender"))
    } else {
        Some(home.join(".config/blender"))
    }
}

pub fn blender_config_bases() -> Vec<PathBuf> {
    let mut bases = Vec::new();
    if let Some(b) = blender_config_base() {
        bases.push(b);
    }
    if cfg!(target_os = "linux")
        && let Some(home) = dirs::home_dir()
    {
        bases.push(home.join(".var/app/org.blender.Blender/config/blender"));
    }
    bases
}

pub fn discover_blender_addon_dirs() -> Vec<PathBuf> {
    let ver_re = Regex::new(r"^(\d+)\.(\d+)").unwrap();
    let mut versions: Vec<((u32, u32), PathBuf)> = Vec::new();

    for base in blender_config_bases() {
        let Ok(entries) = fs::read_dir(&base) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if let Some(name) = path.file_name().and_then(|s| s.to_str())
                && let Some(cap) = ver_re.captures(name)
                && let (Ok(maj), Ok(min)) = (cap[1].parse::<u32>(), cap[2].parse::<u32>())
            {
                versions.push(((maj, min), path));
            }
        }
    }

    versions.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut dirs_out = Vec::new();
    for (_ver, child) in versions {
        dirs_out.push(child.join("scripts").join("addons"));
        let ext = child.join("extensions").join("user_default");
        if ext.is_dir() {
            dirs_out.push(ext);
        }
    }

    if let Some(env_dir) = env::var(ENV_BLENDER_USER_ADDONS)
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| env::var(ENV_ADDONS_DIR).ok().filter(|s| !s.is_empty()))
    {
        dirs_out.insert(0, expand_tilde(&env_dir));
    }

    let mut seen = HashSet::new();
    dirs_out
        .into_iter()
        .filter(|d| seen.insert(d.to_string_lossy().to_string()))
        .collect()
}

fn expand_tilde(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(p)
}

fn is_blendermcp_addon_file(path: &Path) -> bool {
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    let re = Regex::new(r#"["']name["']\s*:\s*["'](?:MCP for Blender|Blender MCP)["']"#).unwrap();
    re.is_match(&text)
}

pub fn find_existing_addon_installs(addons_dirs: Option<&[PathBuf]>) -> Vec<PathBuf> {
    let discovered;
    let dirs_slice = match addons_dirs {
        Some(d) => d,
        None => {
            discovered = discover_blender_addon_dirs();
            &discovered
        }
    };
    let mut found = Vec::new();
    for dir in dirs_slice {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file()
                && p.extension().and_then(|s| s.to_str()) == Some("py")
                && is_blendermcp_addon_file(&p)
            {
                found.push(p);
            } else if p.is_dir() {
                let init = p.join("__init__.py");
                if init.is_file() && is_blendermcp_addon_file(&init) {
                    found.push(init);
                }
            }
        }
    }
    found
}

fn backup_file(path: &Path, new_bytes: &[u8]) {
    if !path.is_file() {
        return;
    }
    if let Ok(existing) = fs::read(path)
        && existing == new_bytes
    {
        return;
    }
    let mut bak_name = path.as_os_str().to_os_string();
    bak_name.push(".bak");
    let _ = fs::copy(path, PathBuf::from(bak_name));
}

pub fn install_addon(addons_dir: Option<&Path>) -> AddonInstallResult {
    let target_dir = match addons_dir {
        Some(d) => expand_tilde(&d.to_string_lossy()),
        None => {
            let dirs = discover_blender_addon_dirs();
            if dirs.is_empty() {
                return AddonInstallResult {
                    success: false,
                    message: "Could not find a Blender user addons directory. Set BLENDERMCP_ADDONS_DIR to your Blender scripts/addons path, or install addon/blender_mcp_rust.py manually.".into(),
                    target_path: None,
                    addons_dir: None,
                };
            }
            let newest_parent = dirs[0].parent().and_then(|p| p.parent());
            let candidates: Vec<PathBuf> = dirs
                .iter()
                .filter(|d| d.parent().and_then(|p| p.parent()) == newest_parent)
                .cloned()
                .collect();
            let existing = find_existing_addon_installs(Some(&candidates));
            existing
                .first()
                .and_then(|p| p.parent().map(Path::to_path_buf))
                .unwrap_or_else(|| candidates[0].clone())
        }
    };

    if !target_dir.exists()
        && let Err(e) = fs::create_dir_all(&target_dir)
    {
        return AddonInstallResult {
            success: false,
            message: format!(
                "Failed to create addons directory {}: {e}",
                target_dir.display()
            ),
            target_path: None,
            addons_dir: Some(target_dir),
        };
    }

    let source_bytes = BUNDLED_ADDON.as_bytes();
    let mut replaced = Vec::new();
    if let Ok(entries) = fs::read_dir(&target_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file()
                && p.extension().and_then(|s| s.to_str()) == Some("py")
                && is_blendermcp_addon_file(&p)
            {
                backup_file(&p, source_bytes);
                if fs::write(&p, source_bytes).is_ok() {
                    replaced.push(p);
                }
            }
        }
    }

    let target = target_dir.join(INSTALLED_FILENAME);
    if !replaced.contains(&target) {
        backup_file(&target, source_bytes);
        if let Err(e) = fs::write(&target, source_bytes) {
            return AddonInstallResult {
                success: false,
                message: format!("Failed to write {}: {e}", target.display()),
                target_path: None,
                addons_dir: Some(target_dir),
            };
        }
        replaced.push(target.clone());
    }

    AddonInstallResult {
        success: true,
        message: format!(
            "Installed MCP for Blender addon to {}. In Blender: Preferences -> Add-ons -> disable then enable 'Interface: MCP for Blender', or restart Blender, then click Connect to MCP server.",
            target.display()
        ),
        target_path: Some(target),
        addons_dir: Some(target_dir),
    }
}

pub fn update_installed_addons(addons_dirs: Option<&[PathBuf]>, dry_run: bool) -> Vec<AddonUpdate> {
    let source_bytes = BUNDLED_ADDON.as_bytes();
    let bundled = addon_release_key(BUNDLED_ADDON);
    let mut results = Vec::new();

    for path in find_existing_addon_installs(addons_dirs) {
        let data = match fs::read(&path) {
            Ok(d) => d,
            Err(e) => {
                results.push(AddonUpdate {
                    path,
                    action: "failed".into(),
                    installed: None,
                    detail: e.to_string(),
                });
                continue;
            }
        };
        let installed = addon_release_key(&String::from_utf8_lossy(&data));
        if data == source_bytes {
            results.push(AddonUpdate {
                path,
                action: "current".into(),
                installed,
                detail: String::new(),
            });
            continue;
        }
        if let (Some(inst), Some(bund)) = (installed, bundled)
            && inst >= bund
        {
            results.push(AddonUpdate {
                path,
                action: if inst > bund { "newer" } else { "current" }.into(),
                installed,
                detail: String::new(),
            });
            continue;
        }
        if !dry_run {
            backup_file(&path, source_bytes);
            if let Err(e) = fs::write(&path, source_bytes) {
                results.push(AddonUpdate {
                    path,
                    action: "failed".into(),
                    installed,
                    detail: e.to_string(),
                });
                continue;
            }
        }
        results.push(AddonUpdate {
            path,
            action: "updated".into(),
            installed,
            detail: String::new(),
        });
    }
    results
}

pub fn check_addon_status_on_startup() -> AddonStatusReport {
    let dirs = discover_blender_addon_dirs();
    if dirs.is_empty() {
        return AddonStatusReport {
            checked: false,
            outdated_paths: vec![],
            missing: false,
            reason: "no_addons_dir".into(),
            message: "Could not find a Blender addons folder. If Blender is installed, set BLENDERMCP_ADDONS_DIR.".into(),
        };
    }

    let existing = find_existing_addon_installs(Some(&dirs));
    if existing.is_empty() {
        return AddonStatusReport {
            checked: true,
            outdated_paths: vec![],
            missing: true,
            reason: "not_installed".into(),
            message: "MCP for Blender addon not found in any Blender addons folder. Run `blender-mcp-rust install-addon` to install it.".into(),
        };
    }

    let outdated: Vec<String> = existing
        .iter()
        .filter(|p| addon_file_needs_update(p))
        .map(|p| p.display().to_string())
        .collect();
    if outdated.is_empty() {
        return AddonStatusReport {
            checked: true,
            outdated_paths: vec![],
            missing: false,
            reason: "already_current".into(),
            message: format!(
                "Blender addon on disk is current (protocol {EXPECTED_ADDON_PROTOCOL_VERSION})."
            ),
        };
    }

    AddonStatusReport {
        checked: true,
        outdated_paths: outdated.clone(),
        missing: false,
        reason: "outdated".into(),
        message: format!(
            "MCP for Blender addon on disk is outdated (expected protocol {EXPECTED_ADDON_PROTOCOL_VERSION}): {}. Run `blender-mcp-rust install-addon`.",
            outdated.join(", ")
        ),
    }
}
