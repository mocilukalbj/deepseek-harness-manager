//! First-class management engine for the `@deepseek-harness-tui/dsh-tui`
//! frontend, mirroring the kernel lifecycle in `maintenance.rs`:
//! managed installs under `management_home/dsh-tui/versions/`, atomic
//! `dsh-tui`/`dst` symlink switching, and the same removal guards.

use crate::i18n::t;
use crate::maintenance::{build_temp_dir, has_dsh_bundle, ActionMessage, Maintenance, TempDirGuard};
use crate::process::{atomic_json, ensure_private_dir, expand_tilde, read_json, read_json_or_default, resolve_path};
use crate::semver_npm::{check_ranges, compatibility, RangeKind, RangeRow, RangeStatus};
use crate::tf;
use crate::validation::{exact_version, CORE};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const TUI_PACKAGE: &str = "@deepseek-harness-tui/dsh-tui";
pub const TUI_PROFILE: &str = "dsh-tui";
pub const TUI_LAUNCHERS: [&str; 2] = ["dsh-tui", "dst"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TuiMeta {
    pub version: String,
    pub entry: String,
    pub root: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TuiEntry {
    pub version: String,
    pub entry: String,
    pub root: String,
    pub current: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uninstall_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uninstall_path: Option<String>,
    pub can_uninstall: bool,
    #[serde(default)]
    pub uninstall_reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TuiAlignment {
    Aligned,
    Misaligned,
    NotInstalled,
    ProfileMissing,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TuiCompatInfo {
    pub package: String,
    pub version: Option<String>,
    pub entry: Option<String>,
    pub checks: Vec<RangeRow>,
    pub status: RangeStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TuiInventory {
    pub package: String,
    pub current_launcher: Option<String>,
    pub dst_launcher: Option<String>,
    pub launcher_error: Option<String>,
    pub core_version: Option<String>,
    pub current: Option<TuiMeta>,
    pub managed_version: Option<String>,
    pub managed_entry: Option<String>,
    pub original_global_version: Option<String>,
    pub original_entry: Option<String>,
    pub profile_spec: Option<String>,
    pub profile_version: Option<String>,
    pub profile_bundle_enabled: bool,
    pub profile_error: Option<String>,
    pub versions: Vec<TuiEntry>,
    pub alignment: TuiAlignment,
    pub compat: Option<TuiCompatInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TuiDoctorCheck {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TuiDoctorReport {
    pub checks: Vec<TuiDoctorCheck>,
    pub node_version: Option<String>,
    pub dsh_version: Option<String>,
    pub alignment: TuiAlignment,
    pub compat_status: Option<RangeStatus>,
    pub ui_key_configured: bool,
    pub key_sources: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TuiLaunchPlan {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub dsh_home: String,
    pub env: std::collections::HashMap<String, String>,
    pub mode: String,
    pub safe: bool,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TuiSelection {
    #[serde(skip_serializing_if = "Option::is_none")]
    activation_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dst_activation_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    original_entry: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TuiReady {
    entry: String,
    version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dst_entry: Option<String>,
}

fn package_root(package: &str) -> PathBuf {
    PathBuf::from("node_modules").join(package)
}

fn bin_entries(root: &Path, pkg: &Value) -> BTreeMap<String, PathBuf> {
    let mut entries = BTreeMap::new();
    match pkg.get("bin") {
        Some(Value::String(rel)) => {
            entries.insert("dsh-tui".to_string(), root.join(rel));
        }
        Some(Value::Object(map)) => {
            for (name, rel) in map {
                if let Some(rel) = rel.as_str() {
                    entries.insert(name.clone(), root.join(rel));
                }
            }
        }
        _ => {}
    }
    if !entries.contains_key("dst") {
        if let Some(primary) = entries.get("dsh-tui").cloned() {
            entries.insert("dst".to_string(), primary);
        }
    }
    entries
}

fn compat_rows(pkg: &Value, core_version: Option<&str>) -> Vec<RangeRow> {
    let meta = pkg.get("peerDependenciesMeta").and_then(Value::as_object);
    let mut rows = Vec::new();
    if let Some(peers) = pkg.get("peerDependencies").and_then(Value::as_object) {
        for (name, spec_val) in peers {
            let is_dsh = name == CORE || name.starts_with("@deepseek-ai/dsh-");
            let optional = meta
                .and_then(|m| m.get(name))
                .and_then(|v| v.get("optional"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            rows.push(RangeRow {
                name: name.clone(),
                range: spec_val.as_str().map(str::to_string).unwrap_or_else(|| spec_val.to_string()),
                version: if is_dsh {
                    core_version.map(str::to_string)
                } else {
                    None
                },
                kind: if is_dsh { RangeKind::Dsh } else { RangeKind::Other },
                optional,
                status: RangeStatus::Unknown,
                reason: None,
            });
        }
    }
    rows
}

impl<H: crate::maintenance::HostOps> Maintenance<H> {
    pub fn tui_state_dir(&self) -> PathBuf {
        self.state.join("dsh-tui")
    }

    fn tui_versions_dir(&self) -> PathBuf {
        self.tui_state_dir().join("versions")
    }

    fn tui_selection(&self) -> TuiSelection {
        read_json_or_default(&self.tui_state_dir().join("tui-selection.json"))
            .unwrap_or_default()
    }

    fn resolve_launcher(&self, name: &str) -> Option<PathBuf> {
        let selection = self.tui_selection();
        let recorded = if name == "dst" {
            selection.dst_activation_path.clone()
        } else {
            selection.activation_path.clone()
        };
        if let Some(raw) = recorded {
            if !raw.is_empty() {
                let path = expand_tilde(Path::new(&raw));
                if fs::symlink_metadata(&path).is_ok() {
                    return Some(path);
                }
            }
        }
        if name == "dsh-tui" {
            if let Some(raw) = self
                .config
                .tui_executable
                .clone()
                .filter(|s| !s.is_empty())
            {
                let path = expand_tilde(Path::new(&raw));
                let path = if path.is_absolute() {
                    path
                } else {
                    self.home.join(path)
                };
                if fs::symlink_metadata(&path).is_ok() {
                    return Some(path);
                }
            }
        }
        let path_env = self
            .get_env()
            .get("PATH")
            .cloned()
            .unwrap_or_default();
        if let Some(found) = self.host.which(name, &path_env) {
            return Some(found);
        }
        if name == "dst" {
            if let Some(primary) = self.resolve_launcher("dsh-tui") {
                if let Some(parent) = primary.parent() {
                    let sibling = parent.join("dst");
                    if fs::symlink_metadata(&sibling).is_ok() {
                        return Some(sibling);
                    }
                }
            }
        }
        self.tool(name).ok().map(PathBuf::from)
    }

    fn tui_at(&self, entry: &Path) -> Result<TuiMeta, String> {
        let resolved = fs::canonicalize(entry).map_err(|_| {
            t(
                "dsh-tui 入口未指向有效的安装。",
                "dsh-tui 入口未指向有效的安裝。",
                "dsh-tui entry does not point to a valid installation.",
            )
            .to_string()
        })?;
        for root in resolved.ancestors().skip(1).take(5) {
            let pkg = root.join("package.json");
            if pkg.exists() {
                let data: Value = read_json(&pkg)?;
                if data.get("name").and_then(Value::as_str) == Some(TUI_PACKAGE) {
                    let ver = data.get("version").and_then(Value::as_str).ok_or_else(|| {
                        t(
                            "dsh-tui package.json 缺少 version 字段。",
                            "dsh-tui package.json 缺少 version 欄位。",
                            "dsh-tui package.json is missing the version field.",
                        )
                        .to_string()
                    })?;
                    return Ok(TuiMeta {
                        version: exact_version(ver)?,
                        entry: resolved.to_string_lossy().into_owned(),
                        root: root.to_string_lossy().into_owned(),
                    });
                }
            }
        }
        Err(t(
            "dsh-tui 入口未指向有效的安装。",
            "dsh-tui 入口未指向有效的安裝。",
            "dsh-tui entry does not point to a valid installation.",
        )
        .into())
    }

    fn current_tui(&self) -> Result<TuiMeta, String> {
        let launcher = self.resolve_launcher("dsh-tui").ok_or_else(|| {
            t(
                "未找到 dsh-tui 启动器。",
                "未找到 dsh-tui 啟動器。",
                "dsh-tui launcher not found.",
            )
            .to_string()
        })?;
        self.tui_at(&launcher)
    }

    fn compat_for(&self, meta: &TuiMeta, core_version: Option<&str>) -> Option<TuiCompatInfo> {
        let pkg: Value = read_json(&Path::new(&meta.root).join("package.json")).ok()?;
        let mut checks = compat_rows(&pkg, core_version);
        check_ranges(&mut checks);
        let status = compatibility(&checks);
        Some(TuiCompatInfo {
            package: TUI_PACKAGE.to_string(),
            version: Some(meta.version.clone()),
            entry: Some(meta.entry.clone()),
            checks,
            status,
        })
    }

    /// Meta of the copy actually installed under `profiles/dsh-tui`,
    /// i.e. the runtime the profile delegates to. `None` when the
    /// profile has no installed copy (declared-only or empty).
    pub fn profile_tui_meta(&self) -> Option<TuiMeta> {
        let profile_dir = self.profile_path(TUI_PROFILE).ok()?;
        let root = profile_dir.join(package_root(TUI_PACKAGE));
        let pkg: Value = read_json(&root.join("package.json")).ok()?;
        if pkg.get("name").and_then(Value::as_str) != Some(TUI_PACKAGE) {
            return None;
        }
        let declared = pkg.get("version").and_then(Value::as_str)?;
        let entries = bin_entries(&root, &pkg);
        let entry = entries.get("dsh-tui")?;
        let meta = self.tui_at(entry).ok()?;
        if meta.version != declared {
            return None;
        }
        Some(meta)
    }

    /// The dsh-tui copy whose compatibility describes the effective
    /// runtime: the `profiles/dsh-tui` installed copy first (the
    /// profile is what actually runs), then the global launcher,
    /// then any managed install.
    fn compat_meta(&self) -> Option<TuiMeta> {
        self.profile_tui_meta()
            .or_else(|| self.current_tui().ok())
            .or_else(|| self.managed_tui_metas().into_iter().next())
    }

    pub fn tui_compat_for(&self, target_core_version: &str) -> Option<TuiCompatInfo> {
        let meta = self.compat_meta()?;
        self.compat_for(&meta, Some(target_core_version))
    }

    fn managed_tui_metas(&self) -> Vec<TuiMeta> {
        let mut out = Vec::new();
        let versions_dir = self.tui_versions_dir();
        if let Ok(entries) = fs::read_dir(&versions_dir) {
            let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            dirs.sort();
            for dir in dirs {
                let ready_path = dir.join("ready.json");
                if ready_path.is_file() {
                    if let Ok(ready) = read_json::<TuiReady>(&ready_path) {
                        if let Ok(meta) = self.tui_at(Path::new(&ready.entry)) {
                            if !out.iter().any(|m: &TuiMeta| m.entry == meta.entry) {
                                out.push(meta);
                            }
                        }
                    }
                }
            }
        }
        out
    }

    pub fn tui_inventory(&self) -> TuiInventory {
        let launcher = self.resolve_launcher("dsh-tui");
        let dst_launcher = self.resolve_launcher("dst");
        let current = launcher
            .as_ref()
            .and_then(|p| self.tui_at(p).ok());
        let core_version = self.current_core().ok().map(|c| c.version);
        let managed = self.managed_tui_metas();
        let managed_current = current.as_ref().filter(|m| {
            managed.iter().any(|x| x.entry == m.entry)
        });
        let managed_entry = managed_current
            .map(|m| m.entry.clone())
            .or_else(|| managed.first().map(|m| m.entry.clone()));
        let managed_version = managed_current
            .map(|m| m.version.clone())
            .or_else(|| managed.first().map(|m| m.version.clone()));

        let selection = self.tui_selection();
        let original_meta = selection
            .original_entry
            .as_ref()
            .filter(|s| !s.is_empty())
            .and_then(|s| self.tui_at(Path::new(s)).ok());
        let versions_dir = self.tui_versions_dir();
        let original_global_version = original_meta.as_ref().and_then(|m| {
            if Path::new(&m.root).starts_with(&versions_dir) {
                None
            } else {
                Some(m.version.clone())
            }
        });

        let mut metas: Vec<TuiMeta> = managed.clone();
        if let Some(orig) = &original_meta {
            if !metas.iter().any(|m| m.entry == orig.entry) {
                metas.push(orig.clone());
            }
        }
        // Mirror the kernel `cores` list: surface the native global
        // launcher (`current`) itself, de-duplicated, so a machine with
        // only a global install never shows an empty versions list.
        if let Some(cur) = &current {
            if !metas.iter().any(|m| m.entry == cur.entry) {
                metas.push(cur.clone());
            }
        }
        let mut versions: Vec<TuiEntry> = Vec::new();
        for meta in &metas {
            let is_current = current
                .as_ref()
                .map(|c| c.entry == meta.entry)
                .unwrap_or(false);
            let mut entry = TuiEntry {
                version: meta.version.clone(),
                entry: meta.entry.clone(),
                root: meta.root.clone(),
                current: is_current,
                uninstall_kind: None,
                uninstall_path: None,
                can_uninstall: false,
                uninstall_reason: String::new(),
            };
            match self.tui_removal_target(meta) {
                Ok((kind, directory)) => {
                    entry.uninstall_kind = Some(kind);
                    entry.uninstall_path = Some(directory.to_string_lossy().into_owned());
                    entry.can_uninstall = !is_current;
                    entry.uninstall_reason = if is_current {
                        t(
                            "请先切换到其他 dsh-tui 版本，再卸载当前版本。",
                            "請先切換至其他 dsh-tui 版本，再解除安裝目前版本。",
                            "Switch to another dsh-tui version before uninstalling the active one.",
                        )
                        .into()
                    } else {
                        String::new()
                    };
                }
                Err(err) => {
                    entry.uninstall_reason = if is_current {
                        t(
                            "请先切换到其他 dsh-tui 版本，再卸载当前版本。",
                            "請先切換至其他 dsh-tui 版本，再解除安裝目前版本。",
                            "Switch to another dsh-tui version before uninstalling the active one.",
                        )
                        .into()
                    } else {
                        err
                    };
                }
            }
            versions.push(entry);
        }

        // profiles/dsh-tui state
        let mut profile_spec: Option<String> = None;
        let mut profile_version: Option<String> = None;
        let mut profile_bundle_enabled = false;
        let mut profile_error: Option<String> = None;
        match self.profile_path(TUI_PROFILE) {
            Ok(profile_dir) => {
                let pkg_path = profile_dir.join("package.json");
                match read_json::<Value>(&pkg_path) {
                    Ok(data) => {
                        profile_spec = data
                            .get("dependencies")
                            .and_then(|d| d.get(TUI_PACKAGE))
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        profile_bundle_enabled = data
                            .get("dsh")
                            .and_then(|d| d.get("profile"))
                            .and_then(|p| p.get("bundles"))
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter().any(|v| v.as_str() == Some(TUI_PACKAGE))
                            })
                            .unwrap_or(false);
                        // profile_version is only the actually installed
                        // copy under node_modules; the declared spec stays
                        // in profile_spec so half-installed profiles are
                        // visible instead of masquerading as installed.
                        let installed_path = profile_dir
                            .join(package_root(TUI_PACKAGE))
                            .join("package.json");
                        if let Ok(installed) = read_json::<Value>(&installed_path) {
                            profile_version = installed
                                .get("version")
                                .and_then(Value::as_str)
                                .map(str::to_string);
                        }
                    }
                    Err(e) => profile_error = Some(e),
                }
            }
            Err(e) => profile_error = Some(e),
        }

        let alignment = match (&current, &profile_version) {
            (None, None) if managed.is_empty() => {
                if original_meta.is_none() && profile_spec.is_none() {
                    TuiAlignment::NotInstalled
                } else if profile_spec.is_none() {
                    TuiAlignment::ProfileMissing
                } else {
                    TuiAlignment::Unknown
                }
            }
            (None, _) => TuiAlignment::Unknown,
            (Some(cur), pv) => {
                // Alignment needs both halves to agree with the launcher:
                // the installed copy (profile_version) and an exact
                // declared spec, when present. A declared exact spec that
                // diverges is misaligned even if the installed copy still
                // matches (the profile was edited without reinstalling).
                let spec_exact_differs = profile_spec
                    .as_deref()
                    .map(|s| exact_version(s).is_ok() && s != cur.version.as_str())
                    .unwrap_or(false);
                if profile_spec.is_none() && pv.is_none() {
                    TuiAlignment::ProfileMissing
                } else if pv.as_deref() == Some(cur.version.as_str()) && !spec_exact_differs {
                    TuiAlignment::Aligned
                } else if pv.is_some() || spec_exact_differs {
                    TuiAlignment::Misaligned
                } else {
                    TuiAlignment::Unknown
                }
            }
        };

        let compat = self
            .compat_meta()
            .and_then(|m| self.compat_for(&m, core_version.as_deref()));

        TuiInventory {
            package: TUI_PACKAGE.to_string(),
            current_launcher: launcher.map(|p| p.to_string_lossy().into_owned()),
            dst_launcher: dst_launcher.map(|p| p.to_string_lossy().into_owned()),
            launcher_error: if current.is_none() && managed.is_empty() {
                Some(
                    t(
                        "未找到可用的 dsh-tui 启动器。",
                        "未找到可用的 dsh-tui 啟動器。",
                        "No usable dsh-tui launcher found.",
                    )
                    .into(),
                )
            } else {
                None
            },
            core_version,
            current,
            managed_version,
            managed_entry,
            original_global_version,
            original_entry: selection.original_entry.clone(),
            profile_spec,
            profile_version,
            profile_bundle_enabled,
            profile_error,
            versions,
            alignment,
            compat,
        }
    }

    fn sync_tui_profile(&self, version: &str, bundle_declared: bool) -> Result<(), String> {
        // `profiles/dsh-tui` is pnpm-managed (like every other profile);
        // never drive it with npm. Command shape mirrors the plugin
        // install in maintenance.rs exactly.
        let profile = self.profile_path(TUI_PROFILE)?;
        let file = profile.join("package.json");
        let is_new = !file.is_file();
        let mut data: Value = if is_new {
            json!({
                "name": "dsh-tui-profile",
                "private": true,
                "dependencies": {},
                "dsh": { "profile": { "bundles": ["@deepseek-ai/dsh-base"] } }
            })
        } else {
            read_json(&file)?
        };
        if !data.is_object() {
            data = Value::Object(Map::new());
        }
        if is_new {
            atomic_json(&file, &data)?;
        }

        let pnpm = self.tool("pnpm")?;
        let mut args = vec![
            "--dir".to_string(),
            profile.to_string_lossy().into_owned(),
            "add".into(),
            "--save-exact".into(),
            format!("{TUI_PACKAGE}@{version}"),
            "--ignore-scripts".into(),
        ];
        if profile.join("pnpm-workspace.yaml").is_file() {
            args.push("-w".into());
        }
        args.extend([
            "--yes".into(),
            "--config.interactive=false".into(),
            "--config.confirm-modules-purge=false".into(),
            "--config.update-notifier=false".into(),
            "--reporter=append-only".into(),
        ]);
        self.run_streaming(&pnpm, &args, None, Duration::from_secs(900))
            .map_err(|e| e.into_message())?;

        // Verify what actually landed, not what was requested: a
        // half-install must surface here instead of looking aligned.
        let installed_path = profile
            .join(package_root(TUI_PACKAGE))
            .join("package.json");
        let installed: Value = read_json(&installed_path).map_err(|_| {
            tf!(
                "同步完成后未找到 profiles/dsh-tui 中已安装的 dsh-tui {version}。",
                "同步完成後未找到 profiles/dsh-tui 中已安裝的 dsh-tui {version}。",
                "Installed dsh-tui {version} was not found under profiles/dsh-tui after sync."
            )
        })?;
        if installed.get("name").and_then(Value::as_str) != Some(TUI_PACKAGE)
            || installed.get("version").and_then(Value::as_str) != Some(version)
        {
            return Err(tf!(
                "profiles/dsh-tui 中 dsh-tui 的实际安装版本与目标 {version} 不一致。",
                "profiles/dsh-tui 中 dsh-tui 的實際安裝版本與目標 {version} 不一致。",
                "Installed dsh-tui version under profiles/dsh-tui does not match target {version}."
            ));
        }

        let mut data: Value = read_json(&file)?;
        if !data.is_object() {
            data = Value::Object(Map::new());
        }
        {
            let obj = data.as_object_mut().expect("object");
            let deps = obj
                .entry("dependencies")
                .or_insert_with(|| Value::Object(Map::new()));
            if !deps.is_object() {
                *deps = Value::Object(Map::new());
            }
            deps.as_object_mut()
                .expect("object")
                .insert(TUI_PACKAGE.to_string(), Value::String(version.to_string()));
        }
        {
            let bundles = crate::maintenance::ensure_bundles_array(&mut data);
            if !bundles
                .iter()
                .any(|v| v.as_str() == Some("@deepseek-ai/dsh-base"))
            {
                bundles.push(Value::String("@deepseek-ai/dsh-base".to_string()));
            }
            if bundle_declared
                && !bundles.iter().any(|v| v.as_str() == Some(TUI_PACKAGE))
            {
                bundles.push(Value::String(TUI_PACKAGE.to_string()));
            }
        }
        atomic_json(&file, &data)?;
        Ok(())
    }

    fn activation_launcher(&self, name: &str) -> Result<PathBuf, String> {
        if let Some(found) = self.resolve_launcher(name) {
            return Ok(found);
        }
        if name == "dsh-tui" {
            if let Some(raw) = self
                .config
                .tui_executable
                .clone()
                .filter(|s| !s.is_empty())
            {
                let path = expand_tilde(Path::new(&raw));
                return Ok(if path.is_absolute() {
                    path
                } else {
                    self.home.join(path)
                });
            }
        }
        if let Ok(npm) = self.tool("npm") {
            if let Ok(prefix) = self.run_capture(
                &npm,
                &["prefix".into(), "-g".into()],
                None,
                Duration::from_secs(30),
                None,
            ) {
                let trimmed = prefix.trim();
                if !trimmed.is_empty() {
                    return Ok(PathBuf::from(trimmed).join("bin").join(name));
                }
            }
        }
        Ok(self.home.join(".npm-global/bin").join(name))
    }

    fn switch_one_link(link: &Path, target: &Path) -> Result<(), String> {
        let parent = link.parent().ok_or_else(|| {
            t(
                "启动器缺少父目录。",
                "啟動器缺少父目錄。",
                "Launcher path has no parent directory.",
            )
            .to_string()
        })?;
        fs::create_dir_all(parent).map_err(|e| {
            tf!(
                "无法创建启动器目录：{e}",
                "無法建立啟動器目錄：{e}",
                "Failed to create launcher directory: {e}"
            )
        })?;
        let temporary = parent.join(format!(
            ".dsh-tui-switch-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        ));
        let result = (|| -> Result<(), String> {
            symlink(target, &temporary).map_err(|e| {
                tf!(
                    "创建临时符号链接失败：{e}",
                    "建立暫時符號連結失敗：{e}",
                    "Failed to create temporary symlink: {e}"
                )
            })?;
            fs::rename(&temporary, link).map_err(|e| {
                tf!(
                    "替换启动器失败：{e}",
                    "替換啟動器失敗：{e}",
                    "Failed to replace launcher: {e}"
                )
            })?;
            Ok(())
        })();
        let _ = fs::remove_file(&temporary);
        result
    }

    fn activate_tui(
        &self,
        entries: &BTreeMap<String, PathBuf>,
        version: &str,
    ) -> Result<(), String> {
        let primary_entry = entries.get("dsh-tui").ok_or_else(|| {
            t(
                "dsh-tui 包未声明 dsh-tui 启动入口。",
                "dsh-tui 套件未聲明 dsh-tui 啟動入口。",
                "dsh-tui package does not declare a dsh-tui bin entry.",
            )
            .to_string()
        })?;
        let dst_entry = entries.get("dst").unwrap_or(primary_entry);
        let primary_link = self.activation_launcher("dsh-tui")?;
        let dst_link = self
            .activation_launcher("dst")
            .unwrap_or_else(|_| {
                primary_link
                    .parent()
                    .map(|p| p.join("dst"))
                    .unwrap_or_else(|| PathBuf::from("dst"))
            });

        for link in [&primary_link, &dst_link] {
            if let Ok(meta) = fs::symlink_metadata(link) {
                if !meta.file_type().is_symlink() {
                    return Err(t(
                        "dsh-tui 启动器是自定义普通文件，未覆盖。请先检查该启动器。",
                        "dsh-tui 啟動器是自訂一般檔案，未覆寫。請先檢查該啟動器。",
                        "dsh-tui launcher is a custom regular file; refusing to overwrite. Inspect it first.",
                    )
                    .into());
                }
            }
        }
        let prev_primary = fs::read_link(&primary_link).ok();
        let prev_dst = fs::read_link(&dst_link).ok();

        let mut selection = self.tui_selection();
        if selection
            .original_entry
            .as_deref()
            .unwrap_or("")
            .is_empty()
        {
            if let Ok(current) = self.current_tui() {
                if current.entry != primary_entry.to_string_lossy() {
                    selection.original_entry = Some(current.entry);
                }
            }
        }

        let mut switched: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
        let switch_result = (|| -> Result<(), String> {
            Self::switch_one_link(&primary_link, primary_entry)?;
            switched.push((primary_link.clone(), prev_primary.clone()));
            Self::switch_one_link(&dst_link, dst_entry)?;
            switched.push((dst_link.clone(), prev_dst.clone()));
            Ok(())
        })();
        if let Err(err) = switch_result {
            for (link, prev) in switched.iter().rev() {
                match prev {
                    Some(target) => {
                        let _ = Self::switch_one_link(link, target);
                    }
                    None => {
                        let _ = fs::remove_file(link);
                    }
                }
            }
            return Err(err);
        }

        selection.activation_path = Some(primary_link.to_string_lossy().into_owned());
        selection.dst_activation_path = Some(dst_link.to_string_lossy().into_owned());
        selection.version = Some(version.to_string());
        atomic_json(
            &self.tui_state_dir().join("tui-selection.json"),
            &selection,
        )?;
        Ok(())
    }

    fn run_tui_npm(&self, command: &[String]) -> Result<(), String> {
        let Some((cmd, base_args)) = command.split_first() else {
            return Err(t("缺少 npm 命令。", "缺少 npm 命令。", "Missing npm command.").into());
        };
        let first_err = match self.run_streaming(cmd, base_args, None, Duration::from_secs(900)) {
            Ok(()) => return Ok(()),
            Err(err) => err.into_message(),
        };
        if !first_err.contains("ETARGET") {
            return Err(first_err);
        }
        let cache = build_temp_dir("dsh-tui-npm-refresh-", &std::env::temp_dir())?;
        let _guard = TempDirGuard::new(cache.clone());
        let mut retry_args = base_args.to_vec();
        retry_args.extend(["--cache".to_string(), cache.to_string_lossy().into_owned()]);
        match self.run_streaming(cmd, &retry_args, None, Duration::from_secs(900)) {
            Ok(()) => Ok(()),
            Err(err) => {
                let msg = err.into_message();
                if !msg.contains("ETARGET") {
                    return Err(msg);
                }
                let missing = msg
                    .split("No matching version found for ")
                    .nth(1)
                    .map(|s| s.trim_end_matches('.').split_whitespace().next().unwrap_or(s))
                    .unwrap_or_else(|| {
                        t("所需的包版本", "所需的套件版本", "the required package version")
                    });
                Err(tf!(
                    "dsh-tui 下载失败：刷新元数据并使用独立缓存重试后，当前 npm 源仍找不到 {missing}。可能是源尚未同步，或该版本尚未发布。请稍后重试或选择其他版本；当前 dsh-tui 启动器未改变。详细信息见操作日志。",
                    "dsh-tui 下載失敗：重新整理中繼資料並使用獨立快取重試後，目前 npm 來源仍找不到 {missing}。可能是來源尚未同步，或該版本尚未發佈。請稍後重試或選擇其他版本；目前 dsh-tui 啟動器未變更。詳細資訊見操作日誌。",
                    "dsh-tui download failed: after refreshing metadata and retrying with an isolated cache, the npm registry still cannot find {missing}. The registry may be syncing or this version is not published yet. Retry later or pick another version; the active dsh-tui launcher is unchanged. See logs for details."
                ))
            }
        }
    }

    pub fn install_tui(&self, version: &str) -> Result<ActionMessage, String> {
        let version = exact_version(version)?;
        let versions_dir = self.tui_versions_dir();
        ensure_private_dir(&versions_dir)?;
        let stage = build_temp_dir(".install-", &versions_dir)?;
        let mut stage_guard = TempDirGuard::new(stage.clone());

        atomic_json(
            &stage.join("package.json"),
            &json!({
                "name": "dsh-tui-shell-runtime",
                "private": true,
                "dependencies": { (TUI_PACKAGE): &version }
            }),
        )?;

        let npm = self.tool("npm")?;
        self.run_tui_npm(&[
            npm,
            "install".into(),
            "--prefix".into(),
            stage.to_string_lossy().into_owned(),
            "--legacy-peer-deps".into(),
            "--ignore-scripts".into(),
            "--no-audit".into(),
            "--no-fund".into(),
            format!("{TUI_PACKAGE}@{version}"),
        ])?;

        let staged_root = stage.join(package_root(TUI_PACKAGE));
        let staged_pkg: Value = read_json(&staged_root.join("package.json")).map_err(|_| {
            t(
                "安装后未找到 dsh-tui 包，未切换启动器。",
                "安裝後未找到 dsh-tui 套件，未切換啟動器。",
                "dsh-tui package was not found after install; launcher unchanged.",
            )
            .to_string()
        })?;
        if staged_pkg.get("name").and_then(Value::as_str) != Some(TUI_PACKAGE)
            || staged_pkg.get("version").and_then(Value::as_str) != Some(version.as_str())
        {
            return Err(t(
                "安装后的 dsh-tui 版本校验失败，未切换启动器。",
                "安裝後的 dsh-tui 版本驗證失敗，未切換啟動器。",
                "Installed dsh-tui version verification failed; launcher unchanged.",
            )
            .into());
        }
        let bundle_declared = has_dsh_bundle(&staged_pkg);

        let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
        let destination = versions_dir.join(format!("{version}-{suffix}"));
        fs::rename(&stage, &destination).map_err(|e| {
            tf!(
                "保存候选 dsh-tui 目录失败：{e}",
                "儲存候選 dsh-tui 目錄失敗：{e}",
                "Failed to save candidate dsh-tui directory: {e}"
            )
        })?;
        stage_guard.disarm();

        let root = destination.join(package_root(TUI_PACKAGE));
        let pkg: Value = read_json(&root.join("package.json"))?;
        let entries = bin_entries(&root, &pkg);
        let primary_entry = entries
            .get("dsh-tui")
            .ok_or_else(|| {
                t(
                    "dsh-tui 包未声明启动入口，未切换启动器。",
                    "dsh-tui 套件未聲明啟動入口，未切換啟動器。",
                    "dsh-tui package does not declare a launcher entry; launcher unchanged.",
                )
                .to_string()
            })?
            .clone();
        atomic_json(
            &destination.join("ready.json"),
            &TuiReady {
                entry: primary_entry.to_string_lossy().into_owned(),
                version: version.clone(),
                dst_entry: entries
                    .get("dst")
                    .map(|p| p.to_string_lossy().into_owned()),
            },
        )?;

        self.sync_tui_profile(&version, bundle_declared)?;
        self.activate_tui(&entries, &version)?;

        Ok(ActionMessage {
            message: tf!(
                "已安装并切换至 dsh-tui {version}。",
                "已安裝並切換至 dsh-tui {version}。",
                "Installed and switched to dsh-tui {version}."
            ),
        })
    }

    pub fn switch_tui(
        &self,
        version: &str,
        entry: Option<&str>,
    ) -> Result<ActionMessage, String> {
        let version = exact_version(version)?;
        let inv = self.tui_inventory();
        let candidate = inv
            .versions
            .iter()
            .find(|c| {
                c.version == version
                    && entry.map_or(true, |e| e == c.entry)
            })
            .ok_or_else(|| {
                t(
                    "本机没有该 dsh-tui 版本，请先安装。",
                    "本機沒有該 dsh-tui 版本，請先安裝。",
                    "That dsh-tui version is not installed locally; install it first.",
                )
                .to_string()
            })?;
        let root = PathBuf::from(&candidate.root);
        let pkg: Value = read_json(&root.join("package.json"))?;
        let entries = bin_entries(&root, &pkg);
        self.sync_tui_profile(&version, has_dsh_bundle(&pkg))?;
        self.activate_tui(&entries, &version)?;
        Ok(ActionMessage {
            message: tf!(
                "已切换至 dsh-tui {version}，profile 已同步到相同版本。",
                "已切換至 dsh-tui {version}，profile 已同步至相同版本。",
                "Switched to dsh-tui {version}; profile synced to the same version."
            ),
        })
    }

    pub fn align_tui(&self) -> Result<ActionMessage, String> {
        let meta = self.current_tui()?;
        let pkg: Value = read_json(&Path::new(&meta.root).join("package.json"))?;
        self.sync_tui_profile(&meta.version, has_dsh_bundle(&pkg))?;
        Ok(ActionMessage {
            message: tf!(
                "已对齐：profiles/dsh-tui 已同步到当前 dsh-tui {}。",
                "已對齊：profiles/dsh-tui 已同步至目前 dsh-tui {}。",
                "Aligned: profiles/dsh-tui synced to active dsh-tui {}.",
                meta.version
            ),
        })
    }

    pub fn tui_removal_target(&self, meta: &TuiMeta) -> Result<(String, PathBuf), String> {
        let root = PathBuf::from(&meta.root);
        let entry = PathBuf::from(&meta.entry);
        let versions_dir = self.tui_versions_dir();

        let (kind, directory) = if root.starts_with(&versions_dir) {
            let directory = root
                .ancestors()
                .nth(3)
                .ok_or_else(|| {
                    t(
                        "此 dsh-tui 的安装目录结构不受支持，不能自动卸载。",
                        "此 dsh-tui 的安裝目錄結構不受支援，無法自動解除安裝。",
                        "Unsupported dsh-tui installation layout; cannot uninstall automatically.",
                    )
                    .to_string()
                })?
                .to_path_buf();
            let expected = directory.join(package_root(TUI_PACKAGE));
            let dir_name = directory
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("");
            if directory.parent() != Some(versions_dir.as_path())
                || root != expected
                || dir_name.starts_with('.')
            {
                return Err(t(
                    "此 dsh-tui 的安装目录结构不受支持，不能自动卸载。",
                    "此 dsh-tui 的安裝目錄結構不受支援，無法自動解除安裝。",
                    "Unsupported dsh-tui installation layout; cannot uninstall automatically.",
                )
                .into());
            }
            let scope_dir = root.parent().expect("scope dir").to_path_buf();
            Self::check_no_redirects(
                &[
                    versions_dir.clone(),
                    directory.clone(),
                    directory.join("node_modules"),
                    scope_dir,
                    root.clone(),
                    directory.join("ready.json"),
                    directory.join("package.json"),
                ],
                t(
                    "安装路径包含重定向，拒绝卸载。",
                    "安裝路徑包含重新導向，拒絕解除安裝。",
                    "Installation path contains symlinks/redirects; refusing to uninstall.",
                ),
            )?;
            let ready: TuiReady = read_json(&directory.join("ready.json"))?;
            let manifest: Value = read_json(&directory.join("package.json"))?;
            let dep_ver = manifest
                .get("dependencies")
                .and_then(|d| d.get(TUI_PACKAGE))
                .and_then(Value::as_str);
            if ready.entry != entry.to_string_lossy()
                || ready.version != meta.version
                || manifest.get("name").and_then(Value::as_str)
                    != Some("dsh-tui-shell-runtime")
                || dep_ver != Some(meta.version.as_str())
            {
                return Err(t(
                    "安装记录与 dsh-tui 不一致，请刷新后重试。",
                    "安裝記錄與 dsh-tui 不一致，請重新整理後重試。",
                    "Installation record does not match dsh-tui; refresh and retry.",
                )
                .into());
            }
            ("managed".to_string(), directory)
        } else {
            let selection = self.tui_selection();
            let original = selection.original_entry.clone().unwrap_or_default();
            if original.is_empty() || PathBuf::from(&original) != entry {
                return Err(t(
                    "外部安装：请使用原安装方式卸载。",
                    "外部安裝：請使用原安裝方式解除安裝。",
                    "External install: uninstall using its original package manager.",
                )
                .into());
            }
            let prefix = root
                .ancestors()
                .nth(4)
                .ok_or_else(|| {
                    t(
                        "外部安装：仅支持已记录的 npm 全局 dsh-tui 卸载。",
                        "外部安裝：僅支援已記錄的 npm 全域 dsh-tui 解除安裝。",
                        "External install: only recorded global npm dsh-tui installs can be uninstalled.",
                    )
                    .to_string()
                })?
                .to_path_buf();
            if root != prefix.join("lib").join(package_root(TUI_PACKAGE)) {
                return Err(t(
                    "外部安装：仅支持已记录的 npm 全局 dsh-tui 卸载。",
                    "外部安裝：僅支援已記錄的 npm 全域 dsh-tui 解除安裝。",
                    "External install: only recorded global npm dsh-tui installs can be uninstalled.",
                )
                .into());
            }
            let scope_dir = root.parent().expect("scope dir").to_path_buf();
            Self::check_no_redirects(
                &[
                    prefix.join("lib"),
                    prefix.join("lib/node_modules"),
                    scope_dir,
                    root.clone(),
                ],
                t(
                    "npm 安装路径包含重定向，拒绝卸载。",
                    "npm 安裝路徑包含重新導向，拒絕解除安裝。",
                    "npm installation path contains symlinks/redirects; refusing to uninstall.",
                ),
            )?;
            let pkg: Value = read_json(&root.join("package.json"))?;
            let entries = bin_entries(&root, &pkg);
            let entry_canonical = fs::canonicalize(&entry).ok();
            let valid_bin = entries.values().any(|candidate| {
                fs::canonicalize(candidate).ok() == entry_canonical
                    && entry_canonical.is_some()
            });
            if !valid_bin {
                return Err(t(
                    "npm dsh-tui 入口声明异常，不能自动卸载。",
                    "npm dsh-tui 入口聲明異常，無法自動解除安裝。",
                    "Unexpected npm dsh-tui bin declaration; cannot uninstall automatically.",
                )
                .into());
            }
            ("npm-global".to_string(), root)
        };

        if self.dsh_home.starts_with(&directory) || self.state.starts_with(&directory) {
            return Err(t(
                "安装目录包含 Harness 用户数据，拒绝卸载。",
                "安裝目錄包含 Harness 使用者資料，拒絕解除安裝。",
                "Installation directory contains Harness user data; refusing to uninstall.",
            )
            .into());
        }
        Ok((kind, directory))
    }

    pub fn guard_tui_removal(&self, directory: &Path) -> Result<(), String> {
        for name in ["dsh-tui", "dst"] {
            if let Some(link) = self.resolve_launcher(name) {
                if resolve_path(&link).starts_with(directory) {
                    return Err(t(
                        "不能卸载当前使用的 dsh-tui，请先切换到其他版本。",
                        "無法解除安裝目前使用的 dsh-tui，請先切換至其他版本。",
                        "Cannot uninstall the active dsh-tui version; switch to another version first.",
                    )
                    .into());
                }
            }
        }
        Ok(())
    }

    pub fn uninstall_tui(&self, version: &str, entry: &str) -> Result<ActionMessage, String> {
        let version = exact_version(version)?;
        if entry.is_empty() || !Path::new(entry).is_absolute() {
            return Err(t(
                "请选择本机列表中的具体 dsh-tui 安装。",
                "請選擇本機清單中的具體 dsh-tui 安裝。",
                "Select a specific dsh-tui installation from the local list.",
            )
            .into());
        }
        let inv = self.tui_inventory();
        let candidate = inv
            .versions
            .iter()
            .find(|c| c.entry == entry && c.version == version)
            .ok_or_else(|| {
                t(
                    "该 dsh-tui 已变化或不在本机列表中，请刷新后重试。",
                    "該 dsh-tui 已變更或不在本機清單中，請重新整理後重試。",
                    "That dsh-tui installation changed or is no longer in the local list; refresh and retry.",
                )
                .to_string()
            })?;
        if candidate.current {
            return Err(t(
                "不能卸载当前使用的 dsh-tui，请先切换到其他版本。",
                "無法解除安裝目前使用的 dsh-tui，請先切換至其他版本。",
                "Cannot uninstall the active dsh-tui version; switch to another version first.",
            )
            .into());
        }
        let meta = TuiMeta {
            version: candidate.version.clone(),
            entry: candidate.entry.clone(),
            root: candidate.root.clone(),
        };
        let (kind, directory) = self.tui_removal_target(&meta)?;
        self.guard_tui_removal(&directory)?;

        let mut npm_bin: Option<String> = None;
        let mut prefix_dir: Option<PathBuf> = None;
        let mut saved_links: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut original_links: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();

        if kind == "npm-global" {
            npm_bin = Some(self.tool("npm")?);
            let prefix = directory
                .ancestors()
                .nth(4)
                .ok_or_else(|| {
                    t(
                        "npm prefix 路径无效。",
                        "npm prefix 路徑無效。",
                        "Invalid npm prefix path.",
                    )
                    .to_string()
                })?
                .to_path_buf();
            for link_name in ["dsh-tui", "dst"] {
                let link = prefix.join("bin").join(link_name);
                match fs::symlink_metadata(&link) {
                    Ok(m) if m.file_type().is_symlink() => {
                        let raw = fs::read_link(&link).map_err(|e| {
                            tf!(
                                "无法读取 npm 入口链接：{e}",
                                "無法讀取 npm 入口連結：{e}",
                                "Failed to read npm bin symlink: {e}"
                            )
                        })?;
                        original_links.push((link.clone(), Some(raw.clone())));
                        if !resolve_path(&link).starts_with(&directory) {
                            saved_links.push((link, raw));
                        }
                    }
                    Ok(_) => {
                        return Err(t(
                            "npm 的 dsh-tui 入口是普通文件，拒绝覆盖；请先检查该入口。",
                            "npm 的 dsh-tui 入口是一般檔案，拒絕覆寫；請先檢查該入口。",
                            "npm's dsh-tui entry is a regular file; refusing to overwrite. Inspect it first.",
                        )
                        .into());
                    }
                    Err(_) => original_links.push((link, None)),
                }
            }
            prefix_dir = Some(prefix);
        }

        if self.tui_at(Path::new(entry))? != meta {
            return Err(t(
                "卸载前 dsh-tui 信息发生变化，请刷新后重试。",
                "解除安裝前 dsh-tui 資訊發生變更，請重新整理後重試。",
                "dsh-tui metadata changed before uninstall; refresh and retry.",
            )
            .into());
        }
        if self.tui_removal_target(&meta)? != (kind.clone(), directory.clone()) {
            return Err(t(
                "卸载前 dsh-tui 安装位置发生变化，请刷新后重试。",
                "解除安裝前 dsh-tui 安裝位置發生變更，請重新整理後重試。",
                "dsh-tui installation path changed before uninstall; refresh and retry.",
            )
            .into());
        }
        self.guard_tui_removal(&directory)?;

        for (link, original) in &original_links {
            let current = match fs::symlink_metadata(link) {
                Ok(m) if m.file_type().is_symlink() => fs::read_link(link).ok(),
                Ok(_) => {
                    return Err(t(
                        "卸载前 npm 入口发生变化，请刷新后重试。",
                        "解除安裝前 npm 入口發生變更，請重新整理後重試。",
                        "npm entry changed before uninstall; refresh and retry.",
                    )
                    .into());
                }
                Err(_) => None,
            };
            if current != *original {
                return Err(t(
                    "卸载前 npm 入口发生变化，请刷新后重试。",
                    "解除安裝前 npm 入口發生變更，請重新整理後重試。",
                    "npm entry changed before uninstall; refresh and retry.",
                )
                .into());
            }
        }

        if kind == "managed" {
            self.host.remove_dir_all(&directory)?;
        } else {
            let npm = npm_bin.expect("npm");
            let prefix = prefix_dir.expect("prefix");
            let uninstall_res = self.run_streaming(
                &npm,
                &[
                    "uninstall".into(),
                    "--global".into(),
                    "--prefix".into(),
                    prefix.to_string_lossy().into_owned(),
                    TUI_PACKAGE.into(),
                    "--ignore-scripts".into(),
                    "--no-audit".into(),
                    "--no-fund".into(),
                    "--offline".into(),
                ],
                None,
                Duration::from_secs(900),
            );
            for (link, target) in &saved_links {
                if let Err(err) = symlink(target, link) {
                    if err.kind() == std::io::ErrorKind::AlreadyExists {
                        let unchanged = fs::symlink_metadata(link)
                            .map(|m| m.file_type().is_symlink())
                            .unwrap_or(false)
                            && fs::read_link(link).ok().as_ref() == Some(target);
                        if !unchanged {
                            return Err(t(
                                "卸载期间 dsh-tui 入口发生变化，已保留现有入口，请检查后再启动。",
                                "解除安裝期間 dsh-tui 入口發生變更，已保留現有入口，請檢查後再啟動。",
                                "dsh-tui entry changed during uninstall; kept existing entry. Inspect before launching.",
                            )
                            .into());
                        }
                    } else {
                        return Err(tf!(
                            "恢复 dsh-tui 入口失败：{err}",
                            "還原 dsh-tui 入口失敗：{err}",
                            "Failed to restore dsh-tui entry: {err}"
                        ));
                    }
                }
            }
            if let Err(err) = uninstall_res {
                return Err(err.into_message());
            }
            if directory.exists() {
                return Err(t(
                    "npm 未移除该 dsh-tui，请查看操作日志。",
                    "npm 未移除該 dsh-tui，請檢視操作日誌。",
                    "npm did not remove that dsh-tui installation; see operation logs.",
                )
                .into());
            }
        }

        let sel_path = self.tui_state_dir().join("tui-selection.json");
        let mut selection = self.tui_selection();
        if let Some(orig) = selection.original_entry.clone() {
            if Path::new(&orig).starts_with(&directory) {
                selection.original_entry = None;
                atomic_json(&sel_path, &selection)?;
            }
        }

        Ok(ActionMessage {
            message: tf!(
                "已卸载 dsh-tui {version}。会话、配置与插件数据已保留。",
                "已解除安裝 dsh-tui {version}。工作階段、設定與外掛資料已保留。",
                "Uninstalled dsh-tui {version}. Sessions, config, and plugin data were preserved."
            ),
        })
    }

    pub fn tui_doctor(&self) -> TuiDoctorReport {
        let mut checks: Vec<TuiDoctorCheck> = Vec::new();

        let node_path = self.tool("node").ok();
        let node_version = node_path.as_ref().and_then(|node| {
            self.run_capture(
                node,
                &["--version".into()],
                None,
                Duration::from_secs(10),
                None,
            )
            .ok()
            .map(|s| s.trim().trim_start_matches('v').to_string())
            .filter(|s| !s.is_empty())
        });
        checks.push(TuiDoctorCheck {
            name: "node".into(),
            ok: node_path.is_some(),
            detail: match (&node_path, &node_version) {
                (Some(_), Some(v)) => format!("Node {v}"),
                (Some(_), None) => t(
                    "已找到 Node，但版本无法读取。",
                    "已找到 Node，但無法讀取版本。",
                    "Node found, but its version could not be read.",
                )
                .into(),
                _ => t("未找到 Node。", "未找到 Node。", "Node not found.").into(),
            },
        });

        let core = self.current_core().ok();
        checks.push(TuiDoctorCheck {
            name: "dsh".into(),
            ok: core.is_some(),
            detail: match &core {
                Some(c) => tf!(
                    "当前内核 {}",
                    "目前核心 {}",
                    "Active kernel {}",
                    c.version
                ),
                None => t(
                    "未找到当前内核。",
                    "未找到目前核心。",
                    "No active kernel found.",
                )
                .into(),
            },
        });

        let pnpm_path = self.tool("pnpm").ok();
        checks.push(TuiDoctorCheck {
            name: "pnpm".into(),
            ok: pnpm_path.is_some(),
            detail: if pnpm_path.is_some() {
                t("已找到 pnpm。", "已找到 pnpm。", "pnpm found.").into()
            } else {
                t(
                    "未找到 pnpm（插件管理需要它）。",
                    "未找到 pnpm（外掛管理需要它）。",
                    "pnpm not found (required for plugin management).",
                )
                .into()
            },
        });

        let inv = self.tui_inventory();
        let alignment_ok = inv.alignment == TuiAlignment::Aligned;
        checks.push(TuiDoctorCheck {
            name: "alignment".into(),
            ok: alignment_ok,
            detail: match inv.alignment {
                TuiAlignment::Aligned => t(
                    "profiles/dsh-tui 与当前启动器版本一致。",
                    "profiles/dsh-tui 與目前啟動器版本一致。",
                    "profiles/dsh-tui matches the active launcher version.",
                )
                .into(),
                TuiAlignment::Misaligned => t(
                    "profiles/dsh-tui 与当前启动器版本不一致，可执行对齐。",
                    "profiles/dsh-tui 與目前啟動器版本不一致，可執行對齊。",
                    "profiles/dsh-tui differs from the active launcher; run Align.",
                )
                .into(),
                TuiAlignment::ProfileMissing => t(
                    "profiles/dsh-tui 未配置 dsh-tui。",
                    "profiles/dsh-tui 未設定 dsh-tui。",
                    "dsh-tui is not configured in profiles/dsh-tui.",
                )
                .into(),
                TuiAlignment::NotInstalled => {
                    t("未安装 dsh-tui。", "未安裝 dsh-tui。", "dsh-tui is not installed.").into()
                }
                TuiAlignment::Unknown => {
                    t("对齐状态未知。", "對齊狀態未知。", "Alignment status is unknown.").into()
                }
            },
        });

        let compat_status = inv.compat.as_ref().map(|c| c.status);
        // State exactly which copy was checked: the profile runtime is
        // what actually runs, so it wins over the global launcher.
        let compat_subject = match &inv.compat {
            Some(c) => {
                let from_profile = self
                    .profile_tui_meta()
                    .map(|m| m.entry == c.entry.clone().unwrap_or_default())
                    .unwrap_or(false);
                let source = if from_profile {
                    t(
                        "profiles/dsh-tui 实装运行时",
                        "profiles/dsh-tui 實際執行階段",
                        "installed profiles/dsh-tui runtime",
                    )
                } else {
                    t("当前启动器", "目前啟動器", "active launcher")
                };
                let ver = c
                    .version
                    .as_deref()
                    .unwrap_or_else(|| t("未知版本", "未知版本", "unknown version"));
                tf!(
                    "已检查{source} dsh-tui {ver}",
                    "已檢查{source} dsh-tui {ver}",
                    "Checked {source} dsh-tui {ver}"
                )
            }
            None => t(
                "没有可检查的 dsh-tui 安装",
                "沒有可檢查的 dsh-tui 安裝",
                "No dsh-tui installation to check",
            )
            .to_string(),
        };
        checks.push(TuiDoctorCheck {
            name: "compat".into(),
            ok: compat_status == Some(RangeStatus::Match),
            detail: match compat_status {
                Some(RangeStatus::Match) => tf!(
                    "{compat_subject}声明兼容当前内核。",
                    "{compat_subject}聲明相容於目前核心。",
                    "{compat_subject}: declared compatible with active kernel."
                ),
                Some(RangeStatus::Mismatch) => tf!(
                    "{compat_subject}不兼容当前内核。",
                    "{compat_subject}不相容於目前核心。",
                    "{compat_subject}: incompatible with active kernel."
                ),
                Some(RangeStatus::Invalid) => tf!(
                    "{compat_subject}的兼容声明无效。",
                    "{compat_subject}的相容聲明無效。",
                    "{compat_subject}: invalid compatibility declaration."
                ),
                Some(RangeStatus::Unknown) => tf!(
                    "{compat_subject}与当前内核兼容性未知。",
                    "{compat_subject}與目前核心相容性未知。",
                    "{compat_subject}: compatibility with active kernel is unknown."
                ),
                Some(RangeStatus::Undeclared) => tf!(
                    "{compat_subject}未声明内核兼容范围。",
                    "{compat_subject}未聲明核心相容範圍。",
                    "{compat_subject}: no kernel compatibility range declared."
                ),
                None => t(
                    "没有可检查的 dsh-tui 安装。",
                    "沒有可檢查的 dsh-tui 安裝。",
                    "No dsh-tui installation available to check.",
                )
                .into(),
            },
        });

        // Presence-only secret check: names only, never values.
        let env = self.get_env();
        let mut key_sources: Vec<String> = Vec::new();
        for candidate in [
            "DEEPSEEK_API_KEY",
            "DSH_API_KEY",
            "OPENAI_API_KEY",
            "ANTHROPIC_API_KEY",
        ] {
            if env.get(candidate).map(|v| !v.trim().is_empty()).unwrap_or(false) {
                key_sources.push(candidate.to_string());
            }
        }
        for (key, value) in &env {
            if key.ends_with("_API_KEY") && !value.trim().is_empty() {
                if !key_sources.iter().any(|s| s == key) {
                    key_sources.push(key.clone());
                }
            }
        }
        // Presence-only credentials-file check: file existence and
        // top-level config item *names* only. Values are never read
        // into the report beyond discarding everything after the
        // first ':' of each line.
        let credentials_path = self.dsh_home.join(".credentials.yaml");
        let credentials_present = credentials_path.is_file();
        let mut credential_names: Vec<String> = Vec::new();
        if credentials_present {
            if let Ok(text) = fs::read_to_string(&credentials_path) {
                for line in text.lines() {
                    if line.starts_with(|c: char| c == ' ' || c == '\t' || c == '#') {
                        continue;
                    }
                    if let Some((name, _value)) = line.split_once(':') {
                        let name = name.trim();
                        if !name.is_empty()
                            && name
                                .chars()
                                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
                            && !credential_names.iter().any(|n| n == name)
                        {
                            credential_names.push(name.to_string());
                        }
                    }
                }
            }
        }
        credential_names.sort();
        checks.push(TuiDoctorCheck {
            name: "credentials_file".into(),
            ok: credentials_present,
            detail: if credentials_present {
                if credential_names.is_empty() {
                    t(
                        "已检测到 .credentials.yaml（仅报告存在性，不读取密钥值）。",
                        "已偵測到 .credentials.yaml（僅回報存在性，不讀取金鑰值）。",
                        "Detected .credentials.yaml (presence only; secret values are never read).",
                    )
                    .into()
                } else {
                    tf!(
                        "已检测到 .credentials.yaml，配置项名称：{}（不读取密钥值）。",
                        "已偵測到 .credentials.yaml，設定項名稱：{}（不讀取金鑰值）。",
                        "Detected .credentials.yaml with keys: {} (secret values are never read).",
                        credential_names.join(", ")
                    )
                }
            } else {
                t(
                    "未检测到 .credentials.yaml。",
                    "未偵測到 .credentials.yaml。",
                    ".credentials.yaml not found.",
                )
                .into()
            },
        });
        if credentials_present && !key_sources.iter().any(|s| s == ".credentials.yaml") {
            key_sources.push(".credentials.yaml".to_string());
        }
        key_sources.sort();
        let ui_key_configured = !key_sources.is_empty();
        checks.push(TuiDoctorCheck {
            name: "ui_key".into(),
            ok: ui_key_configured,
            detail: if ui_key_configured {
                tf!(
                    "已配置密钥来源：{}（仅报告是否配置）。",
                    "已設定金鑰來源：{}（僅回報是否設定）。",
                    "Configured key sources: {} (presence only).",
                    key_sources.join(", ")
                )
            } else {
                t(
                    "未检测到已配置的密钥环境变量或 .credentials.yaml。",
                    "未偵測到已設定的金鑰環境變數或 .credentials.yaml。",
                    "No API key environment variables or .credentials.yaml detected.",
                )
                .into()
            },
        });

        TuiDoctorReport {
            checks,
            node_version,
            dsh_version: core.map(|c| c.version),
            alignment: inv.alignment,
            compat_status,
            ui_key_configured,
            key_sources,
        }
    }

    /// Pick the dsh-tui copy for a safe launch: the global launcher
    /// when it is compatible with the current kernel, otherwise a
    /// compatible `profiles/dsh-tui` installed copy or managed install
    /// when one exists. Falls back to the global launcher (legacy
    /// behaviour) when nothing is compatible.
    fn safe_tui_meta(&self) -> Result<TuiMeta, String> {
        let current = self.current_tui().ok();
        let core_version = self.current_core().ok().map(|c| c.version);
        let compatible = |m: &TuiMeta| {
            matches!(
                self.compat_for(m, core_version.as_deref()),
                Some(c) if c.status == RangeStatus::Match
            )
        };
        if let Some(cur) = &current {
            if compatible(cur) {
                return Ok(cur.clone());
            }
        }
        if let Some(pm) = self.profile_tui_meta() {
            if compatible(&pm) {
                return Ok(pm);
            }
        }
        for m in self.managed_tui_metas() {
            if compatible(&m) {
                return Ok(m);
            }
        }
        current.ok_or_else(|| {
            t(
                "未找到 dsh-tui 启动器，请先安装 dsh-tui。",
                "未找到 dsh-tui 啟動器，請先安裝 dsh-tui。",
                "dsh-tui launcher not found; install dsh-tui first.",
            )
            .to_string()
        })
    }

    pub fn prepare_tui_launch(&self, safe: bool) -> Result<TuiLaunchPlan, String> {
        if !safe {
            let launcher = self.resolve_launcher("dsh-tui").ok_or_else(|| {
                t(
                    "未找到 dsh-tui 启动器，请先安装 dsh-tui。",
                    "未找到 dsh-tui 啟動器，請先安裝 dsh-tui。",
                    "dsh-tui launcher not found; install dsh-tui first.",
                )
                .to_string()
            })?;
            let version = self.current_tui().ok().map(|m| m.version);
            let mut env = self.get_env();
            env.insert(
                "DSH_HOME".into(),
                self.dsh_home.to_string_lossy().into_owned(),
            );
            return Ok(TuiLaunchPlan {
                command: launcher.to_string_lossy().into_owned(),
                args: Vec::new(),
                cwd: self.home.to_string_lossy().into_owned(),
                dsh_home: self.dsh_home.to_string_lossy().into_owned(),
                env,
                mode: "normal".into(),
                safe: false,
                version,
            });
        }

        let meta = self.safe_tui_meta()?;
        let runs = self.state.join("safe-runs");
        ensure_private_dir(&runs)?;
        let clean = build_temp_dir("tui-session-", &runs)?;
        let profile = clean.join("profiles").join(TUI_PROFILE);
        atomic_json(
            &profile.join("package.json"),
            &json!({
                "name": "dsh-safe-tui",
                "private": true,
                "dependencies": { (TUI_PACKAGE): meta.version.clone() },
                "dsh": {
                    "profile": {
                        "bundles": ["@deepseek-ai/dsh-base", TUI_PACKAGE],
                        "patchReload": "startup"
                    }
                }
            }),
        )?;
        // Cold-start offline through the locally installed package only:
        // link (never copy) the installed bundle; no user patch or plugins.
        // Link failures must surface: a silently missing runtime would
        // start a broken safe session.
        let link_parent = profile
            .join(package_root(TUI_PACKAGE))
            .parent()
            .expect("link parent")
            .to_path_buf();
        fs::create_dir_all(&link_parent).map_err(|e| {
            tf!(
                "无法创建安全模式 profile 目录：{e}",
                "無法建立安全模式 profile 目錄：{e}",
                "Failed to create safe-mode profile directory: {e}"
            )
        })?;
        symlink(Path::new(&meta.root), link_parent.join("dsh-tui")).map_err(|e| {
            tf!(
                "无法链接安全模式 dsh-tui 运行时：{e}",
                "無法連結安全模式 dsh-tui 執行階段：{e}",
                "Failed to symlink safe-mode dsh-tui runtime: {e}"
            )
        })?;

        let mut env = self.get_env();
        env.remove("NODE_OPTIONS");
        env.remove("NODE_PATH");
        env.remove("DSH_SNAPSHOT");
        env.remove("DSH_PROFILE");
        env.insert("DSH_HOME".into(), clean.to_string_lossy().into_owned());

        // Launch through node explicitly: the installed entry script
        // must not depend on its executable bit or shebang handling.
        let node = self.tool("node")?;
        Ok(TuiLaunchPlan {
            command: node,
            args: vec![meta.entry.clone()],
            cwd: clean.to_string_lossy().into_owned(),
            dsh_home: clean.to_string_lossy().into_owned(),
            env,
            mode: "safe".into(),
            safe: true,
            version: Some(meta.version.clone()),
        })
    }
}




