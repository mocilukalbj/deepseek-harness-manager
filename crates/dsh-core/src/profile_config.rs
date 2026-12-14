//! lossless block-level handling for `cordis.patch.yml` profile patches.
//!
//! The patch files are top-level YAML sequences whose items may carry
//! `!!js` tags, comments and arbitrary formatting. This module never
//! reflows YAML: it only slices the original text into top-level blocks,
//! so merging preserves the source bytes of every surviving block.

use crate::dsh_tui::TUI_PACKAGE;
use crate::maintenance::{ensure_bundles_array, has_dsh_bundle, ActionMessage, Maintenance};
use crate::process::read_json;
use crate::validation::{exact_version, package_name, CORE};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub const PATCH_FILE: &str = "cordis.patch.yml";
pub const WEB_PROFILE: &str = "web";
pub const TUI_PROFILE: &str = "dsh-tui";

/// Clean patch body written to per-profile files after unification.
pub const EMPTY_PATCH_BODY: &str = "[]\n# Unified into $DSH_HOME/cordis.patch.yml by dsh-manager; this profile patch is intentionally empty.\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileConfigPriority {
    #[default]
    WebFirst,
    TuiFirst,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YamlBlock {
    /// Exact source text of this top-level item, including its newline.
    pub raw: String,
    pub id: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedPatch {
    /// Text before the first block (comments, blanks, `---`).
    pub header: String,
    pub blocks: Vec<YamlBlock>,
}

impl ParsedPatch {
    pub fn render(&self) -> String {
        let mut out = self.header.clone();
        for block in &self.blocks {
            out.push_str(&block.raw);
        }
        out
    }

    pub fn ids(&self) -> Vec<Option<String>> {
        self.blocks.iter().map(|b| b.id.clone()).collect()
    }
}

fn yaml_scalar(raw: &str) -> String {
    let t = raw.trim();
    if let Some(rest) = t.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => break,
                '\\' => {
                    if let Some(next) = chars.next() {
                        out.push(next);
                    }
                }
                _ => out.push(c),
            }
        }
        return out;
    }
    if let Some(rest) = t.strip_prefix('\'') {
        let mut out = String::new();
        let mut chars = rest.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\'' {
                if chars.peek() == Some(&'\'') {
                    chars.next();
                    out.push('\'');
                } else {
                    break;
                }
            } else {
                out.push(c);
            }
        }
        return out;
    }
    let unquoted = match t.find(" #") {
        Some(idx) => &t[..idx],
        None => t,
    };
    unquoted.trim().to_string()
}

/// Extract `id`/`name` from the item's own mapping level only.
fn block_id_name(raw: &str) -> (Option<String>, Option<String>) {
    let mut id = None;
    let mut name = None;
    let mut key_indent: Option<usize> = None;
    for (index, line) in raw.lines().enumerate() {
        // On the first line ("- id: ...") the key column counts the dash,
        // so it aligns with the two-space indent of following key lines.
        let (trimmed, indent) = if index == 0 && line.starts_with('-') {
            let after_dash = &line[1..];
            let spaces = after_dash.len() - after_dash.trim_start_matches(' ').len();
            (&after_dash[spaces..], 1 + spaces)
        } else {
            let t = line.trim_start_matches(' ');
            (t, line.len() - t.len())
        };
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        match key_indent {
            None => key_indent = Some(indent),
            Some(expected) if indent != expected => continue,
            _ => {}
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key.trim();
        if !key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            continue;
        }
        let slot = match key {
            "id" => &mut id,
            "name" => &mut name,
            _ => continue,
        };
        if slot.is_none() {
            let parsed = yaml_scalar(value);
            if !parsed.is_empty() {
                *slot = Some(parsed);
            }
        }
    }
    (id, name)
}

/// Parse a top-level YAML sequence patch without reflowing any block.
///
/// Empty text and `[]` yield zero blocks. Anything that is not a top-level
/// sequence (a mapping, indented items, tab indentation) fails closed.
pub fn parse_patch(text: &str) -> Result<ParsedPatch, String> {
    let mut header = String::new();
    let mut block_raws: Vec<String> = Vec::new();
    let mut current: Option<String> = None;

    let mut saw_empty_sequence = false;
    for line in text.split_inclusive('\n') {
        let content = line.trim_end_matches(['\n', '\r']);
        let trimmed = content.trim();
        let is_block_start = content == "-" || content.starts_with("- ");
        if current.is_none() {
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed == "---" || trimmed == "[]" {
                if trimmed == "[]" {
                    saw_empty_sequence = true;
                }
                header.push_str(line);
                continue;
            }
            if is_block_start {
                // `[]` (empty flow sequence) followed by top-level
                // items is not a valid single document; fail closed
                // instead of silently treating the items as blocks.
                if saw_empty_sequence {
                    return Err(
                        "补丁文件在 [] 空序列之后又出现顶层序列项，拒绝处理。"
                            .into(),
                    );
                }
                current = Some(line.to_string());
                continue;
            }
            return Err("补丁文件不是顶层序列，拒绝处理。".into());
        }
        if content == "[]" {
            return Err("补丁文件在序列项之后出现 []，拒绝处理。".into());
        }
        if content.starts_with('\t') {
            return Err("补丁文件包含制表符缩进，拒绝处理。".into());
        }
        if is_block_start {
            if let Some(done) = current.take() {
                block_raws.push(done);
            }
            current = Some(line.to_string());
            continue;
        }
        current
            .as_mut()
            .expect("current block")
            .push_str(line);
    }
    if let Some(done) = current.take() {
        block_raws.push(done);
    }

    let blocks = block_raws
        .into_iter()
        .map(|raw| {
            let (id, name) = block_id_name(&raw);
            YamlBlock { raw, id, name }
        })
        .collect();
    Ok(ParsedPatch { header, blocks })
}

/// Convenience wrapper returning only the blocks.
pub fn parse_top_level_sequence(text: &str) -> Result<Vec<YamlBlock>, String> {
    parse_patch(text).map(|p| p.blocks)
}

fn now_timestamp() -> String {
    chrono::Local::now().format("%Y%m%d%H%M%S").to_string()
}

fn write_private_atomic(path: &Path, content: &str) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("路径缺少父目录：{}", path.display()))?;
    fs::create_dir_all(parent).map_err(|e| format!("无法创建目录 {}：{e}", parent.display()))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("cordis.patch.yml");
    let temp = parent.join(format!(".{name}.{}", uuid::Uuid::new_v4().simple()));
    let write_res = (|| -> Result<(), String> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .map_err(|e| format!("无法创建临时文件 {}：{e}", temp.display()))?;
        file.write_all(content.as_bytes())
            .map_err(|e| format!("写入失败 {}：{e}", temp.display()))?;
        file.flush()
            .map_err(|e| format!("刷新失败 {}：{e}", temp.display()))?;
        drop(file);
        fs::rename(&temp, path).map_err(|e| format!("原子替换失败 {}：{e}", path.display()))?;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&temp);
    }
    write_res
}

fn backup_private_file(path: &Path, timestamp: &str) -> Result<PathBuf, String> {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("路径缺少文件名：{}", path.display()))?;
    let mut destination = path.with_file_name(format!("{file_name}.bak-{timestamp}"));
    if destination.exists() {
        let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
        destination = path.with_file_name(format!("{file_name}.bak-{timestamp}-{suffix}"));
    }
    let payload = fs::read(path).map_err(|e| format!("无法读取 {}：{e}", path.display()))?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&destination)
        .map_err(|e| format!("无法创建备份 {}：{e}", destination.display()))?;
    file.write_all(&payload)
        .map_err(|e| format!("写入备份失败 {}：{e}", destination.display()))?;
    file.flush()
        .map_err(|e| format!("刷新备份失败 {}：{e}", destination.display()))?;
    Ok(destination)
}

fn read_patch_file(path: &Path) -> Result<Option<ParsedPatch>, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(parse_patch(&text).map_err(|e| format!("{}：{e}", path.display()))?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("无法读取 {}：{e}", path.display())),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SharedConfigStatus {
    Unified,
    UnifiedWithDrift,
    Separate,
    Empty,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedConfigEntryInfo {
    pub source: String,
    pub id: Option<String>,
    pub name: Option<String>,
}

/// Detection result. Exposes only ids, names, counts and drift markers;
/// never configuration values or secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedConfigStatusReport {
    pub status: SharedConfigStatus,
    pub shared_exists: bool,
    pub web_exists: bool,
    pub tui_exists: bool,
    pub shared_count: usize,
    pub web_count: usize,
    pub tui_count: usize,
    pub entries: Vec<SharedConfigEntryInfo>,
    pub drift_ids: Vec<String>,
    pub only_in_shared: Vec<String>,
    pub only_in_web: Vec<String>,
    pub only_in_tui: Vec<String>,
}

fn block_map(parsed: &ParsedPatch) -> HashMap<String, String> {
    // Blocks without an id are keyed by their exact raw text so drift
    // comparison stays lossless; only real ids surface in drift reports.
    let mut map = HashMap::new();
    for block in &parsed.blocks {
        let key = block.id.clone().unwrap_or_else(|| block.raw.clone());
        map.insert(key, block.raw.clone());
    }
    map
}

fn clean_header(header: &str, has_blocks: bool) -> String {
    if !has_blocks {
        return header.to_string();
    }
    let mut out = String::new();
    for line in header.split_inclusive('\n') {
        if line.trim() == "[]" {
            continue;
        }
        out.push_str(line);
    }
    out
}

/// Merge a shared patch with a drifted profile-local patch for
/// split: local blocks win on same-id conflicts (in the shared
/// block's position), local-only blocks are appended in local order,
/// and unconflicted shared blocks are kept verbatim. Header comes
/// from the shared file; `[]` lines are stripped when blocks exist.
fn merge_shared_with_local(shared: &ParsedPatch, local: &ParsedPatch) -> String {
    let mut local_by_id: HashMap<String, &YamlBlock> = HashMap::new();
    for block in &local.blocks {
        if let Some(id) = &block.id {
            local_by_id.insert(id.clone(), block);
        }
    }
    let shared_ids: HashSet<&str> = shared
        .blocks
        .iter()
        .filter_map(|b| b.id.as_deref())
        .collect();

    let mut out = clean_header(&shared.header, true);
    let mut push_block = |raw: &str| {
        out.push_str(raw);
        if !out.ends_with('\n') {
            out.push('\n');
        }
    };
    for block in &shared.blocks {
        match block.id.as_deref().and_then(|id| local_by_id.get(id)) {
            Some(local_block) => push_block(&local_block.raw),
            None => push_block(&block.raw),
        }
    }
    for block in &local.blocks {
        let append = match block.id.as_deref() {
            Some(id) => !shared_ids.contains(id),
            None => true,
        };
        if append {
            push_block(&block.raw);
        }
    }
    out
}

fn validate_mergeable(parsed: &ParsedPatch, label: &str) -> Result<(), String> {
    let mut seen = HashSet::new();
    for block in &parsed.blocks {
        let Some(id) = &block.id else {
            return Err(format!("{label}存在缺少 id 的条目，拒绝合并。"));
        };
        if !seen.insert(id.clone()) {
            return Err(format!("{label}存在重复 id 的条目，拒绝合并。"));
        }
    }
    Ok(())
}

impl<H: crate::maintenance::HostOps> Maintenance<H> {
    pub fn shared_patch_path(&self) -> PathBuf {
        self.dsh_home.join(PATCH_FILE)
    }

    pub fn profile_patch_path(&self, profile: &str) -> Result<PathBuf, String> {
        Ok(self.profile_path(profile)?.join(PATCH_FILE))
    }

    fn load_three_patches(
        &self,
    ) -> Result<
        (
            Option<ParsedPatch>,
            Option<ParsedPatch>,
            Option<ParsedPatch>,
        ),
        String,
    > {
        let shared = read_patch_file(&self.shared_patch_path())?;
        let web = read_patch_file(&self.profile_patch_path(WEB_PROFILE)?)?;
        let tui = read_patch_file(&self.profile_patch_path(TUI_PROFILE)?)?;
        Ok((shared, web, tui))
    }

    pub fn shared_config_status(&self) -> Result<SharedConfigStatusReport, String> {
        let (shared, web, tui) = self.load_three_patches()?;
        let empty = ParsedPatch::default();
        let shared_ref = shared.as_ref().unwrap_or(&empty);
        let web_ref = web.as_ref().unwrap_or(&empty);
        let tui_ref = tui.as_ref().unwrap_or(&empty);

        let mut entries = Vec::new();
        for (source, parsed) in [
            ("shared", shared_ref),
            (WEB_PROFILE, web_ref),
            (TUI_PROFILE, tui_ref),
        ] {
            for block in &parsed.blocks {
                entries.push(SharedConfigEntryInfo {
                    source: source.to_string(),
                    id: block.id.clone(),
                    name: block.name.clone(),
                });
            }
        }

        let id_set = |parsed: &ParsedPatch| -> HashSet<String> {
            parsed
                .blocks
                .iter()
                .filter_map(|b| b.id.clone())
                .collect()
        };
        let shared_ids = id_set(shared_ref);
        let web_ids = id_set(web_ref);
        let tui_ids = id_set(tui_ref);
        let sorted = |mut ids: Vec<String>| {
            ids.sort();
            ids.dedup();
            ids
        };
        let only_in_shared = sorted(
            shared_ids
                .iter()
                .filter(|id| !web_ids.contains(*id) && !tui_ids.contains(*id))
                .cloned()
                .collect(),
        );
        let only_in_web = sorted(
            web_ids
                .iter()
                .filter(|id| !shared_ids.contains(*id) && !tui_ids.contains(*id))
                .cloned()
                .collect(),
        );
        let only_in_tui = sorted(
            tui_ids
                .iter()
                .filter(|id| !shared_ids.contains(*id) && !web_ids.contains(*id))
                .cloned()
                .collect(),
        );

        let shared_map = block_map(shared_ref);
        let mut drift = HashSet::new();
        let mut has_drift = false;
        for parsed in [web_ref, tui_ref] {
            for block in &parsed.blocks {
                let key = block.id.clone().unwrap_or_else(|| block.raw.clone());
                match shared_map.get(&key) {
                    Some(shared_raw) if *shared_raw == block.raw => {}
                    _ => {
                        has_drift = true;
                        if let Some(id) = &block.id {
                            drift.insert(id.clone());
                        }
                    }
                }
            }
        }

        let total = shared_ref.blocks.len() + web_ref.blocks.len() + tui_ref.blocks.len();
        let status = if total == 0 {
            SharedConfigStatus::Empty
        } else if shared.is_some() {
            if has_drift {
                SharedConfigStatus::UnifiedWithDrift
            } else {
                SharedConfigStatus::Unified
            }
        } else {
            SharedConfigStatus::Separate
        };

        Ok(SharedConfigStatusReport {
            status,
            shared_exists: shared.is_some(),
            web_exists: web.is_some(),
            tui_exists: tui.is_some(),
            shared_count: shared_ref.blocks.len(),
            web_count: web_ref.blocks.len(),
            tui_count: tui_ref.blocks.len(),
            entries,
            drift_ids: sorted(drift.into_iter().collect()),
            only_in_shared,
            only_in_web,
            only_in_tui,
        })
    }

    pub fn unify_profile_config(
        &self,
        priority: ProfileConfigPriority,
    ) -> Result<ActionMessage, String> {
        self.stop_normal()?;

        let shared_path = self.shared_patch_path();
        let web_path = self.profile_patch_path(WEB_PROFILE)?;
        let tui_path = self.profile_patch_path(TUI_PROFILE)?;
        let (shared, web, tui) = self.load_three_patches()?;
        if let Some(p) = &shared {
            validate_mergeable(p, "共享配置")?;
        }
        if let Some(p) = &web {
            validate_mergeable(p, "web profile 补丁")?;
        }
        if let Some(p) = &tui {
            validate_mergeable(p, "dsh-tui profile 补丁")?;
        }

        let empty = ParsedPatch::default();
        let shared_ref = shared.as_ref().unwrap_or(&empty);
        let web_ref = web.as_ref().unwrap_or(&empty);
        let tui_ref = tui.as_ref().unwrap_or(&empty);
        let (priority_parsed, other_parsed, priority_label) = match priority {
            ProfileConfigPriority::WebFirst => (web_ref, tui_ref, "web"),
            ProfileConfigPriority::TuiFirst => (tui_ref, web_ref, "dsh-tui"),
        };

        let timestamp = now_timestamp();
        let mut backups = Vec::new();
        for path in [&shared_path, &web_path, &tui_path] {
            if path.is_file() {
                let content = fs::read(path)
                    .map_err(|e| format!("无法读取 {}：{e}", path.display()))?;
                if !content.is_empty() {
                    backups.push(backup_private_file(path, &timestamp)?);
                }
            }
        }

        let raw_map = |parsed: &ParsedPatch| -> HashMap<String, String> {
            parsed
                .blocks
                .iter()
                .filter_map(|b| b.id.clone().map(|id| (id, b.raw.clone())))
                .collect()
        };
        let shared_map = raw_map(shared_ref);
        let other_map = raw_map(other_parsed);
        let priority_map = raw_map(priority_parsed);

        let mut order: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for parsed in [priority_parsed, other_parsed, shared_ref] {
            for block in &parsed.blocks {
                if let Some(id) = &block.id {
                    if seen.insert(id.clone()) {
                        order.push(id.clone());
                    }
                }
            }
        }

        let merged_count = order.len();
        let header = clean_header(&priority_parsed.header, !priority_parsed.blocks.is_empty());
        let header = if !header.trim().is_empty() {
            header
        } else {
            let other_header =
                clean_header(&other_parsed.header, !other_parsed.blocks.is_empty());
            if !other_header.trim().is_empty() {
                other_header
            } else {
                let shared_header =
                    clean_header(&shared_ref.header, !shared_ref.blocks.is_empty());
                if !shared_header.trim().is_empty() {
                    shared_header
                } else {
                    "# Unified profile config shared by the web and dsh-tui profiles.\n"
                        .to_string()
                }
            }
        };

        let mut merged = header;
        for id in &order {
            let raw = priority_map
                .get(id)
                .or_else(|| other_map.get(id))
                .or_else(|| shared_map.get(id))
                .expect("merged id");
            merged.push_str(raw);
            if !merged.ends_with('\n') {
                merged.push('\n');
            }
        }
        if merged_count == 0 {
            // A comment-only file parses as YAML null, not an empty
            // sequence; the shared file must contain a valid `[]`.
            let mut empty_doc = clean_header(&merged, true);
            if !empty_doc.is_empty() && !empty_doc.ends_with('\n') {
                empty_doc.push('\n');
            }
            empty_doc.push_str("[]\n");
            merged = empty_doc;
        }

        write_private_atomic(&shared_path, &merged)?;

        for path in [&web_path, &tui_path] {
            if path.exists() {
                write_private_atomic(path, EMPTY_PATCH_BODY)?;
            }
        }

        Ok(ActionMessage {
            message: format!(
                "已统一共享配置：合并 {merged_count} 项（优先 {priority_label}），生成 {} 个备份；普通后端保持停止。",
                backups.len()
            ),
        })
    }

    pub fn split_profile_config(&self) -> Result<ActionMessage, String> {
        // Splitting rewrites live config files; stop the normal
        // backend first (same guard as unify).
        self.stop_normal()?;

        let shared_path = self.shared_patch_path();
        let shared_text = fs::read_to_string(&shared_path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "共享配置不存在，无法拆回。".to_string()
            } else {
                format!("无法读取 {}：{e}", shared_path.display())
            }
        })?;
        let parsed = parse_patch(&shared_text)?;

        // Drift: a profile-local patch carrying entries that diverge
        // from (or are absent in) the shared file. Splitting must
        // preserve those local overrides instead of overwriting them
        // with the shared text.
        let status = self.shared_config_status()?;
        let has_drift = status.status == SharedConfigStatus::UnifiedWithDrift;

        // Back up every non-empty file we are about to overwrite:
        // the shared file and any existing non-empty profile patch.
        let timestamp = now_timestamp();
        let mut backups: Vec<PathBuf> = Vec::new();
        if !shared_text.is_empty() {
            backups.push(backup_private_file(&shared_path, &timestamp)?);
        }
        let mut local_patches: HashMap<&str, Option<ParsedPatch>> = HashMap::new();
        for profile in [WEB_PROFILE, TUI_PROFILE] {
            let path = self.profile_patch_path(profile)?;
            local_patches.insert(profile, read_patch_file(&path)?);
            if path.is_file() {
                let content = fs::read(&path)
                    .map_err(|e| format!("无法读取 {}：{e}", path.display()))?;
                if !content.is_empty() {
                    backups.push(backup_private_file(&path, &timestamp)?);
                }
            }
        }

        let base_body = if parsed.blocks.is_empty() {
            EMPTY_PATCH_BODY.to_string()
        } else {
            shared_text.clone()
        };
        let count = parsed.blocks.len();
        let mut written: Vec<&str> = Vec::new();
        for profile in [WEB_PROFILE, TUI_PROFILE] {
            let dir = self.profile_path(profile)?;
            // Only write into profile directories that already exist;
            // never force-create e.g. profiles/dsh-tui during a split.
            if !dir.is_dir() {
                continue;
            }
            let body = if has_drift {
                match local_patches.get(profile).and_then(|p| p.as_ref()) {
                    Some(local) if !local.blocks.is_empty() => {
                        merge_shared_with_local(&parsed, local)
                    }
                    _ => base_body.clone(),
                }
            } else {
                base_body.clone()
            };
            write_private_atomic(&dir.join(PATCH_FILE), &body)?;
            written.push(profile);
        }
        fs::remove_file(&shared_path)
            .map_err(|e| format!("无法移除共享配置 {}：{e}", shared_path.display()))?;

        let drift_note = if has_drift {
            "；检测到 profile 本地漂移条目，已合并保留本地覆盖项"
        } else {
            ""
        };
        Ok(ActionMessage {
            message: format!(
                "已拆回独立配置：{count} 项已回写 {} profile{drift_note}，共生成 {} 个备份；普通后端保持停止。",
                written.join(" 与 "),
                backups.len()
            ),
        })
    }

    pub fn plugin_sync(
        &self,
        from_profile: &str,
        to_profile: &str,
        package: &str,
    ) -> Result<ActionMessage, String> {
        if from_profile == to_profile {
            return Err("来源与目标 profile 相同，无需同步。".into());
        }
        let name = package_name(package)?;
        if name == TUI_PACKAGE {
            return Err(
                "dsh-tui 由专用管理引擎管理，请通过 dsh-tui 安装、切换或卸载操作处理。"
                    .into(),
            );
        }
        if name == CORE || name.starts_with("@deepseek-ai/dsh-") {
            return Err("官方内核组件随内核统一管理，不能同步。".into());
        }
        let from_path = self.profile_path(from_profile)?;
        let to_path = self.profile_path(to_profile)?;

        let source_data: Value = read_json(&from_path.join("package.json"))?;
        let spec = source_data
            .get("dependencies")
            .and_then(|d| d.get(&name))
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| "来源 profile 中不存在此插件。".to_string())?;
        let is_local = spec.starts_with("link:") || spec.starts_with("file:");
        if !is_local && exact_version(&spec).is_err() {
            return Err("仅支持按精确版本或 link:/file: 规格同步插件。".into());
        }

        let source_installed: Value = read_json(
            &from_path
                .join("node_modules")
                .join(&name)
                .join("package.json"),
        )
        .map_err(|_| "来源插件未安装，无法同步。请先在来源 profile 中安装它。".to_string())?;
        let declares_ui = source_installed.get("dsh").and_then(|d| d.get("ui")).is_some()
            || source_installed.get("ui").is_some();
        if declares_ui {
            return Err("UI 插件与前端绑定，不能跨 profile 同步。".into());
        }
        let source_enabled = source_data
            .get("dsh")
            .and_then(|d| d.get("profile"))
            .and_then(|p| p.get("bundles"))
            .and_then(Value::as_array)
            .map(|arr| arr.iter().any(|v| v.as_str() == Some(name.as_str())))
            .unwrap_or(false);

        self.stop_normal()?;

        let pnpm = self.tool("pnpm")?;
        // Local specs are complete pnpm arguments by themselves
        // (`link:...` / `file:...`); prefixing `name@` would corrupt them.
        let add_arg = if is_local {
            spec.clone()
        } else {
            format!("{name}@{spec}")
        };
        let mut args = vec![
            "--dir".to_string(),
            to_path.to_string_lossy().into_owned(),
            "add".into(),
            "--save-exact".into(),
            add_arg,
            "--ignore-scripts".into(),
        ];
        if to_path.join("pnpm-workspace.yaml").is_file() {
            args.push("-w".into());
        }
        args.extend([
            "--yes".into(),
            "--config.interactive=false".into(),
            "--config.confirm-modules-purge=false".into(),
            "--config.update-notifier=false".into(),
            "--reporter=append-only".into(),
        ]);
        self.run_streaming(&pnpm, &args, None, std::time::Duration::from_secs(900))
            .map_err(|e| e.into_message())?;

        let target_file = to_path.join("package.json");
        let mut target_data: Value = read_json(&target_file)?;
        let recorded = target_data
            .get("dependencies")
            .and_then(|d| d.get(&name))
            .and_then(Value::as_str)
            .map(str::to_string);
        if recorded.is_none() {
            return Err(
                "同步后的目标 profile 未记录此插件，请刷新并查看日志；未自动启用。".into(),
            );
        }
        if source_enabled {
            if let Ok(installed) = read_json::<Value>(
                &to_path
                    .join("node_modules")
                    .join(&name)
                    .join("package.json"),
            ) {
                if has_dsh_bundle(&installed) {
                    let bundles = ensure_bundles_array(&mut target_data);
                    if !bundles
                        .iter()
                        .any(|v| v.as_str() == Some(name.as_str()))
                    {
                        bundles.push(Value::String(name.clone()));
                    }
                    crate::process::atomic_json(&target_file, &target_data)?;
                }
            }
        }
        Ok(ActionMessage {
            message: format!(
                "已将插件 {name} 从 {from_profile} 同步到 {to_profile}（规格 {spec}）。"
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_flow_sequence_are_zero_items() {
        assert_eq!(parse_patch("").unwrap().blocks.len(), 0);
        assert_eq!(parse_patch("   \n\n").unwrap().blocks.len(), 0);
        assert_eq!(parse_patch("[]").unwrap().blocks.len(), 0);
        assert_eq!(parse_patch("[]\n# comment\n").unwrap().blocks.len(), 0);
    }

    #[test]
    fn invalid_top_level_fails_closed() {
        assert!(parse_patch("key: value\n").is_err());
        assert!(parse_patch("- just-a-string\n- [1, 2]\n").is_ok());
        assert!(parse_patch("- id: a\n\tbad: 1\n").is_err());
    }

    #[test]
    fn ids_and_names_extracted_without_touching_js_bodies() {
        let text = "- id: \"quoted-id\"\n  name: 'Quoted Name'\n  fn: !!js function() { return \"id: not-a-key\"; }\n- name: Second\n  id: second # trailing comment\n  nested:\n    id: nested-must-not-win\n";
        let parsed = parse_patch(text).unwrap();
        assert_eq!(parsed.blocks[0].id.as_deref(), Some("quoted-id"));
        assert_eq!(parsed.blocks[0].name.as_deref(), Some("Quoted Name"));
        assert_eq!(parsed.blocks[1].id.as_deref(), Some("second"));
        assert_eq!(parsed.blocks[1].name.as_deref(), Some("Second"));
        assert_eq!(parsed.render(), text);
    }
}





