//! lossless block-level handling for `cordis.patch.yml` profile patches.
//!
//! The patch files are top-level YAML sequences whose items may carry
//! `!!js` tags, comments and arbitrary formatting. This module never
//! reflows YAML: it only slices the original text into top-level blocks,
//! so merging preserves the source bytes of every surviving block.

use crate::dsh_tui::TUI_PACKAGE;
use crate::i18n::t;
use crate::maintenance::{ensure_bundles_array, has_dsh_bundle, ActionMessage, Maintenance};
use crate::process::read_json;
use crate::tf;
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
    /// True when the item carries a top-level `insert:` sequence
    /// (Cordis insert patch). Such items may omit the top-level `id`
    /// (root insert) or carry one naming the target group.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_insert: bool,
    /// Ids of the nested items inside the `insert:` sequence, in
    /// source order. Empty for non-insert items.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub insert_ids: Vec<String>,
    /// True when the top-level `insert:` carries an inline value
    /// other than empty or `[]` (a scalar or flow sequence). Such
    /// blocks cannot be merged safely; validation rejects them.
    #[serde(default, skip_serializing_if = "is_false")]
    pub insert_value_invalid: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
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

/// Split a sequence-item line into `(dash_indent, key_column, rest)`,
/// where `rest` is the text after the dash and following spaces and
/// `key_column` is where the item's first key starts.
fn dash_line_info(content: &str) -> Option<(usize, usize, &str)> {
    let indent = content.len() - content.trim_start_matches(' ').len();
    let rest = &content[indent..];
    if rest == "-" {
        return Some((indent, indent + 1, ""));
    }
    let after = rest.strip_prefix("- ")?;
    let spaces = after.len() - after.trim_start_matches(' ').len();
    Some((indent, indent + 2 + spaces, &after[spaces..]))
}

/// Dash indent of a nested item's first line.
fn sub_dash_indent(raw: &str) -> Option<usize> {
    raw.lines()
        .next()
        .and_then(dash_line_info)
        .map(|(indent, _, _)| indent)
}

fn plain_line_info(content: &str) -> (usize, &str) {
    let indent = content.len() - content.trim_start_matches(' ').len();
    (indent, &content[indent..])
}

/// Effective `(indent, text)` of a line for key matching: sequence
/// dashes are counted so `- id: x` and the following `  id: x` keys
/// share the same column.
fn effective_line(content: &str) -> (usize, &str) {
    match dash_line_info(content) {
        Some((_, key_column, rest)) => (key_column, rest),
        None => plain_line_info(content),
    }
}

fn is_key_charset(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Top-level mapping key column of a block: from the first dash line
/// when it carries a key, otherwise from the first key line.
fn block_key_column(lines: &[&str]) -> Option<usize> {
    for (index, line) in lines.iter().enumerate() {
        let (indent, trimmed) = effective_line(line);
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        // A nested dash line never sets the top column.
        if index > 0 && dash_line_info(line).is_some() {
            continue;
        }
        return Some(indent);
    }
    None
}

#[derive(Debug, Default)]
struct BlockMeta {
    id: Option<String>,
    name: Option<String>,
    is_insert: bool,
    insert_value_invalid: bool,
}

/// Inline value text after `key:`, with any trailing ` #...`
/// comment stripped.
fn inline_value(value: &str) -> &str {
    let v = match value.find(" #") {
        Some(idx) => &value[..idx],
        None => value,
    };
    v.trim()
}

/// Extract `id`/`name` and `insert` presence from the item's own
/// mapping level only (nested items under `insert:` are ignored here).
fn block_meta(raw: &str) -> BlockMeta {
    let lines: Vec<&str> = raw.lines().collect();
    let Some(key_indent) = block_key_column(&lines) else {
        return BlockMeta::default();
    };
    let mut meta = BlockMeta::default();
    for (index, line) in lines.iter().enumerate() {
        // Nested sequence items belong to a child mapping, not this one.
        if index > 0 && dash_line_info(line).is_some() {
            continue;
        }
        let (indent, trimmed) = effective_line(line);
        if indent != key_indent || trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key.trim();
        if !is_key_charset(key) {
            continue;
        }
        match key {
            "id" | "name" => {
                let slot = if key == "id" {
                    &mut meta.id
                } else {
                    &mut meta.name
                };
                if slot.is_none() {
                    let parsed = yaml_scalar(value);
                    if !parsed.is_empty() {
                        *slot = Some(parsed);
                    }
                }
            }
            "insert" => {
                meta.is_insert = true;
                let value = inline_value(value);
                if !value.is_empty() && value != "[]" {
                    meta.insert_value_invalid = true;
                }
            }
            _ => {}
        }
    }
    meta
}

/// One nested item of an `insert:` sequence: its extracted `id`
/// (when present) and its exact source slice.
#[derive(Debug, Clone)]
struct InsertSubBlock {
    id: Option<String>,
    raw: String,
}

/// An insert block sliced into header lines (everything before the
/// first nested item, including the `insert:` key line), the nested
/// items, and any trailing top-level lines after the nested items.
/// Header + subs + trailer always reassemble the original raw text.
#[derive(Debug, Default)]
struct InsertParts {
    header: String,
    subs: Vec<InsertSubBlock>,
    trailer: String,
}

fn sub_block_id(raw: &str) -> Option<String> {
    let lines: Vec<&str> = raw.lines().collect();
    let Some(sub_key_column) = block_key_column(&lines) else {
        return None;
    };
    for (index, line) in lines.iter().enumerate() {
        if index > 0 && dash_line_info(line).is_some() {
            continue;
        }
        let (indent, trimmed) = effective_line(line);
        if indent != sub_key_column {
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        if key.trim() == "id" {
            let parsed = yaml_scalar(value);
            if !parsed.is_empty() {
                return Some(parsed);
            }
        }
    }
    None
}

/// Slice an insert block at its nested sequence items. Items are the
/// dash lines indented past the top level that follow the top-level
/// `insert:` key; deeper dash lines stay inside their parent item.
fn split_insert_block(raw: &str) -> InsertParts {
    let lines: Vec<&str> = raw.split_inclusive('\n').collect();
    let stripped: Vec<&str> = lines
        .iter()
        .map(|l| l.trim_end_matches(['\n', '\r']))
        .collect();
    let key_indent = block_key_column(&stripped);
    let mut parts = InsertParts::default();
    let mut seen_insert_key = false;
    let mut nested_indent: Option<usize> = None;
    let mut current: Option<String> = None;
    let mut in_trailer = false;

    let finish_sub = |parts: &mut InsertParts, current: &mut Option<String>| {
        if let Some(done) = current.take() {
            let id = sub_block_id(&done);
            parts.subs.push(InsertSubBlock { id, raw: done });
        }
    };

    for (index, line) in lines.iter().enumerate() {
        let content = stripped[index];
        let trimmed = content.trim();
        let blank_or_comment = trimmed.is_empty() || trimmed.starts_with('#');
        let dash = dash_line_info(content);

        if current.is_none() && !in_trailer {
            // Header phase: collect lines until the first nested item.
            if seen_insert_key {
                if let Some((indent, _, _)) = dash.filter(|(indent, _, _)| *indent > 0) {
                    if nested_indent.is_none() {
                        nested_indent = Some(indent);
                    }
                    if Some(indent) == nested_indent {
                        current = Some((*line).to_string());
                        continue;
                    }
                }
                // The next top-level key before any nested item ends
                // the insert sequence; a list under that key belongs
                // to the following key, never to `insert:`.
                if !blank_or_comment && dash.is_none() {
                    let (indent, _) = plain_line_info(content);
                    if key_indent.is_some_and(|k| indent <= k) {
                        in_trailer = true;
                        parts.trailer.push_str(line);
                        continue;
                    }
                }
            }
            parts.header.push_str(line);
            // Detect the top-level `insert:` key on this line. Only
            // an empty inline value starts a block sequence worth
            // scanning: `[]` is already a complete empty flow
            // sequence, and any other inline value is not scanned
            // for nested items at all.
            let is_nested_dash = index > 0 && dash.is_some();
            if !is_nested_dash {
                let (indent, text) = effective_line(content);
                if Some(indent) == key_indent && !blank_or_comment {
                    if let Some((key, value)) = text.split_once(':') {
                        if key.trim() == "insert" && inline_value(value).is_empty() {
                            seen_insert_key = true;
                        }
                    }
                }
            }
            continue;
        }

        if in_trailer {
            parts.trailer.push_str(line);
            continue;
        }

        // Inside the nested sequence.
        if let Some((indent, _, _)) = dash {
            if Some(indent) == nested_indent {
                finish_sub(&mut parts, &mut current);
                current = Some((*line).to_string());
                continue;
            }
        }
        let (indent, _) = plain_line_info(content);
        if !blank_or_comment && key_indent.is_some_and(|k| indent <= k) {
            // A fresh top-level key ends the nested sequence.
            finish_sub(&mut parts, &mut current);
            in_trailer = true;
            parts.trailer.push_str(line);
            continue;
        }
        current
            .as_mut()
            .expect("current sub block")
            .push_str(line);
    }
    finish_sub(&mut parts, &mut current);
    parts
}

fn push_line(out: &mut String, text: &str) {
    out.push_str(text);
    if !out.ends_with('\n') {
        out.push('\n');
    }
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
                    return Err(t(
                        "补丁文件在 [] 空序列之后又出现顶层序列项，拒绝处理。",
                        "修補檔案在 [] 空序列之後又出現頂層序列項目，拒絕處理。",
                        "Patch file has top-level sequence items after an empty [] sequence; refusing to process.",
                    )
                    .into());
                }
                current = Some(line.to_string());
                continue;
            }
            return Err(t(
                "补丁文件不是顶层序列，拒绝处理。",
                "修補檔案不是頂層序列，拒絕處理。",
                "Patch file is not a top-level YAML sequence; refusing to process.",
            )
            .into());
        }
        if content == "[]" {
            return Err(t(
                "补丁文件在序列项之后出现 []，拒绝处理。",
                "修補檔案在序列項目之後出現 []，拒絕處理。",
                "Patch file contains [] after sequence items; refusing to process.",
            )
            .into());
        }
        if content.starts_with('\t') {
            return Err(t(
                "补丁文件包含制表符缩进，拒绝处理。",
                "修補檔案包含 Tab 縮排，拒絕處理。",
                "Patch file uses tab indentation; refusing to process.",
            )
            .into());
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
            let meta = block_meta(&raw);
            let insert_ids = if meta.is_insert {
                split_insert_block(&raw)
                    .subs
                    .iter()
                    .filter_map(|sub| sub.id.clone())
                    .collect()
            } else {
                Vec::new()
            };
            YamlBlock {
                raw,
                id: meta.id,
                name: meta.name,
                is_insert: meta.is_insert,
                insert_ids,
                insert_value_invalid: meta.insert_value_invalid,
            }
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
    let parent = path.parent().ok_or_else(|| {
        tf!(
            "路径缺少父目录：{}",
            "路徑缺少父目錄：{}",
            "Path has no parent directory: {}",
            path.display()
        )
    })?;
    fs::create_dir_all(parent).map_err(|e| {
        tf!(
            "无法创建目录 {}：{e}",
            "無法建立目錄 {}：{e}",
            "Failed to create directory {}: {e}",
            parent.display()
        )
    })?;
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
            .map_err(|e| {
                tf!(
                    "无法创建临时文件 {}：{e}",
                    "無法建立暫存檔 {}：{e}",
                    "Failed to create temporary file {}: {e}",
                    temp.display()
                )
            })?;
        file.write_all(content.as_bytes()).map_err(|e| {
            tf!(
                "写入失败 {}：{e}",
                "寫入失敗 {}：{e}",
                "Failed to write {}: {e}",
                temp.display()
            )
        })?;
        file.flush().map_err(|e| {
            tf!(
                "刷新失败 {}：{e}",
                "重新整理緩衝區失敗 {}：{e}",
                "Failed to flush {}: {e}",
                temp.display()
            )
        })?;
        drop(file);
        fs::rename(&temp, path).map_err(|e| {
            tf!(
                "原子替换失败 {}：{e}",
                "原子替換失敗 {}：{e}",
                "Failed to atomically replace {}: {e}",
                path.display()
            )
        })?;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&temp);
    }
    write_res
}

fn backup_private_file(path: &Path, timestamp: &str) -> Result<PathBuf, String> {
    let file_name = path.file_name().and_then(|n| n.to_str()).ok_or_else(|| {
        tf!(
            "路径缺少文件名：{}",
            "路徑缺少檔名：{}",
            "Path has no file name: {}",
            path.display()
        )
    })?;
    let mut destination = path.with_file_name(format!("{file_name}.bak-{timestamp}"));
    if destination.exists() {
        let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
        destination = path.with_file_name(format!("{file_name}.bak-{timestamp}-{suffix}"));
    }
    let payload = fs::read(path).map_err(|e| {
        tf!(
            "无法读取 {}：{e}",
            "無法讀取 {}：{e}",
            "Failed to read {}: {e}",
            path.display()
        )
    })?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&destination)
        .map_err(|e| {
            tf!(
                "无法创建备份 {}：{e}",
                "無法建立備份 {}：{e}",
                "Failed to create backup {}: {e}",
                destination.display()
            )
        })?;
    file.write_all(&payload).map_err(|e| {
        tf!(
            "写入备份失败 {}：{e}",
            "寫入備份失敗 {}：{e}",
            "Failed to write backup {}: {e}",
            destination.display()
        )
    })?;
    file.flush().map_err(|e| {
        tf!(
            "刷新备份失败 {}：{e}",
            "重新整理備份緩衝區失敗 {}：{e}",
            "Failed to flush backup {}: {e}",
            destination.display()
        )
    })?;
    Ok(destination)
}

fn read_patch_file(path: &Path) -> Result<Option<ParsedPatch>, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(parse_patch(&text).map_err(|e| format!("{}：{e}", path.display()))?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(tf!(
            "无法读取 {}：{e}",
            "無法讀取 {}：{e}",
            "Failed to read {}: {e}",
            path.display()
        )),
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
    /// True for Cordis `insert:` blocks; `id` then names the target
    /// group (None for a root insert) and `insert_ids` lists the
    /// nested item ids being inserted.
    #[serde(default)]
    pub is_insert: bool,
    #[serde(default)]
    pub insert_ids: Vec<String>,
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

/// Identity of one logical entry for drift comparison. Non-insert
/// blocks key on their top-level id; insert blocks key per nested
/// item on (target group, nested id) so partial overlaps compare per
/// item. Entries that cannot be named key on their exact raw text.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum EntryKey {
    Id(String),
    Insert(Option<String>, String),
    Raw(String),
}

#[derive(Debug, Clone)]
struct FlatEntry {
    key: EntryKey,
    raw: String,
    /// Name surfaced in drift / only-in reports, when the entry has one.
    name: Option<String>,
}

fn flatten_blocks(parsed: &ParsedPatch) -> Vec<FlatEntry> {
    let mut out = Vec::new();
    for block in &parsed.blocks {
        if block.is_insert {
            let parts = split_insert_block(&block.raw);
            if parts.subs.is_empty() {
                let name = block.id.as_ref().map(|id| format!("insert:{id}"));
                out.push(FlatEntry {
                    key: EntryKey::Raw(block.raw.clone()),
                    raw: block.raw.clone(),
                    name,
                });
                continue;
            }
            let last = parts.subs.len() - 1;
            for (index, sub) in parts.subs.iter().enumerate() {
                let mut raw = sub.raw.clone();
                if index == last {
                    raw.push_str(&parts.trailer);
                }
                match &sub.id {
                    Some(nested_id) => out.push(FlatEntry {
                        key: EntryKey::Insert(block.id.clone(), nested_id.clone()),
                        raw,
                        name: Some(nested_id.clone()),
                    }),
                    None => out.push(FlatEntry {
                        key: EntryKey::Raw(raw.clone()),
                        raw,
                        name: None,
                    }),
                }
            }
        } else if let Some(id) = &block.id {
            out.push(FlatEntry {
                key: EntryKey::Id(id.clone()),
                raw: block.raw.clone(),
                name: Some(id.clone()),
            });
        } else {
            out.push(FlatEntry {
                key: EntryKey::Raw(block.raw.clone()),
                raw: block.raw.clone(),
                name: None,
            });
        }
    }
    out
}

fn entry_map(parsed: &ParsedPatch) -> HashMap<EntryKey, String> {
    flatten_blocks(parsed)
        .into_iter()
        .map(|entry| (entry.key, entry.raw))
        .collect()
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
    // Local non-insert blocks win on same-id conflicts.
    let mut local_by_id: HashMap<String, &YamlBlock> = HashMap::new();
    for block in &local.blocks {
        if !block.is_insert {
            if let Some(id) = &block.id {
                local_by_id.insert(id.clone(), block);
            }
        }
    }
    let shared_ids: HashSet<&str> = shared
        .blocks
        .iter()
        .filter(|b| !b.is_insert)
        .filter_map(|b| b.id.as_deref())
        .collect();

    // Local insert sub-entries as
    // (target group, nested id, raw slice, block index, sub index),
    // matched against shared insert blocks one item at a time.
    let mut local_subs: Vec<(Option<String>, Option<String>, String, usize, usize)> =
        Vec::new();
    let mut local_insert_parts: Vec<(usize, InsertParts)> = Vec::new();
    for (block_idx, block) in local.blocks.iter().enumerate() {
        if !block.is_insert {
            continue;
        }
        let parts = split_insert_block(&block.raw);
        for (sub_idx, sub) in parts.subs.iter().enumerate() {
            local_subs.push((
                block.id.clone(),
                sub.id.clone(),
                sub.raw.clone(),
                block_idx,
                sub_idx,
            ));
        }
        local_insert_parts.push((block_idx, parts));
    }
    let mut consumed: HashSet<(usize, usize)> = HashSet::new();
    // Local sub-entries that override a shared sub-entry but use a
    // different dash indent. Splicing them into the shared block
    // would produce invalid YAML, so the shared sub-entry is dropped
    // and these stay unconsumed to be appended later as part of
    // their own local block, at their original indentation.
    let mut released: HashSet<(usize, usize)> = HashSet::new();

    // What the shared file already inserts, per target group.
    let mut shared_insert_keys: HashSet<(Option<String>, String)> = HashSet::new();
    let mut shared_insert_sub_raws: HashSet<(Option<String>, String)> = HashSet::new();
    let mut shared_insert_block_raws: HashSet<String> = HashSet::new();
    for block in &shared.blocks {
        if !block.is_insert {
            continue;
        }
        shared_insert_block_raws.insert(block.raw.clone());
        let parts = split_insert_block(&block.raw);
        for sub in &parts.subs {
            shared_insert_sub_raws.insert((block.id.clone(), sub.raw.clone()));
            if let Some(nested_id) = &sub.id {
                shared_insert_keys.insert((block.id.clone(), nested_id.clone()));
            }
        }
    }

    let mut out = clean_header(&shared.header, true);
    let mut push_block = |raw: &str| {
        out.push_str(raw);
        if !out.ends_with('\n') {
            out.push('\n');
        }
    };
    for block in &shared.blocks {
        if block.is_insert {
            let parts = split_insert_block(&block.raw);
            if parts.subs.is_empty() {
                push_block(&block.raw);
                continue;
            }
            let target = block.id.clone();
            let shared_indent = parts.subs.first().and_then(|s| sub_dash_indent(&s.raw));
            let mut merged = parts.header.clone();
            let mut modified = false;
            let mut kept_any = false;
            for sub in &parts.subs {
                let mut override_idx: Option<usize> = None;
                for (idx, (local_target, local_id, local_raw, block_idx, sub_idx)) in
                    local_subs.iter().enumerate()
                {
                    if consumed.contains(&(*block_idx, *sub_idx)) || *local_target != target {
                        continue;
                    }
                    let matches = match (&sub.id, local_id) {
                        (Some(shared_id), Some(local_id)) => shared_id == local_id,
                        (None, None) => &sub.raw == local_raw,
                        _ => false,
                    };
                    if matches {
                        override_idx = Some(idx);
                        break;
                    }
                }
                match override_idx {
                    Some(idx) => {
                        let (_, _, local_raw, block_idx, sub_idx) = &local_subs[idx];
                        modified = true;
                        if sub_dash_indent(local_raw) == shared_indent {
                            // Same indentation: replace in place.
                            consumed.insert((*block_idx, *sub_idx));
                            push_line(&mut merged, local_raw);
                            kept_any = true;
                        } else {
                            // Different indentation: splicing the
                            // local slice into this block would break
                            // the YAML. Drop the shared sub-entry and
                            // leave the local one unconsumed so the
                            // append pass below emits it verbatim as
                            // part of its own local block.
                            released.insert((*block_idx, *sub_idx));
                        }
                    }
                    None => {
                        push_line(&mut merged, &sub.raw);
                        kept_any = true;
                    }
                }
            }
            if !modified {
                push_block(&block.raw);
            } else if kept_any {
                if !parts.trailer.is_empty() {
                    push_line(&mut merged, &parts.trailer);
                }
                push_block(&merged);
            }
            // Modified with nothing kept: emit nothing. A bare
            // `- insert:` header with no items must never survive.
            continue;
        }
        match block.id.as_deref().and_then(|id| local_by_id.get(id)) {
            Some(local_block) => push_block(&local_block.raw),
            None => push_block(&block.raw),
        }
    }
    for (block_idx, block) in local.blocks.iter().enumerate() {
        if !block.is_insert {
            let append = match block.id.as_deref() {
                Some(id) => !shared_ids.contains(id),
                None => true,
            };
            if append {
                push_block(&block.raw);
            }
            continue;
        }
        let Some(parts) = local_insert_parts
            .iter()
            .find(|(idx, _)| *idx == block_idx)
            .map(|(_, parts)| parts)
        else {
            continue;
        };
        if parts.subs.is_empty() {
            if !shared_insert_block_raws.contains(&block.raw) {
                push_block(&block.raw);
            }
            continue;
        }
        let target = block.id.clone();
        let kept: Vec<&InsertSubBlock> = parts
            .subs
            .iter()
            .enumerate()
            .filter(|(sub_idx, sub)| {
                if consumed.contains(&(block_idx, *sub_idx)) {
                    return false;
                }
                // Released overrides (different dash indent than the
                // shared block they replace) are appended verbatim
                // even though their nested id exists in the shared
                // file; the shared copy was dropped above.
                if released.contains(&(block_idx, *sub_idx)) {
                    return true;
                }
                match &sub.id {
                    Some(nested_id) => {
                        !shared_insert_keys.contains(&(target.clone(), nested_id.clone()))
                    }
                    None => !shared_insert_sub_raws.contains(&(target.clone(), sub.raw.clone())),
                }
            })
            .map(|(_, sub)| sub)
            .collect();
        if kept.is_empty() {
            continue;
        }
        if kept.len() == parts.subs.len() {
            push_block(&block.raw);
        } else {
            let mut buf = parts.header.clone();
            for sub in &kept {
                push_line(&mut buf, &sub.raw);
            }
            if !parts.trailer.is_empty() {
                push_line(&mut buf, &parts.trailer);
            }
            push_block(&buf);
        }
    }
    out
}

fn validate_mergeable(parsed: &ParsedPatch, label: &str) -> Result<(), String> {
    let mut seen = HashSet::new();
    // Nested ids already inserted per target group (None = root).
    let mut seen_inserted: HashMap<Option<String>, HashSet<String>> = HashMap::new();
    for block in &parsed.blocks {
        if block.is_insert {
            // An inline insert value other than empty/`[]` (scalar or
            // flow sequence) cannot be merged item by item; fail
            // closed instead of guessing at its meaning.
            if block.insert_value_invalid {
                return Err(tf!(
                    "{label}存在值非法的 insert 条目（仅允许空序列或 []），拒绝合并。",
                    "{label}存在值無效的 insert 項目（僅允許空序列或 []），拒絕合併。",
                    "{label} contains an insert entry with an invalid value (only empty sequence or [] is allowed); refusing to merge."
                ));
            }
            // Insert blocks may omit the top-level id (root insert) or
            // repeat a group id that also has an override block. Only
            // duplicate nested ids for the same target are rejected.
            let inserted = seen_inserted.entry(block.id.clone()).or_default();
            for nested_id in &block.insert_ids {
                if !inserted.insert(nested_id.clone()) {
                    return Err(tf!(
                        "{label}存在重复 insert id 的条目，拒绝合并。",
                        "{label}存在重複 insert id 的項目，拒絕合併。",
                        "{label} contains duplicate insert id entries; refusing to merge."
                    ));
                }
            }
            continue;
        }
        let Some(id) = &block.id else {
            return Err(tf!(
                "{label}存在缺少 id 的条目，拒绝合并。",
                "{label}存在缺少 id 的項目，拒絕合併。",
                "{label} contains an entry missing an id; refusing to merge."
            ));
        };
        if !seen.insert(id.clone()) {
            return Err(tf!(
                "{label}存在重复 id 的条目，拒绝合并。",
                "{label}存在重複 id 的項目，拒絕合併。",
                "{label} contains duplicate id entries; refusing to merge."
            ));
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
                    is_insert: block.is_insert,
                    insert_ids: block.insert_ids.clone(),
                });
            }
        }

        let sorted = |mut ids: Vec<String>| {
            ids.sort();
            ids.dedup();
            ids
        };
        // Logical entries (insert blocks flattened per nested item)
        // drive the only-in and drift comparisons; report names come
        // from the entries themselves, never from config values.
        let flat = |parsed: &ParsedPatch| -> Vec<FlatEntry> { flatten_blocks(parsed) };
        let shared_flat = flat(shared_ref);
        let web_flat = flat(web_ref);
        let tui_flat = flat(tui_ref);
        let key_set = |entries: &[FlatEntry]| -> HashSet<EntryKey> {
            entries.iter().map(|e| e.key.clone()).collect()
        };
        let shared_keys = key_set(&shared_flat);
        let web_keys = key_set(&web_flat);
        let tui_keys = key_set(&tui_flat);
        let names_only_in = |entries: &[FlatEntry], others: &[&HashSet<EntryKey>]| {
            sorted(
                entries
                    .iter()
                    .filter(|e| others.iter().all(|set| !set.contains(&e.key)))
                    .filter_map(|e| e.name.clone())
                    .collect(),
            )
        };
        let only_in_shared = names_only_in(&shared_flat, &[&web_keys, &tui_keys]);
        let only_in_web = names_only_in(&web_flat, &[&shared_keys, &tui_keys]);
        let only_in_tui = names_only_in(&tui_flat, &[&shared_keys, &web_keys]);

        let shared_map = entry_map(shared_ref);
        let mut drift = HashSet::new();
        let mut has_drift = false;
        for entries in [&web_flat, &tui_flat] {
            for entry in entries.iter() {
                match shared_map.get(&entry.key) {
                    Some(shared_raw) if *shared_raw == entry.raw => {}
                    _ => {
                        has_drift = true;
                        if let Some(name) = &entry.name {
                            drift.insert(name.clone());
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
        let shared_path = self.shared_patch_path();
        let web_path = self.profile_patch_path(WEB_PROFILE)?;
        let tui_path = self.profile_patch_path(TUI_PROFILE)?;
        let (shared, web, tui) = self.load_three_patches()?;
        if let Some(p) = &shared {
            validate_mergeable(p, t("共享配置", "共用設定", "Shared config"))?;
        }
        if let Some(p) = &web {
            validate_mergeable(p, t("web profile 补丁", "web profile 修補檔", "web profile patch"))?;
        }
        if let Some(p) = &tui {
            validate_mergeable(
                p,
                t("dsh-tui profile 补丁", "dsh-tui profile 修補檔", "dsh-tui profile patch"),
            )?;
        }

        // Every read, parse and validation passed; only now stop the
        // normal backend so a rejected merge never disturbs it.
        self.stop_normal()?;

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
                let content = fs::read(path).map_err(|e| {
                    tf!(
                        "无法读取 {}：{e}",
                        "無法讀取 {}：{e}",
                        "Failed to read {}: {e}",
                        path.display()
                    )
                })?;
                if !content.is_empty() {
                    backups.push(backup_private_file(path, &timestamp)?);
                }
            }
        }

        // Merge block by block in priority order (priority profile,
        // other profile, existing shared). Non-insert blocks win by
        // top-level id; insert blocks dedupe per nested item, so an
        // identical insert from two sources survives once and a
        // nested-id conflict keeps the higher-priority item while
        // non-conflicting items from the other side still merge in.
        let mut merged_blocks: Vec<String> = Vec::new();
        let mut emitted_ids: HashSet<String> = HashSet::new();
        let mut emitted_inserted: HashMap<Option<String>, HashSet<String>> = HashMap::new();
        let mut emitted_insert_sub_raws: HashSet<(Option<String>, String)> = HashSet::new();
        let mut emitted_insert_block_raws: HashSet<String> = HashSet::new();
        for parsed in [priority_parsed, other_parsed, shared_ref] {
            for block in &parsed.blocks {
                if !block.is_insert {
                    let Some(id) = &block.id else {
                        continue;
                    };
                    if emitted_ids.insert(id.clone()) {
                        merged_blocks.push(block.raw.clone());
                    }
                    continue;
                }
                let parts = split_insert_block(&block.raw);
                if parts.subs.is_empty() {
                    if emitted_insert_block_raws.insert(block.raw.clone()) {
                        merged_blocks.push(block.raw.clone());
                    }
                    continue;
                }
                let target = block.id.clone();
                let inserted = emitted_inserted.entry(target.clone()).or_default();
                let mut kept: Vec<&InsertSubBlock> = Vec::new();
                for sub in &parts.subs {
                    let fresh = match &sub.id {
                        Some(nested_id) => inserted.insert(nested_id.clone()),
                        None => {
                            emitted_insert_sub_raws.insert((target.clone(), sub.raw.clone()))
                        }
                    };
                    if fresh {
                        kept.push(sub);
                    }
                }
                if kept.is_empty() {
                    continue;
                }
                if kept.len() == parts.subs.len() {
                    if emitted_insert_block_raws.insert(block.raw.clone()) {
                        merged_blocks.push(block.raw.clone());
                    }
                } else {
                    let mut buf = parts.header.clone();
                    for sub in &kept {
                        push_line(&mut buf, &sub.raw);
                    }
                    if !parts.trailer.is_empty() {
                        push_line(&mut buf, &parts.trailer);
                    }
                    merged_blocks.push(buf);
                }
            }
        }

        let merged_count = merged_blocks.len();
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
        for raw in &merged_blocks {
            push_line(&mut merged, raw);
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
            message: tf!(
                "已统一共享配置：合并 {merged_count} 项（优先 {priority_label}），生成 {} 个备份；普通后端保持停止。",
                "已整合共用設定：合併 {merged_count} 項（優先 {priority_label}），建立 {} 個備份；一般後端保持停止。",
                "Unified shared config: merged {merged_count} entries ({priority_label} priority), created {} backup(s); normal backend remains stopped.",
                backups.len()
            ),
        })
    }

    pub fn split_profile_config(&self) -> Result<ActionMessage, String> {
        let shared_path = self.shared_patch_path();
        let shared_text = fs::read_to_string(&shared_path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                t(
                    "共享配置不存在，无法拆回。",
                    "共用設定不存在，無法拆回。",
                    "Shared config does not exist; cannot split.",
                )
                .to_string()
            } else {
                tf!(
                    "无法读取 {}：{e}",
                    "無法讀取 {}：{e}",
                    "Failed to read {}: {e}",
                    shared_path.display()
                )
            }
        })?;
        let parsed = parse_patch(&shared_text)?;

        // Drift: a profile-local patch carrying entries that diverge
        // from (or are absent in) the shared file. Splitting must
        // preserve those local overrides instead of overwriting them
        // with the shared text.
        let status = self.shared_config_status()?;
        let has_drift = status.status == SharedConfigStatus::UnifiedWithDrift;

        let mut local_patches: HashMap<&str, Option<ParsedPatch>> = HashMap::new();
        for profile in [WEB_PROFILE, TUI_PROFILE] {
            let path = self.profile_patch_path(profile)?;
            local_patches.insert(profile, read_patch_file(&path)?);
        }

        // Splitting rewrites live config files; stop the normal
        // backend only after every read and parse above succeeded.
        self.stop_normal()?;

        // Back up every non-empty file we are about to overwrite:
        // the shared file and any existing non-empty profile patch.
        let timestamp = now_timestamp();
        let mut backups: Vec<PathBuf> = Vec::new();
        if !shared_text.is_empty() {
            backups.push(backup_private_file(&shared_path, &timestamp)?);
        }
        for profile in [WEB_PROFILE, TUI_PROFILE] {
            let path = self.profile_patch_path(profile)?;
            if path.is_file() {
                let content = fs::read(&path).map_err(|e| {
                    tf!(
                        "无法读取 {}：{e}",
                        "無法讀取 {}：{e}",
                        "Failed to read {}: {e}",
                        path.display()
                    )
                })?;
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
        fs::remove_file(&shared_path).map_err(|e| {
            tf!(
                "无法移除共享配置 {}：{e}",
                "無法移除共用設定 {}：{e}",
                "Failed to remove shared config {}: {e}",
                shared_path.display()
            )
        })?;

        let drift_note = if has_drift {
            t(
                "；检测到 profile 本地漂移条目，已合并保留本地覆盖项",
                "；偵測到 profile 本機漂移項目，已合併保留本機覆寫項",
                "; profile-local drift entries were detected and preserved",
            )
        } else {
            ""
        };
        let written_joined = written.join(t(" 与 ", " 與 ", " and "));
        Ok(ActionMessage {
            message: tf!(
                "已拆回独立配置：{count} 项已回写 {written_joined} profile{drift_note}，共生成 {} 个备份；普通后端保持停止。",
                "已拆回獨立設定：{count} 項已寫回 {written_joined} profile{drift_note}，共建立 {} 個備份；一般後端保持停止。",
                "Split into separate configs: wrote {count} entries back to {written_joined} profile(s){drift_note}, created {} backup(s); normal backend remains stopped.",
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
            return Err(t(
                "来源与目标 profile 相同，无需同步。",
                "來源與目標 profile 相同，無需同步。",
                "Source and target profiles are identical; nothing to sync.",
            )
            .into());
        }
        let name = package_name(package)?;
        if name == TUI_PACKAGE {
            return Err(t(
                "dsh-tui 由专用管理引擎管理，请通过 dsh-tui 安装、切换或卸载操作处理。",
                "dsh-tui 由專用管理引擎管理，請透過 dsh-tui 安裝、切換或解除安裝操作處理。",
                "dsh-tui is managed by its dedicated engine; install, switch, or uninstall it via dsh-tui management.",
            )
            .into());
        }
        if name == CORE || name.starts_with("@deepseek-ai/dsh-") {
            return Err(t(
                "官方内核组件随内核统一管理，不能同步。",
                "官方核心元件隨核心統一管理，不可同步。",
                "Official kernel components are managed with the kernel and cannot be synced.",
            )
            .into());
        }
        let from_path = self.profile_path(from_profile)?;
        let to_path = self.profile_path(to_profile)?;

        let source_data: Value = read_json(&from_path.join("package.json"))?;
        let spec = source_data
            .get("dependencies")
            .and_then(|d| d.get(&name))
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| {
                t(
                    "来源 profile 中不存在此插件。",
                    "來源 profile 中不存在此外掛。",
                    "Plugin does not exist in the source profile.",
                )
                .to_string()
            })?;
        let is_local = spec.starts_with("link:") || spec.starts_with("file:");
        if !is_local && exact_version(&spec).is_err() {
            return Err(t(
                "仅支持按精确版本或 link:/file: 规格同步插件。",
                "僅支援依精確版本或 link:/file: 規格同步外掛。",
                "Only exact versions or link:/file: specs can be synced.",
            )
            .into());
        }

        let source_installed: Value = read_json(
            &from_path
                .join("node_modules")
                .join(&name)
                .join("package.json"),
        )
        .map_err(|_| {
            t(
                "来源插件未安装，无法同步。请先在来源 profile 中安装它。",
                "來源外掛未安裝，無法同步。請先於來源 profile 中安裝。",
                "Source plugin is not installed; install it in the source profile first.",
            )
            .to_string()
        })?;
        let declares_ui = source_installed.get("dsh").and_then(|d| d.get("ui")).is_some()
            || source_installed.get("ui").is_some();
        if declares_ui {
            return Err(t(
                "UI 插件与前端绑定，不能跨 profile 同步。",
                "UI 外掛與前端綁定，不可跨 profile 同步。",
                "UI plugins are tied to a frontend and cannot be synced across profiles.",
            )
            .into());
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
            return Err(t(
                "同步后的目标 profile 未记录此插件，请刷新并查看日志；未自动启用。",
                "同步後的目標 profile 未記錄此外掛，請重新整理並檢視日誌；未自動啟用。",
                "Target profile did not record this plugin after sync; refresh and inspect logs (not auto-enabled).",
            )
            .into());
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
            message: tf!(
                "已将插件 {name} 从 {from_profile} 同步到 {to_profile}（规格 {spec}）。",
                "已將外掛 {name} 從 {from_profile} 同步至 {to_profile}（規格 {spec}）。",
                "Synced plugin {name} from {from_profile} to {to_profile} (spec {spec})."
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

    #[test]
    fn root_insert_block_parses_without_top_id() {
        let text = "- insert:\n    - id: mcp-github\n      name: \"@deepseek-ai/dsh-mcp-client\"\n      config:\n        token: secret # keep\n    - id: mcp-other\n      handler: !!js function() { return 1; }\n- id: alpha\n  value: 1\n";
        let parsed = parse_patch(text).unwrap();
        assert_eq!(parsed.blocks.len(), 2);
        let insert = &parsed.blocks[0];
        assert!(insert.is_insert);
        assert_eq!(insert.id, None);
        assert_eq!(insert.insert_ids, vec!["mcp-github", "mcp-other"]);
        assert!(!parsed.blocks[1].is_insert);
        assert_eq!(parsed.blocks[1].id.as_deref(), Some("alpha"));
        assert_eq!(parsed.render(), text);
    }

    #[test]
    fn group_insert_block_keeps_target_id_and_nested_ids() {
        let text = "- id: grp\n  name: Group\n  insert:\n    - id: child\n      value: 1\n- id: grp\n  config:\n    enabled: true\n";
        let parsed = parse_patch(text).unwrap();
        assert_eq!(parsed.blocks.len(), 2);
        assert!(parsed.blocks[0].is_insert);
        assert_eq!(parsed.blocks[0].id.as_deref(), Some("grp"));
        assert_eq!(parsed.blocks[0].name.as_deref(), Some("Group"));
        assert_eq!(parsed.blocks[0].insert_ids, vec!["child"]);
        assert!(!parsed.blocks[1].is_insert);
        assert_eq!(parsed.blocks[1].id.as_deref(), Some("grp"));
        assert_eq!(parsed.render(), text);
    }

    #[test]
    fn nested_ids_never_leak_into_top_level_id() {
        // A nested `id:` inside a plain block's child mapping must not
        // satisfy the missing-top-id rule.
        let parsed = parse_patch("- name: NoId\n  config:\n    id: nested-only\n").unwrap();
        assert_eq!(parsed.blocks[0].id, None);
        assert!(!parsed.blocks[0].is_insert);
        assert!(validate_mergeable(&parsed, "web profile 补丁")
            .unwrap_err()
            .contains("缺少 id"));
    }

    #[test]
    fn insert_edge_variants() {
        // Nested items indented only to the parent key column.
        let parsed =
            parse_patch("- id: g\n  insert:\n  - id: x\n    value: 1\n").unwrap();
        assert!(parsed.blocks[0].is_insert);
        assert_eq!(parsed.blocks[0].id.as_deref(), Some("g"));
        assert_eq!(parsed.blocks[0].insert_ids, vec!["x"]);

        // Empty flow insert: still an insert block, no nested ids.
        let parsed = parse_patch("- insert: []\n- id: alpha\n  value: 1\n").unwrap();
        assert!(parsed.blocks[0].is_insert);
        assert!(parsed.blocks[0].insert_ids.is_empty());
        assert!(validate_mergeable(&parsed, "web profile 补丁").is_ok());

        // Duplicate nested ids for the same target fail closed, but
        // the same nested id under a different target is fine.
        let dup = parse_patch(
            "- insert:\n    - id: dup\n      value: 1\n- insert:\n    - id: dup\n      value: 2\n",
        )
        .unwrap();
        assert!(validate_mergeable(&dup, "web profile 补丁")
            .unwrap_err()
            .contains("重复 insert id"));
        let ok = parse_patch(
            "- insert:\n    - id: same\n      value: 1\n- id: grp\n  insert:\n    - id: same\n      value: 2\n",
        )
        .unwrap();
        assert!(validate_mergeable(&ok, "web profile 补丁").is_ok());
    }

    #[test]
    fn insert_followed_by_other_key_does_not_swallow_its_list() {
        // `[]` is a complete empty flow sequence: nothing after it
        // may be scanned as insert items.
        let parsed = parse_patch("- insert: []\n  other:\n    - id: fake\n").unwrap();
        assert!(parsed.blocks[0].is_insert);
        assert!(!parsed.blocks[0].insert_value_invalid);
        assert!(parsed.blocks[0].insert_ids.is_empty(), "{:?}", parsed.blocks[0]);

        // Empty inline value followed by the next top-level key: the
        // scan stops at that key instead of eating its list.
        let parsed = parse_patch("- insert:\n  other:\n    - id: fake\n").unwrap();
        assert!(parsed.blocks[0].is_insert);
        assert!(!parsed.blocks[0].insert_value_invalid);
        assert!(parsed.blocks[0].insert_ids.is_empty(), "{:?}", parsed.blocks[0]);

        // A trailing comment after `insert:` still counts as empty.
        let parsed = parse_patch("- insert: # note\n    - id: real\n      value: 1\n").unwrap();
        assert!(parsed.blocks[0].is_insert);
        assert!(!parsed.blocks[0].insert_value_invalid);
        assert_eq!(parsed.blocks[0].insert_ids, vec!["real"]);
    }

    #[test]
    fn insert_inline_scalar_or_flow_value_is_invalid() {
        for text in [
            "- insert: not-a-list\n",
            "- insert: [{id: a}]\n",
            "- id: grp\n  insert: not-a-list\n",
            "- insert: [{id: a}, {id: b}] # comment\n",
        ] {
            let parsed = parse_patch(text).unwrap();
            assert!(parsed.blocks[0].is_insert, "{text}");
            assert!(parsed.blocks[0].insert_value_invalid, "{text}");
            let err = validate_mergeable(&parsed, "web profile 补丁").unwrap_err();
            assert!(err.contains("insert"), "{text}: {err}");
            assert!(err.contains("拒绝合并"), "{text}: {err}");
        }
    }

    #[test]
    fn split_insert_block_reassembles_and_slices_subs() {
        let raw = "- id: grp\n  insert:\n    - id: a\n      value: 1\n    - id: b\n      value: 2\n  after: true\n";
        let parts = split_insert_block(raw);
        let mut joined = parts.header.clone();
        for sub in &parts.subs {
            joined.push_str(&sub.raw);
        }
        joined.push_str(&parts.trailer);
        assert_eq!(joined, raw);
        assert_eq!(parts.subs.len(), 2);
        assert_eq!(parts.subs[0].id.as_deref(), Some("a"));
        assert_eq!(parts.subs[1].id.as_deref(), Some("b"));
        assert!(parts.header.contains("insert:"));
        assert!(parts.trailer.contains("after: true"));
    }
}





