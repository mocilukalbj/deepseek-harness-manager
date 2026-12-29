use crate::backend::{
    authenticate, candidate_urls, listening, read_log, resolve_normal, ResolveResult,
};
use crate::i18n::t;
use crate::process::{
    atomic_json, ensure_private_dir, expand_tilde, process_identity, read_json,
    read_json_or_default, resolve_path, spawn_detached, stop_process_group, CommandRunner,
    FileLock, RealCommandRunner, RunError,
};
use crate::semver_npm::{check_ranges, compatibility, RangeKind, RangeRow, RangeStatus};
use crate::dsh_tui::{TuiCompatInfo, TUI_PACKAGE};
use crate::profile_config::ProfileConfigPriority;
use crate::tf;
use crate::validation::{
    exact_version, package_name, profile_name, redact, systemd_unit_name, CORE, OFFICIAL,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::net::TcpListener;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    pub home: String,
    pub port: u32,
    #[serde(default)]
    pub safe_port: Option<u32>,
    #[serde(default)]
    pub dsh_home: Option<String>,
    #[serde(default)]
    pub management_home: Option<String>,
    #[serde(default)]
    pub core_executable: Option<String>,
    #[serde(default)]
    pub journal_unit: Option<String>,
    #[serde(default)]
    pub launcher: Option<String>,
    #[serde(default)]
    pub log_glob: Option<String>,
    #[serde(default)]
    pub webview_exe: Option<String>,
    #[serde(default)]
    pub tui_executable: Option<String>,
    /// Default Web frontend open mode (`browser` | `webview` | `auto`)
    /// from backend.json; CLI `--open-mode` overrides it, and the
    /// fallback when neither is set is `browser`.
    #[serde(default)]
    pub web_open_mode: Option<String>,
    /// Optional UI/core language (`zh-CN` | `zh-TW` | `en` | `auto`).
    #[serde(default)]
    pub lang: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Request {
    Status,
    Versions {
        #[serde(default = "default_core_package")]
        package: String,
    },
    VersionInfo {
        #[serde(default = "default_core_package")]
        package: String,
        version: String,
    },
    OpenNormal,
    OpenSafe,
    StopNormal,
    StopSafe,
    InstallCore {
        version: String,
    },
    SwitchCore {
        version: String,
        #[serde(default)]
        entry: Option<String>,
    },
    UninstallCore {
        version: String,
        entry: String,
    },
    PluginInstall {
        #[serde(default = "default_profile")]
        profile: String,
        package: String,
        version: String,
    },
    PluginRemove {
        #[serde(default = "default_profile")]
        profile: String,
        package: String,
    },
    PluginToggle {
        #[serde(default = "default_profile")]
        profile: String,
        package: String,
        enabled: bool,
    },
    TuiInventory,
    InstallTui {
        version: String,
    },
    SwitchTui {
        version: String,
        #[serde(default)]
        entry: Option<String>,
    },
    AlignTui,
    UninstallTui {
        version: String,
        entry: String,
    },
    TuiDoctor,
    PrepareTuiLaunch {
        #[serde(default)]
        safe: bool,
    },
    SharedConfigStatus,
    #[serde(rename_all = "camelCase")]
    UnifyProfileConfig {
        #[serde(default)]
        priority: ProfileConfigPriority,
    },
    SplitProfileConfig,
    #[serde(rename_all = "camelCase")]
    PluginSync {
        from_profile: String,
        to_profile: String,
        package: String,
    },
}

fn default_core_package() -> String {
    CORE.to_string()
}

fn default_profile() -> String {
    "web".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreMeta {
    pub version: String,
    pub entry: String,
    pub root: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreEntry {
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginEntry {
    pub name: String,
    pub spec: String,
    pub version: Option<String>,
    pub enabled: bool,
    pub peers: BTreeMap<String, String>,
    pub local: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileEntry {
    pub name: String,
    pub plugins: Vec<PluginEntry>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Inventory {
    pub core: Option<CoreMeta>,
    pub core_error: Option<String>,
    pub cores: Vec<CoreEntry>,
    pub profiles: Vec<ProfileEntry>,
    pub normal_running: bool,
    pub safe_running: bool,
    pub safe_port: u16,
    pub dsh_home: String,
    pub log_tail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionsResult {
    pub package: String,
    pub versions: Vec<String>,
    pub tags: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledPluginCheck {
    pub profile: String,
    pub name: String,
    pub version: Option<String>,
    pub enabled: bool,
    pub checks: Vec<RangeRow>,
    pub core_status: RangeStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileError {
    pub profile: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionInfo {
    pub package: String,
    pub version: String,
    pub description: String,
    pub current_core: Option<String>,
    pub target_core: Option<String>,
    pub node_version: Option<String>,
    pub checks: Vec<RangeRow>,
    pub engines: Vec<RangeRow>,
    pub core_status: RangeStatus,
    pub installed_plugins: Vec<InstalledPluginCheck>,
    pub profile_errors: Vec<ProfileError>,
    pub is_bundle: bool,
    pub deprecated: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tui_compat: Option<TuiCompatInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenResult {
    pub url: String,
    pub version: String,
    pub mode: String,
    #[serde(default)]
    pub started: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionMessage {
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Response {
    Inventory(Inventory),
    Versions(VersionsResult),
    VersionInfo(VersionInfo),
    Open(OpenResult),
    Message(ActionMessage),
    TuiInventory(crate::dsh_tui::TuiInventory),
    TuiDoctor(crate::dsh_tui::TuiDoctorReport),
    TuiLaunch(crate::dsh_tui::TuiLaunchPlan),
    SharedConfig(crate::profile_config::SharedConfigStatusReport),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SelectionRecord {
    #[serde(skip_serializing_if = "Option::is_none")]
    activation_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    original_entry: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SafeProcessRecord {
    pid: u32,
    identity: String,
    log: String,
    home: String,
    version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ReadyRecord {
    entry: String,
    version: String,
}

pub trait SpawnedChild: Send {
    fn pid(&self) -> u32;
    fn try_wait_exited(&mut self) -> Result<bool, String>;
    fn terminate(&mut self);
}

struct RealChild(Child);

impl SpawnedChild for RealChild {
    fn pid(&self) -> u32 {
        self.0.id()
    }

    fn try_wait_exited(&mut self) -> Result<bool, String> {
        self.0
            .try_wait()
            .map(|opt| opt.is_some())
            .map_err(|e| e.to_string())
    }

    fn terminate(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub trait HostOps: Send + Sync {
    fn run_capture(
        &self,
        cmd: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &HashMap<String, String>,
        timeout: Duration,
    ) -> Result<String, RunError>;

    fn run_streaming(
        &self,
        cmd: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &HashMap<String, String>,
        timeout: Duration,
        log_path: &Path,
    ) -> Result<(), RunError>;

    fn spawn_detached(
        &self,
        cmd: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &HashMap<String, String>,
        log_path: &Path,
    ) -> Result<Box<dyn SpawnedChild>, String>;

    fn listening(&self, port: u16) -> bool;

    fn process_identity(&self, pid: u32) -> Option<String>;

    fn stop_process_group(&self, pid: u32, is_alive: &dyn Fn() -> bool) -> Result<(), String>;

    fn resolve_normal(
        &self,
        home: &Path,
        dsh_home: &Path,
        port: u16,
        log_glob: Option<&str>,
        journal_unit: Option<&str>,
        launcher: Option<&str>,
        base_env: &HashMap<String, String>,
    ) -> Result<ResolveResult, String>;

    fn authenticate(&self, url: &str) -> Result<(), String>;

    fn candidate_urls(&self, log: &str, port: u16) -> Vec<String>;

    fn remove_dir_all(&self, path: &Path) -> Result<(), String>;

    fn which(&self, name: &str, path_env: &str) -> Option<PathBuf>;

    fn sleep(&self, duration: Duration);
}

#[derive(Debug, Default, Clone, Copy)]
pub struct RealHostOps;

pub fn which_in_path(name: &str, path_env: &str) -> Option<PathBuf> {
    let candidate = Path::new(name);
    if candidate.components().count() > 1 {
        if is_executable_file(candidate) {
            return Some(candidate.to_path_buf());
        }
        return None;
    }
    for dir in std::env::split_paths(path_env) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let full = dir.join(name);
        if is_executable_file(&full) {
            return Some(full);
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    meta.is_file() && (meta.permissions().mode() & 0o111) != 0
}

impl HostOps for RealHostOps {
    fn run_capture(
        &self,
        cmd: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &HashMap<String, String>,
        timeout: Duration,
    ) -> Result<String, RunError> {
        RealCommandRunner.run_capture(cmd, args, cwd, env, timeout)
    }

    fn run_streaming(
        &self,
        cmd: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &HashMap<String, String>,
        timeout: Duration,
        log_path: &Path,
    ) -> Result<(), RunError> {
        RealCommandRunner.run_streaming(cmd, args, cwd, env, timeout, log_path)
    }

    fn spawn_detached(
        &self,
        cmd: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &HashMap<String, String>,
        log_path: &Path,
    ) -> Result<Box<dyn SpawnedChild>, String> {
        spawn_detached(cmd, args, cwd, env, log_path).map(|c| Box::new(RealChild(c)) as _)
    }

    fn listening(&self, port: u16) -> bool {
        listening(port)
    }

    fn process_identity(&self, pid: u32) -> Option<String> {
        process_identity(pid)
    }

    fn stop_process_group(&self, pid: u32, is_alive: &dyn Fn() -> bool) -> Result<(), String> {
        stop_process_group(pid, is_alive)
    }

    fn resolve_normal(
        &self,
        home: &Path,
        dsh_home: &Path,
        port: u16,
        log_glob: Option<&str>,
        journal_unit: Option<&str>,
        launcher: Option<&str>,
        base_env: &HashMap<String, String>,
    ) -> Result<ResolveResult, String> {
        resolve_normal(
            home,
            dsh_home,
            port,
            log_glob,
            journal_unit,
            launcher,
            base_env,
        )
    }

    fn authenticate(&self, url: &str) -> Result<(), String> {
        authenticate(url)
    }

    fn candidate_urls(&self, log: &str, port: u16) -> Vec<String> {
        candidate_urls(log, port)
    }

    fn remove_dir_all(&self, path: &Path) -> Result<(), String> {
        fs::remove_dir_all(path).map_err(|e| {
            tf!(
                "删除目录失败 {}：{e}",
                "刪除目錄失敗 {}：{e}",
                "Failed to remove directory {}: {e}",
                path.display()
            )
        })
    }

    fn which(&self, name: &str, path_env: &str) -> Option<PathBuf> {
        which_in_path(name, path_env)
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

fn etarget_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\bETARGET\b").expect("valid ETARGET regex"))
}

fn missing_version_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"No matching version found for (\S+)\.").expect("valid regex"))
}

fn node_version_key(path: &Path) -> Vec<u64> {
    let Some(parent) = path.parent() else {
        return vec![0];
    };
    let name = parent
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .trim_start_matches('v');
    let parsed: Result<Vec<u64>, _> = name.split('.').map(|s| s.parse::<u64>()).collect();
    parsed.unwrap_or_else(|_| vec![0])
}

fn sorted_nvm_bins(base: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let versions_dir = base.join(".nvm/versions/node");
    if let Ok(entries) = fs::read_dir(versions_dir) {
        for entry in entries.flatten() {
            let bin = entry.path().join("bin");
            if bin.is_dir() {
                dirs.push(bin);
            }
        }
    }
    dirs.sort_by(|a, b| node_version_key(b).cmp(&node_version_key(a)));
    dirs
}

fn join_paths(parts: &[&str]) -> String {
    parts
        .iter()
        .copied()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(":")
}

fn last_chars(s: &str, max_chars: usize) -> String {
    let total = s.chars().count();
    if total <= max_chars {
        s.to_string()
    } else {
        s.chars().skip(total - max_chars).collect()
    }
}

pub(crate) fn build_temp_dir(prefix: &str, parent: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(parent).map_err(|e| {
        tf!(
            "无法创建目录 {}：{e}",
            "無法建立目錄 {}：{e}",
            "Failed to create directory {}: {e}",
            parent.display()
        )
    })?;
    for _ in 0..8 {
        let candidate = parent.join(format!("{prefix}{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
        match fs::create_dir(&candidate) {
            Ok(()) => {
                let _ = fs::set_permissions(&candidate, fs::Permissions::from_mode(0o700));
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(tf!(
                    "无法创建临时目录 {}：{e}",
                    "無法建立暫存目錄 {}：{e}",
                    "Failed to create temporary directory {}: {e}",
                    candidate.display()
                ));
            }
        }
    }
    Err(t(
        "创建临时目录失败。",
        "建立暫存目錄失敗。",
        "Failed to create temporary directory.",
    )
    .into())
}

pub(crate) struct TempDirGuard {
    path: PathBuf,
    armed: bool,
}

impl TempDirGuard {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    pub(crate) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if self.armed && self.path.exists() {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

struct ProbeGuard {
    child: Option<Box<dyn SpawnedChild>>,
    clean_dir: PathBuf,
}

impl Drop for ProbeGuard {
    fn drop(&mut self) {
        if let Some(ref mut child) = self.child {
            let pid = child.pid() as libc::pid_t;
            if child.try_wait_exited().unwrap_or(true) == false {
                unsafe {
                    libc::killpg(pid, libc::SIGTERM);
                }
                let start = Instant::now();
                let mut exited = false;
                while start.elapsed() < Duration::from_secs(5) {
                    if child.try_wait_exited().unwrap_or(true) {
                        exited = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                if !exited {
                    unsafe {
                        libc::killpg(pid, libc::SIGKILL);
                    }
                    child.terminate();
                }
            }
        }
        let _ = fs::remove_dir_all(&self.clean_dir);
    }
}

pub struct Maintenance<H: HostOps = RealHostOps> {
    pub config: Config,
    pub home: PathBuf,
    pub dsh_home: PathBuf,
    pub state: PathBuf,
    pub log: PathBuf,
    pub port: u16,
    pub safe_port: u16,
    env: Mutex<HashMap<String, String>>,
    pub host: H,
}

pub type RealMaintenance = Maintenance<RealHostOps>;

impl Maintenance<RealHostOps> {
    pub fn new(config: Config) -> Result<Self, String> {
        Self::with_host(config, RealHostOps)
    }
}

impl<H: HostOps> Maintenance<H> {
    pub fn with_host(config: Config, host: H) -> Result<Self, String> {
        if config.home.trim().is_empty() {
            return Err(t(
                "backend.json 缺少 home 配置。",
                "backend.json 缺少 home 設定。",
                "backend.json is missing the required 'home' field.",
            )
            .into());
        }
        let home = resolve_path(Path::new(&config.home));
        let dsh_home = match &config.dsh_home {
            Some(p) if !p.trim().is_empty() => resolve_path(Path::new(p)),
            _ => resolve_path(&home.join(".dsh")),
        };
        let state = match &config.management_home {
            Some(p) if !p.trim().is_empty() => resolve_path(Path::new(p)),
            _ => resolve_path(&home.join(".local/share/dsh-tauri")),
        };

        let port_u32 = config.port;
        let safe_port_u32 = config.safe_port.unwrap_or(port_u32.saturating_add(1));
        if !(1024..=65535).contains(&port_u32)
            || !(1024..=65535).contains(&safe_port_u32)
            || port_u32 == safe_port_u32
        {
            return Err(t(
                "普通模式与安全模式需要不同的端口（1024–65535）。",
                "一般模式與安全模式需要不同的連接埠（1024–65535）。",
                "Normal and safe modes require distinct ports (1024–65535).",
            )
            .into());
        }
        let port = port_u32 as u16;
        let safe_port = safe_port_u32 as u16;

        let mut env: HashMap<String, String> = std::env::vars()
            .filter(|(k, _)| !k.starts_with("DSH_"))
            .collect();
        env.insert("HOME".into(), home.to_string_lossy().into_owned());
        let npm_global = home.join(".npm-global/bin");
        let local_bin = home.join(".local/bin");
        let existing_path = env.get("PATH").cloned().unwrap_or_default();
        let mut path_val = join_paths(&[
            npm_global.to_string_lossy().as_ref(),
            local_bin.to_string_lossy().as_ref(),
            &existing_path,
        ]);

        let mut home_candidates = vec![home.clone()];
        if let Some(sys_home) = std::env::var_os("HOME").map(PathBuf::from) {
            if !home_candidates.contains(&sys_home) {
                home_candidates.push(sys_home);
            }
        }
        for candidate in home_candidates {
            let node_dirs = sorted_nvm_bins(&candidate);
            if let Some(first) = node_dirs.first() {
                path_val = join_paths(&[first.to_string_lossy().as_ref(), &path_val]);
                break;
            }
        }
        env.insert("PATH".into(), path_val);
        env.insert("CI".into(), "1".into());
        env.insert("npm_config_yes".into(), "true".into());
        env.insert("PYTHONUNBUFFERED".into(), "1".into());

        let log = state.join("maintenance.log");
        Ok(Self {
            config,
            home,
            dsh_home,
            state,
            log,
            port,
            safe_port,
            env: Mutex::new(env),
            host,
        })
    }

    pub fn set_env(&self, key: &str, value: &str) {
        self.env
            .lock()
            .expect("env mutex")
            .insert(key.to_string(), value.to_string());
    }

    pub fn get_env(&self) -> HashMap<String, String> {
        self.env.lock().expect("env mutex").clone()
    }

    pub fn lock(&self) -> Result<FileLock, String> {
        FileLock::acquire(&self.state)
    }

    pub fn run_capture(
        &self,
        cmd: &str,
        args: &[String],
        cwd: Option<&Path>,
        timeout: Duration,
        env_override: Option<&HashMap<String, String>>,
    ) -> Result<String, RunError> {
        let env = match env_override {
            Some(e) => e.clone(),
            None => self.get_env(),
        };
        self.host.run_capture(cmd, args, cwd, &env, timeout)
    }

    pub fn run_streaming(
        &self,
        cmd: &str,
        args: &[String],
        cwd: Option<&Path>,
        timeout: Duration,
    ) -> Result<(), RunError> {
        ensure_private_dir(&self.state).map_err(RunError::Failed)?;
        let env = self.get_env();
        self.host
            .run_streaming(cmd, args, cwd, &env, timeout, &self.log)
    }

    pub fn tool(&self, name: &str) -> Result<String, String> {
        let current_path = {
            self.env
                .lock()
                .expect("env mutex")
                .get("PATH")
                .cloned()
                .unwrap_or_default()
        };
        if let Some(found) = self.host.which(name, &current_path) {
            return Ok(found.to_string_lossy().into_owned());
        }

        let mut candidates = vec![self.home.clone()];
        if let Some(sys_home) = std::env::var_os("HOME").map(PathBuf::from) {
            if !candidates.contains(&sys_home) {
                candidates.push(sys_home);
            }
        }

        let base_env = self.get_env();
        for base in candidates {
            let nvm_sh = base.join(".nvm/nvm.sh");
            if nvm_sh.is_file() {
                if let Some(nvm_dir) = nvm_sh.parent() {
                    let script = format!(
                        "export NVM_DIR=\"{}\"; . \"{}\"; nvm use default >/dev/null 2>&1 || exit 1; printf \"%s\" \"$PATH\"",
                        nvm_dir.display(),
                        nvm_sh.display()
                    );
                    let mut nvm_env = base_env.clone();
                    nvm_env.insert("HOME".into(), base.to_string_lossy().into_owned());
                    if let Ok(new_path) = self.host.run_capture(
                        "bash",
                        &["-c".into(), script],
                        None,
                        &nvm_env,
                        Duration::from_secs(30),
                    ) {
                        if !new_path.trim().is_empty() {
                            self.set_env("PATH", &new_path);
                            if let Some(found) = self.host.which(name, &new_path) {
                                return Ok(found.to_string_lossy().into_owned());
                            }
                        }
                    }
                }
            }

            for bin_dir in sorted_nvm_bins(&base) {
                let candidate_tool = bin_dir.join(name);
                if is_executable_file(&candidate_tool) {
                    let updated_path = {
                        let mut guard = self.env.lock().expect("env mutex");
                        let cur = guard.get("PATH").cloned().unwrap_or_default();
                        let joined = join_paths(&[bin_dir.to_string_lossy().as_ref(), &cur]);
                        guard.insert("PATH".into(), joined.clone());
                        joined
                    };
                    let _ = updated_path;
                    return Ok(candidate_tool.to_string_lossy().into_owned());
                }
            }
        }

        Err(tf!(
            "未找到 {name}。请先安装它并加入 PATH；管理页面仍可使用。",
            "未找到 {name}。請先安裝並加入 PATH；管理介面仍可使用。",
            "{name} was not found. Install it and add it to PATH; the manager remains usable."
        ))
    }

    pub fn activation_path(&self) -> Result<PathBuf, String> {
        let selection: SelectionRecord =
            read_json_or_default(&self.state.join("selection.json")).unwrap_or_default();
        let raw = self
            .config
            .core_executable
            .clone()
            .filter(|s| !s.is_empty())
            .or(selection.activation_path);

        let raw = match raw {
            Some(r) => r,
            None => {
                let path_env = self.get_env().get("PATH").cloned().unwrap_or_default();
                if let Some(p) = self.host.which("dsh", &path_env) {
                    p.to_string_lossy().into_owned()
                } else if let Ok(p) = self.tool("dsh") {
                    p
                } else {
                    let npm = self.tool("npm")?;
                    let prefix = self
                        .run_capture(
                            &npm,
                            &["prefix".into(), "-g".into()],
                            None,
                            Duration::from_secs(30),
                            None,
                        )
                        .map_err(|e| e.into_message())?;
                    PathBuf::from(prefix.trim())
                        .join("bin/dsh")
                        .to_string_lossy()
                        .into_owned()
                }
            }
        };

        let path = expand_tilde(Path::new(&raw));
        if !path.is_absolute() {
            return Err(t(
                "core_executable 必须是绝对路径。",
                "core_executable 必須是絕對路徑。",
                "core_executable must be an absolute path.",
            )
            .into());
        }
        Ok(path)
    }

    pub fn core_at(&self, entry: &Path) -> Result<CoreMeta, String> {
        let resolved = fs::canonicalize(entry).map_err(|_| {
            t(
                "dsh 入口未指向有效的 DeepSeek Harness 安装。",
                "dsh 入口未指向有效的 DeepSeek Harness 安裝。",
                "dsh entry does not point to a valid DeepSeek Harness installation.",
            )
            .to_string()
        })?;
        for root in resolved.ancestors().skip(1).take(5) {
            let pkg = root.join("package.json");
            if pkg.exists() {
                let data: Value = read_json(&pkg)?;
                if data.get("name").and_then(Value::as_str) == Some(CORE) {
                    let ver = data.get("version").and_then(Value::as_str).ok_or_else(|| {
                        t(
                            "内核 package.json 缺少 version 字段。",
                            "核心 package.json 缺少 version 欄位。",
                            "Kernel package.json is missing the version field.",
                        )
                        .to_string()
                    })?;
                    return Ok(CoreMeta {
                        version: exact_version(ver)?,
                        entry: resolved.to_string_lossy().into_owned(),
                        root: root.to_string_lossy().into_owned(),
                    });
                }
            }
        }
        Err(t(
            "dsh 入口未指向有效的 DeepSeek Harness 安装。",
            "dsh 入口未指向有效的 DeepSeek Harness 安裝。",
            "dsh entry does not point to a valid DeepSeek Harness installation.",
        )
        .into())
    }

    pub fn current_core(&self) -> Result<CoreMeta, String> {
        let entry = self.activation_path()?;
        self.core_at(&entry)
    }

    pub fn profile_path(&self, name: &str) -> Result<PathBuf, String> {
        profile_name(name)?;
        let parent = self.dsh_home.join("profiles");
        let path = parent.join(name);
        if fs::symlink_metadata(&path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
            || resolve_path(&path).parent() != Some(resolve_path(&parent).as_path())
        {
            return Err(t(
                "不接受指向其他目录的 profile。",
                "不接受指向其他目錄的 profile。",
                "Refusing profile pointing outside the profiles directory.",
            )
            .into());
        }
        Ok(path)
    }

    pub fn safe_running(&self) -> bool {
        let Ok(record) = read_json::<SafeProcessRecord>(&self.state.join("safe-process.json")) else {
            return false;
        };
        if record.identity.is_empty() {
            return false;
        }
        self.host.process_identity(record.pid).as_deref() == Some(record.identity.as_str())
    }

    pub fn inventory(&self) -> Inventory {
        let mut result = Inventory {
            core: None,
            core_error: None,
            cores: Vec::new(),
            profiles: Vec::new(),
            normal_running: self.host.listening(self.port),
            safe_running: self.safe_running(),
            safe_port: self.safe_port,
            dsh_home: self.dsh_home.to_string_lossy().into_owned(),
            log_tail: redact(&last_chars(&read_log(&self.log), 2400)),
        };

        match self.current_core() {
            Ok(core) => {
                result.cores.push(CoreEntry {
                    version: core.version.clone(),
                    entry: core.entry.clone(),
                    root: core.root.clone(),
                    current: true,
                    uninstall_kind: None,
                    uninstall_path: None,
                    can_uninstall: false,
                    uninstall_reason: String::new(),
                });
                result.core = Some(core);
            }
            Err(err) => {
                result.core_error = Some(err);
            }
        }

        let mut candidate_entries: Vec<PathBuf> = Vec::new();
        if let Ok(selection) = read_json_or_default::<SelectionRecord>(&self.state.join("selection.json")) {
            if let Some(old) = selection.original_entry {
                if !old.is_empty() {
                    candidate_entries.push(PathBuf::from(old));
                }
            }
        }
        let kernels_dir = self.state.join("kernels");
        if let Ok(entries) = fs::read_dir(&kernels_dir) {
            let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            dirs.sort();
            for dir in dirs {
                let ready_path = dir.join("ready.json");
                if ready_path.is_file() {
                    if let Ok(ready) = read_json::<ReadyRecord>(&ready_path) {
                        candidate_entries.push(PathBuf::from(ready.entry));
                    }
                }
            }
        }

        for entry in candidate_entries {
            if let Ok(core) = self.core_at(&entry) {
                if !result.cores.iter().any(|c| c.entry == core.entry) {
                    result.cores.push(CoreEntry {
                        version: core.version,
                        entry: core.entry,
                        root: core.root,
                        current: false,
                        uninstall_kind: None,
                        uninstall_path: None,
                        can_uninstall: false,
                        uninstall_reason: String::new(),
                    });
                }
            }
        }

        for core in &mut result.cores {
            let meta = CoreMeta {
                version: core.version.clone(),
                entry: core.entry.clone(),
                root: core.root.clone(),
            };
            match self.core_removal_target(&meta) {
                Ok((kind, directory)) => {
                    core.uninstall_kind = Some(kind);
                    core.uninstall_path = Some(directory.to_string_lossy().into_owned());
                    core.can_uninstall = !core.current;
                    core.uninstall_reason = if core.current {
                        t(
                            "请先切换到其他内核，再卸载当前版本。",
                            "請先切換至其他核心，再解除安裝目前版本。",
                            "Switch to another kernel before uninstalling the active version.",
                        )
                        .into()
                    } else {
                        String::new()
                    };
                }
                Err(err) => {
                    core.can_uninstall = false;
                    core.uninstall_reason = if core.current {
                        t(
                            "请先切换到其他内核，再卸载当前版本。",
                            "請先切換至其他核心，再解除安裝目前版本。",
                            "Switch to another kernel before uninstalling the active version.",
                        )
                        .into()
                    } else {
                        err
                    };
                }
            }
        }

        let profiles_dir = self.dsh_home.join("profiles");
        if let Ok(entries) = fs::read_dir(&profiles_dir) {
            let mut pkg_paths: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path().join("package.json"))
                .filter(|p| p.is_file())
                .collect();
            pkg_paths.sort();

            for pkg_path in pkg_paths {
                let profile_dir = pkg_path.parent().expect("profile dir");
                let name = profile_dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_string();
                let mut profile = ProfileEntry {
                    name: name.clone(),
                    plugins: Vec::new(),
                    error: None,
                };
                let load_res: Result<(), String> = (|| {
                    self.profile_path(&name)?;
                    let data: Value = read_json(&pkg_path)?;
                    let bundles: Vec<String> = data
                        .get("dsh")
                        .and_then(|d| d.get("profile"))
                        .and_then(|p| p.get("bundles"))
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                    let deps = data
                        .get("dependencies")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();

                    let mut seen = HashSet::new();
                    let mut ordered_names = Vec::new();
                    for k in deps.keys() {
                        if seen.insert(k.clone()) {
                            ordered_names.push(k.clone());
                        }
                    }
                    for k in &bundles {
                        if seen.insert(k.clone()) {
                            ordered_names.push(k.clone());
                        }
                    }

                    for plugin_name in ordered_names {
                        package_name(&plugin_name)?;
                        if plugin_name.starts_with("@deepseek-ai/dsh-") {
                            continue;
                        }
                        let mut installed_ver = None;
                        let mut peers = BTreeMap::new();
                        let mod_pkg = profile_dir
                            .join("node_modules")
                            .join(&plugin_name)
                            .join("package.json");
                        if let Ok(pkg_data) = read_json::<Value>(&mod_pkg) {
                            installed_ver = pkg_data
                                .get("version")
                                .and_then(Value::as_str)
                                .map(str::to_string);
                            if let Some(peer_obj) =
                                pkg_data.get("peerDependencies").and_then(Value::as_object)
                            {
                                for (pk, pv) in peer_obj {
                                    if pk == CORE || pk.starts_with("@deepseek-ai/dsh-") {
                                        if let Some(pv_str) = pv.as_str() {
                                            peers.insert(pk.clone(), pv_str.to_string());
                                        }
                                    }
                                }
                            }
                        }
                        let spec = deps
                            .get(&plugin_name)
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let local = spec.starts_with("link:")
                            || spec.starts_with("file:")
                            || spec.starts_with("workspace:");
                        profile.plugins.push(PluginEntry {
                            name: plugin_name.clone(),
                            spec,
                            version: installed_ver,
                            enabled: bundles.iter().any(|b| b == &plugin_name),
                            peers,
                            local,
                        });
                    }
                    Ok(())
                })();
                if let Err(err) = load_res {
                    profile.error = Some(err);
                }
                result.profiles.push(profile);
            }
        }

        result
    }

    pub fn registry_view(&self, spec: &str, fields: &[&str]) -> Result<Value, String> {
        let npm = self.tool("npm")?;
        let mut args = vec!["view".to_string(), spec.to_string()];
        for field in fields {
            args.push((*field).to_string());
        }
        args.extend([
            "--json".into(),
            "--prefer-online".into(),
            "--prefer-offline=false".into(),
            "--fetch-retries=1".into(),
            "--fetch-timeout=15000".into(),
        ]);
        let raw = self
            .run_capture(&npm, &args, None, Duration::from_secs(45), None)
            .map_err(|err| match err {
                RunError::Timeout(_) => t(
                    "版本查询超时，请检查网络和 npm registry 后重试。",
                    "版本查詢逾時，請檢查網路與 npm registry 後重試。",
                    "Version lookup timed out; check your network and npm registry and retry.",
                )
                .into(),
                RunError::Failed(msg) => msg,
            })?;
        serde_json::from_str(&raw).map_err(|_| {
            t(
                "npm 未返回有效的版本信息，请检查包名和 registry 配置。",
                "npm 未傳回有效的版本資訊，請檢查套件名稱與 registry 設定。",
                "npm did not return valid version metadata; check the package name and registry config.",
            )
            .into()
        })
    }

    pub fn versions(&self, name: &str) -> Result<VersionsResult, String> {
        let name = package_name(name)?;
        let data = self.registry_view(&name, &["versions", "dist-tags"])?;
        let (raw_versions, tags_val) = if let Some(obj) = data.as_object() {
            (
                obj.get("versions").cloned().unwrap_or(Value::Null),
                obj.get("dist-tags").cloned().unwrap_or(Value::Null),
            )
        } else {
            (data.clone(), Value::Null)
        };

        let list: Vec<Value> = match raw_versions {
            Value::String(s) => vec![Value::String(s)],
            Value::Array(arr) => arr,
            _ => {
                return Err(t(
                    "npm 返回的版本列表格式无效，请重试。",
                    "npm 傳回的版本清單格式無效，請重試。",
                    "npm returned an invalid version list format; please retry.",
                )
                .into());
            }
        };

        let mut seen = HashSet::new();
        let mut versions = Vec::new();
        for item in list.into_iter().rev() {
            if let Some(ver) = item.as_str() {
                if exact_version(ver).is_ok() && seen.insert(ver.to_string()) {
                    versions.push(ver.to_string());
                }
            }
        }
        if versions.is_empty() {
            return Err(t(
                "此包没有可用的已发布版本，请检查包名和 npm registry 配置。",
                "此套件沒有可用的已發佈版本，請檢查套件名稱與 npm registry 設定。",
                "No published versions available for this package; check the package name and npm registry.",
            )
            .into());
        }

        let mut tags = BTreeMap::new();
        if let Some(obj) = tags_val.as_object() {
            for (k, v) in obj {
                if let Some(vs) = v.as_str() {
                    tags.insert(k.clone(), vs.to_string());
                }
            }
        }

        Ok(VersionsResult {
            package: name,
            versions,
            tags,
        })
    }

    fn peer_rows(
        peers: &BTreeMap<String, String>,
        version: Option<&str>,
        meta: Option<&Map<String, Value>>,
    ) -> Vec<RangeRow> {
        peers
            .iter()
            .map(|(name, range)| {
                let is_dsh = name == CORE || name.startswith_dsh();
                let optional = meta
                    .and_then(|m| m.get(name))
                    .and_then(|v| v.get("optional"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                RangeRow {
                    name: name.clone(),
                    range: range.clone(),
                    version: if is_dsh {
                        version.map(str::to_string)
                    } else {
                        None
                    },
                    kind: if is_dsh {
                        RangeKind::Dsh
                    } else {
                        RangeKind::Other
                    },
                    optional,
                    status: RangeStatus::Unknown,
                    reason: None,
                }
            })
            .collect()
    }

    pub fn version_info(&self, name: &str, version: &str) -> Result<VersionInfo, String> {
        let name = package_name(name)?;
        let version = exact_version(version)?;
        let data = self.registry_view(&format!("{name}@{version}"), &[])?;
        let Some(obj) = data.as_object() else {
            return Err(t(
                "npm 返回的包或版本与所选版本不符，请重新获取。",
                "npm 傳回的套件或版本與所選版本不符，請重新取得。",
                "npm returned a package or version that does not match the selection; fetch again.",
            )
            .into());
        };
        if obj.get("name").and_then(Value::as_str) != Some(name.as_str())
            || obj.get("version").and_then(Value::as_str) != Some(version.as_str())
        {
            return Err(t(
                "npm 返回的包或版本与所选版本不符，请重新获取。",
                "npm 傳回的套件或版本與所選版本不符，請重新取得。",
                "npm returned a package or version that does not match the selection; fetch again.",
            )
            .into());
        }

        let state = self.inventory();
        let current_core = state.core.as_ref().map(|c| c.version.clone());
        let target_core = if name == CORE {
            Some(version.clone())
        } else {
            current_core.clone()
        };

        let node_version = self.tool("node").ok().and_then(|node| {
            self.run_capture(
                &node,
                &["--version".into()],
                None,
                Duration::from_secs(10),
                None,
            )
            .ok()
            .map(|s| s.trim().trim_start_matches('v').to_string())
            .filter(|s| !s.is_empty())
        });

        let mut peers = BTreeMap::new();
        if let Some(peer_obj) = obj.get("peerDependencies").and_then(Value::as_object) {
            for (k, v) in peer_obj {
                let range_str = match v.as_str() {
                    Some(s) => s.to_string(),
                    None => v.to_string(),
                };
                peers.insert(k.clone(), range_str);
            }
        }
        let peer_meta = obj.get("peerDependenciesMeta").and_then(Value::as_object);
        let mut checks = Self::peer_rows(&peers, target_core.as_deref(), peer_meta);

        let mut engine_rows = Vec::new();
        if let Some(engines_obj) = obj.get("engines").and_then(Value::as_object) {
            for (k, v) in engines_obj {
                let range_str = match v.as_str() {
                    Some(s) => s.to_string(),
                    None => v.to_string(),
                };
                engine_rows.push(RangeRow {
                    name: k.clone(),
                    range: range_str,
                    version: if k == "node" {
                        node_version.clone()
                    } else {
                        None
                    },
                    kind: RangeKind::Engine,
                    optional: false,
                    status: RangeStatus::Unknown,
                    reason: None,
                });
            }
        }

        let mut installed_plugins = Vec::new();
        if name == CORE {
            for profile in &state.profiles {
                for plugin in &profile.plugins {
                    let mut rows = Self::peer_rows(&plugin.peers, target_core.as_deref(), None);
                    check_ranges(&mut rows);
                    let core_status = compatibility(&rows);
                    installed_plugins.push(InstalledPluginCheck {
                        profile: profile.name.clone(),
                        name: plugin.name.clone(),
                        version: plugin.version.clone(),
                        enabled: plugin.enabled,
                        checks: rows,
                        core_status,
                    });
                }
            }
        }

        for row in &mut checks {
            if row.kind == RangeKind::Dsh {
                check_ranges(std::slice::from_mut(row));
            }
        }
        for row in &mut engine_rows {
            if row.name == "node" {
                check_ranges(std::slice::from_mut(row));
            }
        }

        let core_status = compatibility(&checks);
        let profile_errors = state
            .profiles
            .iter()
            .filter_map(|p| {
                p.error.as_ref().map(|e| ProfileError {
                    profile: p.name.clone(),
                    error: e.clone(),
                })
            })
            .collect();

        let is_bundle = has_dsh_bundle(&data);
        let tui_compat = if name == CORE {
            self.tui_compat_for(&version)
        } else {
            None
        };

        Ok(VersionInfo {
            package: name,
            version,
            description: obj
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            current_core,
            target_core,
            node_version,
            checks,
            engines: engine_rows,
            core_status,
            installed_plugins,
            profile_errors,
            is_bundle,
            deprecated: obj
                .get("deprecated")
                .and_then(Value::as_str)
                .map(str::to_string),
            tui_compat,
        })
    }

    pub fn stop_normal(&self) -> Result<(), String> {
        if let Some(ref unit) = self.config.journal_unit {
            systemd_unit_name(unit)?;
            self.run_streaming(
                "systemctl",
                &["--user".into(), "stop".into(), unit.clone()],
                None,
                Duration::from_secs(120),
            )
            .map_err(|e| e.into_message())?;
        } else if self.host.listening(self.port) {
            let launcher = self
                .config
                .launcher
                .as_deref()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    t(
                        "后端正在运行且未配置停止方式。请先停止后端，再执行版本操作。",
                        "後端正在執行且未設定停止方式。請先停止後端，再執行版本操作。",
                        "Backend is running with no stop method configured. Stop it manually before modifying versions.",
                    )
                    .to_string()
                })?;
            let launcher_path = {
                let expanded = expand_tilde(Path::new(launcher));
                if expanded.is_absolute() {
                    expanded
                } else {
                    self.home.join(expanded)
                }
            };
            self.run_streaming(
                "bash",
                &[launcher_path.to_string_lossy().into_owned(), "stop".into()],
                None,
                Duration::from_secs(90),
            )
            .map_err(|e| e.into_message())?;
        }

        if self.host.listening(self.port) {
            for _ in 0..30 {
                if !self.host.listening(self.port) {
                    break;
                }
                self.host.sleep(Duration::from_millis(200));
            }
        }
        if self.host.listening(self.port) {
            return Err(t(
                "后端端口仍被占用，未修改安装。请先停止该进程。",
                "後端連接埠仍被佔用，未修改安裝。請先停止該處理程序。",
                "Backend port is still occupied; installation unchanged. Stop that process first.",
            )
            .into());
        }
        Ok(())
    }

    pub fn stop_safe(&self) -> Result<(), String> {
        if self.safe_running() {
            let record: SafeProcessRecord = read_json(&self.state.join("safe-process.json"))?;
            let pid = record.pid;
            self.host.stop_process_group(pid, &|| self.safe_running())?;
        }
        let _ = fs::remove_file(self.state.join("safe-process.json"));
        for _ in 0..30 {
            if !self.host.listening(self.safe_port) {
                break;
            }
            self.host.sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    pub fn open_safe(&self) -> Result<OpenResult, String> {
        let core = self.current_core()?;
        if self.safe_running() {
            let record: SafeProcessRecord = read_json(&self.state.join("safe-process.json"))?;
            let log_text = read_log(Path::new(&record.log));
            for url in self.host.candidate_urls(&log_text, self.safe_port) {
                if self.host.authenticate(&url).is_ok() {
                    return Ok(OpenResult {
                        url,
                        version: record.version,
                        mode: "safe".into(),
                        started: false,
                    });
                }
            }
            return Err(t(
                "安全模式正在启动或已失去响应，请先停止安全模式再重试。",
                "安全模式正在啟動或已失去回應，請先停止安全模式再重試。",
                "Safe mode is starting or unresponsive; stop safe mode and retry.",
            )
            .into());
        }

        if self.host.listening(self.safe_port) {
            return Err(t(
                "安全模式端口已被其他服务占用，未接管该进程。",
                "安全模式連接埠已被其他服務佔用，未接管該處理程序。",
                "Safe-mode port is occupied by another service; refusing to take over.",
            )
            .into());
        }

        let runs = self.state.join("safe-runs");
        ensure_private_dir(&runs)?;
        let clean = build_temp_dir("session-", &runs)?;
        let profile = clean.join("profiles/web");
        atomic_json(
            &profile.join("package.json"),
            &json!({
                "name": "dsh-safe-web",
                "private": true,
                "dependencies": {},
                "dsh": {
                    "profile": {
                        "bundles": OFFICIAL,
                        "patchReload": "startup"
                    }
                }
            }),
        )?;

        let mut env = self.get_env();
        env.remove("NODE_OPTIONS");
        env.remove("NODE_PATH");
        env.insert("DSH_HOME".into(), clean.to_string_lossy().into_owned());
        env.insert("DSH_HOST".into(), "127.0.0.1".into());
        env.insert("DSH_PORT".into(), self.safe_port.to_string());

        let log = clean.join("backend.log");
        let node = self.tool("node")?;
        let port_str = self.safe_port.to_string();
        let mut child = self.host.spawn_detached(
            &node,
            &[
                core.entry.clone(),
                "web".into(),
                "--no-open".into(),
                "--host".into(),
                "127.0.0.1".into(),
                "--port".into(),
                port_str,
            ],
            Some(&clean),
            &env,
            &log,
        )?;

        let Some(identity) = self.host.process_identity(child.pid()) else {
            child.terminate();
            return Err(t(
                "无法记录安全模式进程身份。",
                "無法記錄安全模式處理程序身分。",
                "Failed to record safe-mode process identity.",
            )
            .into());
        };

        atomic_json(
            &self.state.join("safe-process.json"),
            &SafeProcessRecord {
                pid: child.pid(),
                identity,
                log: log.to_string_lossy().into_owned(),
                home: clean.to_string_lossy().into_owned(),
                version: core.version.clone(),
            },
        )?;

        for _ in 0..45 {
            if child.try_wait_exited().unwrap_or(true) {
                let tail = redact(&last_chars(&read_log(&log), 2200));
                let _ = self.stop_safe();
                return Err(tf!(
                    "安全模式启动失败：{tail}",
                    "安全模式啟動失敗：{tail}",
                    "Safe mode failed to start: {tail}"
                ));
            }
            let log_text = read_log(&log);
            for url in self.host.candidate_urls(&log_text, self.safe_port) {
                if self.host.authenticate(&url).is_ok() {
                    return Ok(OpenResult {
                        url,
                        version: core.version,
                        mode: "safe".into(),
                        started: true,
                    });
                }
            }
            self.host.sleep(Duration::from_secs(1));
        }

        let _ = self.stop_safe();
        Err(t(
            "安全模式启动超时。可在版本管理中切换内核。",
            "安全模式啟動逾時。可在版本管理中切換核心。",
            "Safe mode timed out while starting. You can switch kernels in Kernel Versions.",
        )
        .into())
    }

    pub fn open_normal(&self) -> Result<OpenResult, String> {
        let core = self.current_core()?;
        let env = self.get_env();
        let resolved = self.host.resolve_normal(
            &self.home,
            &self.dsh_home,
            self.port,
            self.config.log_glob.as_deref(),
            self.config.journal_unit.as_deref(),
            self.config.launcher.as_deref(),
            &env,
        )?;
        Ok(OpenResult {
            url: resolved.url,
            version: core.version,
            mode: "normal".into(),
            started: resolved.started,
        })
    }

    pub fn activate(&self, core: &CoreMeta) -> Result<ActionMessage, String> {
        let path = self.activation_path()?;
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if !meta.file_type().is_symlink() {
                return Err(t(
                    "dsh 入口是自定义普通文件，未覆盖。请把 core_executable 配置为可管理的符号链接。",
                    "dsh 入口是自訂一般檔案，未覆寫。請將 core_executable 設為可管理的符號連結。",
                    "dsh entry is a custom regular file; refusing to overwrite. Configure core_executable as a managed symlink.",
                )
                .into());
            }
        }
        let mut selection: SelectionRecord =
            read_json_or_default(&self.state.join("selection.json")).unwrap_or_default();
        if selection
            .original_entry
            .as_deref()
            .unwrap_or("")
            .is_empty()
        {
            if let Ok(current) = self.current_core() {
                selection.original_entry = Some(current.entry);
            }
        }

        self.stop_normal()?;
        self.stop_safe()?;

        let parent = path.parent().ok_or_else(|| {
            t(
                "core_executable 缺少父目录。",
                "core_executable 缺少父目錄。",
                "core_executable has no parent directory.",
            )
            .to_string()
        })?;
        fs::create_dir_all(parent).map_err(|e| {
            tf!(
                "无法创建入口目录：{e}",
                "無法建立入口目錄：{e}",
                "Failed to create entry directory: {e}"
            )
        })?;
        let temporary = path.with_file_name(format!(".dsh-switch-{}", uuid::Uuid::new_v4().simple()));
        let replace_res = (|| -> Result<(), String> {
            symlink(&core.entry, &temporary).map_err(|e| {
                tf!(
                    "创建临时符号链接失败：{e}",
                    "建立暫時符號連結失敗：{e}",
                    "Failed to create temporary symlink: {e}"
                )
            })?;
            fs::rename(&temporary, &path).map_err(|e| {
                tf!(
                    "替换 dsh 入口失败：{e}",
                    "替換 dsh 入口失敗：{e}",
                    "Failed to replace dsh entry: {e}"
                )
            })?;
            Ok(())
        })();
        let _ = fs::remove_file(&temporary);
        replace_res?;

        selection.activation_path = Some(path.to_string_lossy().into_owned());
        selection.version = Some(core.version.clone());
        atomic_json(&self.state.join("selection.json"), &selection)?;

        Ok(ActionMessage {
            message: tf!(
                "已切换至 {}。后端保持停止，可选择普通或安全模式启动。",
                "已切換至 {}。後端保持停止，可選擇一般或安全模式啟動。",
                "Switched to {}. Backend remains stopped; choose normal or safe mode to start.",
                core.version
            ),
        })
    }

    pub fn run_core_npm(&self, command: &[String], cwd: Option<&Path>) -> Result<(), String> {
        let mut with_online = command.to_vec();
        with_online.extend([
            "--prefer-online".to_string(),
            "--prefer-offline=false".to_string(),
        ]);
        let Some((cmd, base_args)) = with_online.split_first() else {
            return Err(t("缺少 npm 命令。", "缺少 npm 命令。", "Missing npm command.").into());
        };
        let first_err = match self.run_streaming(cmd, base_args, cwd, Duration::from_secs(900)) {
            Ok(()) => return Ok(()),
            Err(err) => err.into_message(),
        };
        if !etarget_regex().is_match(&first_err) {
            return Err(first_err);
        }

        let cache = build_temp_dir("dsh-npm-refresh-", &std::env::temp_dir())?;
        let _cache_guard = TempDirGuard::new(cache.clone());
        let mut retry_args = base_args.to_vec();
        retry_args.extend(["--cache".to_string(), cache.to_string_lossy().into_owned()]);
        match self.run_streaming(cmd, &retry_args, cwd, Duration::from_secs(900)) {
            Ok(()) => Ok(()),
            Err(err) => {
                let msg = err.into_message();
                if !etarget_regex().is_match(&msg) {
                    return Err(msg);
                }
                let missing = missing_version_regex()
                    .captures(&msg)
                    .and_then(|c| c.get(1))
                    .map(|m| m.as_str())
                    .unwrap_or_else(|| {
                        t("所需的包版本", "所需的套件版本", "the required package version")
                    });
                Err(tf!(
                    "内核下载失败：刷新元数据并使用独立缓存重试后，当前 npm 源仍找不到 {missing}。可能是源尚未同步，或该版本依赖发布不完整。请稍后重试或选择其他版本；当前内核和插件未改变。详细信息见操作日志。",
                    "核心下載失敗：重新整理中繼資料並使用獨立快取重試後，目前 npm 來源仍找不到 {missing}。可能是來源尚未同步，或該版本相依發佈不完整。請稍後重試或選擇其他版本；目前核心與外掛未變更。詳細資訊見操作日誌。",
                    "Kernel download failed: after refreshing metadata and retrying with an isolated cache, the npm registry still cannot find {missing}. The registry may be syncing or this release is incomplete. Retry later or pick another version; the active kernel and plugins are unchanged. See logs for details."
                ))
            }
        }
    }

    fn walk_package_manifests(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                Self::walk_package_manifests(&path, out);
            } else if path.file_name().and_then(|n| n.to_str()) == Some("package.json") {
                out.push(path);
            }
        }
    }

    fn set_manifest_dependency(manifest: &mut Value, name: &str, spec: &str) {
        if !manifest.is_object() {
            *manifest = Value::Object(Map::new());
        }
        let obj = manifest.as_object_mut().expect("object");
        let deps = obj
            .entry("dependencies")
            .or_insert_with(|| Value::Object(Map::new()));
        if !deps.is_object() {
            *deps = Value::Object(Map::new());
        }
        deps.as_object_mut()
            .expect("object")
            .insert(name.to_string(), Value::String(spec.to_string()));
    }

    pub fn normalize_core(&self, stage: &Path, version: &str) -> Result<(), String> {
        let mut manifest: Value = read_json(&stage.join("package.json"))?;
        let mut pins = Map::new();
        pins.insert(CORE.into(), Value::String(version.to_string()));
        let mut exact_peers: HashMap<String, HashSet<String>> = HashMap::new();
        let mut peer_ranges: HashMap<String, HashSet<String>> = HashMap::new();
        let modules = stage.join("node_modules");

        let mut manifests = Vec::new();
        Self::walk_package_manifests(&modules, &mut manifests);
        for path in &manifests {
            let Ok(data) = read_json::<Value>(path) else {
                continue;
            };
            let name = data.get("name").and_then(Value::as_str).unwrap_or("");
            if name.starts_with("@deepseek-ai/dsh-") {
                pins.insert(name.to_string(), Value::String(version.to_string()));
            }
            if name == CORE || name.starts_with("@deepseek-ai/dsh-") {
                for section in ["dependencies", "peerDependencies", "optionalDependencies"] {
                    if let Some(obj) = data.get(section).and_then(Value::as_object) {
                        for dep in obj.keys() {
                            if dep.starts_with("@deepseek-ai/dsh-") {
                                pins.insert(dep.clone(), Value::String(version.to_string()));
                            }
                        }
                    }
                }
                let meta = data.get("peerDependenciesMeta").and_then(Value::as_object);
                if let Some(peers) = data.get("peerDependencies").and_then(Value::as_object) {
                    for (peer, spec_val) in peers {
                        if peer.starts_with("@deepseek-ai/") {
                            if let Some(spec) = spec_val.as_str() {
                                if exact_version(spec).is_ok() {
                                    exact_peers
                                        .entry(peer.clone())
                                        .or_default()
                                        .insert(spec.to_string());
                                }
                                let optional = meta
                                    .and_then(|m| m.get(peer))
                                    .and_then(|v| v.get("optional"))
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                if !optional {
                                    peer_ranges
                                        .entry(peer.clone())
                                        .or_default()
                                        .insert(spec.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }

        for (name, values) in exact_peers {
            if pins.contains_key(&name) {
                continue;
            }
            if values.len() != 1 {
                return Err(tf!(
                    "内核依赖对 {name} 有冲突的版本要求，未切换当前内核。",
                    "核心相依對 {name} 有衝突的版本要求，未切換目前核心。",
                    "Conflicting kernel dependency requirements for {name}; active kernel unchanged."
                ));
            }
            if let Some(only) = values.into_iter().next() {
                pins.insert(name, Value::String(only));
            }
        }

        for (name, values) in peer_ranges {
            if modules.join(&name).is_dir() {
                continue;
            }
            if name == CORE || name.starts_with("@deepseek-ai/dsh-") {
                Self::set_manifest_dependency(&mut manifest, &name, version);
            } else if values.len() == 1 {
                let only = values.into_iter().next().expect("single range");
                Self::set_manifest_dependency(&mut manifest, &name, &only);
            } else {
                return Err(tf!(
                    "内核依赖对 {name} 有冲突的版本要求，未切换当前内核。",
                    "核心相依對 {name} 有衝突的版本要求，未切換目前核心。",
                    "Conflicting kernel dependency requirements for {name}; active kernel unchanged."
                ));
            }
        }

        if let Some(obj) = manifest.as_object_mut() {
            obj.insert("overrides".into(), Value::Object(pins));
        }
        atomic_json(&stage.join("package.json"), &manifest)?;

        let npm = self.tool("npm")?;
        let stage_str = stage.to_string_lossy().into_owned();
        let common = [
            "--prefix".to_string(),
            stage_str.clone(),
            "--legacy-peer-deps".to_string(),
            "--no-audit".to_string(),
            "--no-fund".to_string(),
        ];
        let mut install_cmd = vec![npm.clone(), "install".into()];
        install_cmd.extend(common.iter().cloned());
        self.run_core_npm(&install_cmd, None)?;

        let mut dedupe_cmd = vec![npm.clone(), "dedupe".into()];
        dedupe_cmd.extend(common);
        self.run_core_npm(&dedupe_cmd, None)?;

        // npm >= 11 blocks install scripts unless approved; best-effort so
        // older npm without the subcommand never blocks the switch.
        let approve = self.run_streaming(
            &npm,
            &[
                "install-scripts".into(),
                "approve".into(),
                "--all".into(),
                "--prefix".into(),
                stage_str.clone(),
            ],
            None,
            Duration::from_secs(120),
        );
        if approve.is_ok() {
            let _ = self.run_streaming(
                &npm,
                &["rebuild".into(), "--prefix".into(), stage_str],
                None,
                Duration::from_secs(600),
            );
        }

        let mut post_manifests = Vec::new();
        Self::walk_package_manifests(&modules, &mut post_manifests);
        for path in post_manifests {
            let Ok(data) = read_json::<Value>(&path) else {
                continue;
            };
            let name = data.get("name").and_then(Value::as_str).unwrap_or("");
            if name.starts_with("@deepseek-ai/dsh-")
                && data.get("version").and_then(Value::as_str) != Some(version)
            {
                return Err(t(
                    "内核内部版本未能统一，未切换当前内核。",
                    "核心內部版本未能統一，未切換目前核心。",
                    "Failed to align internal kernel package versions; active kernel unchanged.",
                )
                .into());
            }
        }
        Ok(())
    }

    pub fn probe_core(&self, entry: &Path, directory: &Path) -> Result<(), String> {
        let clean = build_temp_dir(".probe-", directory)?;
        atomic_json(
            &clean.join("profiles/web/package.json"),
            &json!({
                "name": "dsh-core-probe",
                "private": true,
                "dependencies": {},
                "dsh": {
                    "profile": {
                        "bundles": OFFICIAL,
                        "patchReload": "startup"
                    }
                }
            }),
        )?;

        let port = {
            let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| {
                tf!(
                    "无法分配验证端口：{e}",
                    "無法分配驗證連接埠：{e}",
                    "Failed to allocate verification port: {e}"
                )
            })?;
            listener
                .local_addr()
                .map_err(|e| {
                    tf!(
                        "无法获取验证端口：{e}",
                        "無法取得驗證連接埠：{e}",
                        "Failed to determine verification port: {e}"
                    )
                })?
                .port()
        };

        let mut env = self.get_env();
        env.remove("NODE_OPTIONS");
        env.remove("NODE_PATH");
        env.insert("DSH_HOME".into(), clean.to_string_lossy().into_owned());
        env.insert("DSH_HOST".into(), "127.0.0.1".into());
        env.insert("DSH_PORT".into(), port.to_string());

        let log = clean.join("probe.log");
        let node = self.tool("node")?;
        let child = self.host.spawn_detached(
            &node,
            &[
                entry.to_string_lossy().into_owned(),
                "web".into(),
                "--no-open".into(),
                "--host".into(),
                "127.0.0.1".into(),
                "--port".into(),
                port.to_string(),
            ],
            Some(&clean),
            &env,
            &log,
        )?;

        let mut guard = ProbeGuard {
            child: Some(child),
            clean_dir: clean,
        };

        let deadline = Instant::now() + Duration::from_secs(90);
        while Instant::now() < deadline {
            if let Some(ref mut c) = guard.child {
                if c.try_wait_exited().unwrap_or(true) {
                    break;
                }
            }
            let text = read_log(&log);
            for url in self.host.candidate_urls(&text, port) {
                if self.host.authenticate(&url).is_ok() {
                    return Ok(());
                }
            }
            self.host.sleep(Duration::from_secs(1));
        }

        let tail = redact(&last_chars(&read_log(&log), 2400));
        Err(tf!(
            "候选内核启动验证失败，未切换当前版本：{tail}",
            "候選核心啟動驗證失敗，未切換目前版本：{tail}",
            "Candidate kernel startup probe failed; active version unchanged: {tail}"
        ))
    }

    pub fn install_core(&self, version: &str) -> Result<ActionMessage, String> {
        let version = exact_version(version)?;
        let kernels = self.state.join("kernels");
        ensure_private_dir(&kernels)?;
        let stage = build_temp_dir(".install-", &kernels)?;
        let mut stage_guard = TempDirGuard::new(stage.clone());

        atomic_json(
            &stage.join("package.json"),
            &json!({
                "name": "dsh-shell-runtime",
                "private": true,
                "dependencies": { (CORE): &version }
            }),
        )?;

        let npm = self.tool("npm")?;
        self.run_core_npm(
            &[
                npm,
                "install".into(),
                "--prefix".into(),
                stage.to_string_lossy().into_owned(),
                "--legacy-peer-deps".into(),
                "--no-audit".into(),
                "--no-fund".into(),
            ],
            None,
        )?;
        self.normalize_core(&stage, &version)?;

        let entry = stage.join("node_modules/@deepseek-ai/dsh/lib/bin.js");
        let node = self.tool("node")?;
        let out = self
            .run_capture(
                &node,
                &[entry.to_string_lossy().into_owned(), "--version".into()],
                None,
                Duration::from_secs(30),
                None,
            )
            .map_err(|e| e.into_message())?;
        if out.trim() != version {
            return Err(t(
                "安装后的内核版本校验失败，未切换。",
                "安裝後的核心版本驗證失敗，未切換。",
                "Installed kernel version verification failed; active version unchanged.",
            )
            .into());
        }

        self.probe_core(&entry, &stage)?;

        let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
        let destination = kernels.join(format!("{version}-{suffix}"));
        fs::rename(&stage, &destination).map_err(|e| {
            tf!(
                "保存候选内核目录失败：{e}",
                "儲存候選核心目錄失敗：{e}",
                "Failed to save candidate kernel directory: {e}"
            )
        })?;
        stage_guard.disarm();

        let final_entry = destination.join("node_modules/@deepseek-ai/dsh/lib/bin.js");
        atomic_json(
            &destination.join("ready.json"),
            &ReadyRecord {
                entry: final_entry.to_string_lossy().into_owned(),
                version: version.clone(),
            },
        )?;

        let meta = self.core_at(&final_entry)?;
        self.activate(&meta)
    }

    pub fn switch_core(&self, version: &str, entry: Option<&str>) -> Result<ActionMessage, String> {
        let version = exact_version(version)?;
        for core in self.inventory().cores {
            if core.version == version && entry.map_or(true, |e| e == core.entry) {
                let meta = CoreMeta {
                    version: core.version,
                    entry: core.entry,
                    root: core.root,
                };
                return self.activate(&meta);
            }
        }
        Err(t(
            "本机没有该版本，请先安装。",
            "本機沒有該版本，請先安裝。",
            "That kernel version is not installed locally; install it first.",
        )
        .into())
    }

    pub(crate) fn check_no_redirects(paths: &[PathBuf], err_msg: &str) -> Result<(), String> {
        for path in paths {
            let is_sym = fs::symlink_metadata(path)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false);
            if is_sym || resolve_path(path) != *path {
                return Err(err_msg.to_string());
            }
        }
        Ok(())
    }

    pub fn core_removal_target(&self, core: &CoreMeta) -> Result<(String, PathBuf), String> {
        let root = PathBuf::from(&core.root);
        let entry = PathBuf::from(&core.entry);
        let kernels = self.state.join("kernels");

        let (kind, directory) = if root.starts_with(&kernels) {
            let directory = root
                .ancestors()
                .nth(3)
                .ok_or_else(|| {
                    t(
                        "此内核的安装目录结构不受支持，不能自动卸载。",
                        "此核心的安裝目錄結構不受支援，無法自動解除安裝。",
                        "Unsupported kernel installation layout; cannot uninstall automatically.",
                    )
                    .to_string()
                })?
                .to_path_buf();
            let expected = directory.join("node_modules/@deepseek-ai/dsh");
            let dir_name = directory
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("");
            if directory.parent() != Some(kernels.as_path())
                || root != expected
                || dir_name.starts_with('.')
            {
                return Err(t(
                    "此内核的安装目录结构不受支持，不能自动卸载。",
                    "此核心的安裝目錄結構不受支援，無法自動解除安裝。",
                    "Unsupported kernel installation layout; cannot uninstall automatically.",
                )
                .into());
            }
            let scope_dir = root.parent().expect("scope dir").to_path_buf();
            Self::check_no_redirects(
                &[
                    kernels.clone(),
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
            let ready: ReadyRecord = read_json(&directory.join("ready.json"))?;
            let manifest: Value = read_json(&directory.join("package.json"))?;
            let dep_ver = manifest
                .get("dependencies")
                .and_then(|d| d.get(CORE))
                .and_then(Value::as_str);
            if ready.entry != entry.to_string_lossy()
                || ready.version != core.version
                || manifest.get("name").and_then(Value::as_str) != Some("dsh-shell-runtime")
                || dep_ver != Some(core.version.as_str())
            {
                return Err(t(
                    "安装记录与内核不一致，请刷新后重试。",
                    "安裝記錄與核心不一致，請重新整理後重試。",
                    "Installation record does not match the kernel; refresh and retry.",
                )
                .into());
            }
            ("managed".to_string(), directory)
        } else {
            let selection: SelectionRecord =
                read_json_or_default(&self.state.join("selection.json"))?;
            let original = selection.original_entry.unwrap_or_default();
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
                        "外部安装：仅支持已记录的 npm 全局内核卸载。",
                        "外部安裝：僅支援已記錄的 npm 全域核心解除安裝。",
                        "External install: only recorded global npm kernel installs can be uninstalled.",
                    )
                    .to_string()
                })?
                .to_path_buf();
            if root != prefix.join("lib/node_modules/@deepseek-ai/dsh") {
                return Err(t(
                    "外部安装：仅支持已记录的 npm 全局内核卸载。",
                    "外部安裝：僅支援已記錄的 npm 全域核心解除安裝。",
                    "External install: only recorded global npm kernel installs can be uninstalled.",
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
            let bins = pkg.get("bin").cloned().unwrap_or(Value::Null);
            let valid_bin = match bins {
                Value::String(s) => fs::canonicalize(root.join(s)).ok() == Some(entry.clone()),
                Value::Object(map) if map.len() == 1 => match map.get("dsh").and_then(Value::as_str) {
                    Some(rel) => fs::canonicalize(root.join(rel)).ok() == Some(entry.clone()),
                    None => false,
                },
                _ => false,
            };
            if !valid_bin {
                return Err(t(
                    "npm 内核入口声明异常，不能自动卸载。",
                    "npm 核心入口聲明異常，無法自動解除安裝。",
                    "Unexpected npm kernel bin declaration; cannot uninstall automatically.",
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

    pub fn guard_core_removal(&self, directory: &Path) -> Result<(), String> {
        let resolved_active = resolve_path(&self.activation_path()?);
        if resolved_active.starts_with(directory) {
            return Err(t(
                "不能卸载当前使用的内核，请先切换到其他版本。",
                "無法解除安裝目前使用的核心，請先切換至其他版本。",
                "Cannot uninstall the active kernel; switch to another version first.",
            )
            .into());
        }
        Ok(())
    }

    pub fn uninstall_core(&self, version: &str, entry: &str) -> Result<ActionMessage, String> {
        let version = exact_version(version)?;
        if entry.is_empty() || !Path::new(entry).is_absolute() {
            return Err(t(
                "请选择本机列表中的具体安装。",
                "請選擇本機清單中的具體安裝。",
                "Select a specific installation from the local list.",
            )
            .into());
        }
        let inv = self.inventory();
        let core_entry = inv
            .cores
            .into_iter()
            .find(|c| c.entry == entry && c.version == version)
            .ok_or_else(|| {
                t(
                    "该安装已变化或不在本机列表中，请刷新后重试。",
                    "該安裝已變更或不在本機清單中，請重新整理後重試。",
                    "That installation changed or is no longer in the local list; refresh and retry.",
                )
                .to_string()
            })?;
        if core_entry.current {
            return Err(t(
                "不能卸载当前使用的内核，请先切换到其他版本。",
                "無法解除安裝目前使用的核心，請先切換至其他版本。",
                "Cannot uninstall the active kernel; switch to another version first.",
            )
            .into());
        }
        let core = CoreMeta {
            version: core_entry.version,
            entry: core_entry.entry,
            root: core_entry.root,
        };
        let (kind, directory) = self.core_removal_target(&core)?;
        self.guard_core_removal(&directory)?;

        let mut npm_bin: Option<String> = None;
        let mut prefix_dir: Option<PathBuf> = None;
        let mut link_path: Option<PathBuf> = None;
        let mut saved_link: Option<PathBuf> = None;
        let mut original_link: Option<PathBuf> = None;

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
            let link = prefix.join("bin/dsh");
            if let Ok(meta) = fs::symlink_metadata(&link) {
                if !meta.file_type().is_symlink() {
                    return Err(t(
                        "npm 的 dsh 入口是普通文件，拒绝覆盖；请先检查该入口。",
                        "npm 的 dsh 入口是一般檔案，拒絕覆寫；請先檢查該入口。",
                        "npm's dsh entry is a regular file; refusing to overwrite. Inspect it first.",
                    )
                    .into());
                }
                let raw_target = fs::read_link(&link).map_err(|e| {
                    tf!(
                        "无法读取 npm 入口链接：{e}",
                        "無法讀取 npm 入口連結：{e}",
                        "Failed to read npm bin symlink: {e}"
                    )
                })?;
                original_link = Some(raw_target.clone());
                if !resolve_path(&link).starts_with(&directory) {
                    saved_link = Some(raw_target);
                }
            }
            prefix_dir = Some(prefix);
            link_path = Some(link);
        }

        self.stop_normal()?;
        self.stop_safe()?;
        if self.host.listening(self.safe_port) {
            return Err(t(
                "安全模式端口仍被占用，未删除内核。",
                "安全模式連接埠仍被佔用，未刪除核心。",
                "Safe-mode port is still occupied; kernel was not deleted.",
            )
            .into());
        }

        if self.core_at(Path::new(entry))? != core {
            return Err(t(
                "卸载前安装信息发生变化，请刷新后重试。",
                "解除安裝前安裝資訊發生變更，請重新整理後重試。",
                "Installation metadata changed before uninstall; refresh and retry.",
            )
            .into());
        }
        if self.core_removal_target(&core)? != (kind.clone(), directory.clone()) {
            return Err(t(
                "卸载前安装位置发生变化，请刷新后重试。",
                "解除安裝前安裝位置發生變更，請重新整理後重試。",
                "Installation path changed before uninstall; refresh and retry.",
            )
            .into());
        }
        self.guard_core_removal(&directory)?;

        if let Some(ref link) = link_path {
            let link_meta = fs::symlink_metadata(link).ok();
            let current_link = match &link_meta {
                Some(m) if m.file_type().is_symlink() => fs::read_link(link).ok(),
                _ => None,
            };
            let is_non_symlink = link_meta
                .as_ref()
                .map(|m| !m.file_type().is_symlink())
                .unwrap_or(false);
            if current_link != original_link || is_non_symlink {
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
            let link = link_path.expect("link");
            let uninstall_res = self.run_streaming(
                &npm,
                &[
                    "uninstall".into(),
                    "--global".into(),
                    "--prefix".into(),
                    prefix.to_string_lossy().into_owned(),
                    CORE.into(),
                    "--ignore-scripts".into(),
                    "--no-audit".into(),
                    "--no-fund".into(),
                    "--offline".into(),
                ],
                None,
                Duration::from_secs(900),
            );
            if let Some(ref target) = saved_link {
                if let Err(err) = symlink(target, &link) {
                    if err.kind() == std::io::ErrorKind::AlreadyExists {
                        let unchanged = fs::symlink_metadata(&link)
                            .map(|m| m.file_type().is_symlink())
                            .unwrap_or(false)
                            && fs::read_link(&link).ok().as_ref() == Some(target);
                        if !unchanged {
                            return Err(t(
                                "卸载期间 dsh 入口发生变化，已保留现有入口，请检查后再启动。",
                                "解除安裝期間 dsh 入口發生變更，已保留現有入口，請檢查後再啟動。",
                                "dsh entry changed during uninstall; kept existing entry. Inspect before launching.",
                            )
                            .into());
                        }
                    } else {
                        return Err(tf!(
                            "恢复 dsh 入口失败：{err}",
                            "還原 dsh 入口失敗：{err}",
                            "Failed to restore dsh entry: {err}"
                        ));
                    }
                }
            }
            if let Err(err) = uninstall_res {
                return Err(err.into_message());
            }
            if directory.exists() {
                return Err(t(
                    "npm 未移除该内核，请查看操作日志。",
                    "npm 未移除該核心，請檢視操作日誌。",
                    "npm did not remove that kernel installation; see operation logs.",
                )
                .into());
            }
        }

        let sel_path = self.state.join("selection.json");
        let mut selection: SelectionRecord = read_json_or_default(&sel_path).unwrap_or_default();
        if let Some(ref orig) = selection.original_entry {
            if Path::new(orig).starts_with(&directory) {
                selection.original_entry = None;
                atomic_json(&sel_path, &selection)?;
            }
        }

        Ok(ActionMessage {
            message: tf!(
                "已卸载内核 {version}。会话、配置与插件数据已保留；后端保持停止，可重新选择启动模式。",
                "已解除安裝核心 {version}。工作階段、設定與外掛資料已保留；後端保持停止，可重新選擇啟動模式。",
                "Uninstalled kernel {version}. Sessions, config, and plugin data were preserved; backend remains stopped."
            ),
        })
    }

    pub fn plugin_action(&self, request: &Request) -> Result<ActionMessage, String> {
        let (action_kind, profile_str, pkg_str, req_version, req_enabled) = match request {
            Request::PluginInstall {
                profile,
                package,
                version,
            } => ("plugin_install", profile.as_str(), package.as_str(), Some(version.as_str()), None),
            Request::PluginRemove { profile, package } => {
                ("plugin_remove", profile.as_str(), package.as_str(), None, None)
            }
            Request::PluginToggle {
                profile,
                package,
                enabled,
            } => (
                "plugin_toggle",
                profile.as_str(),
                package.as_str(),
                None,
                Some(*enabled),
            ),
            _ => {
                return Err(t(
                    "不支持的插件操作。",
                    "不支援的外掛操作。",
                    "Unsupported plugin action.",
                )
                .into());
            }
        };

        let name = package_name(pkg_str)?;
        if name == TUI_PACKAGE {
            return Err(t(
                "dsh-tui 由专用管理引擎管理，请通过 dsh-tui 安装、切换或卸载操作处理，不能在此删除或停用。",
                "dsh-tui 由專用管理引擎管理，請透過 dsh-tui 安裝、切換或解除安裝操作處理，無法在此移除或停用。",
                "dsh-tui is managed by its dedicated engine; install, switch, or uninstall it via dsh-tui management instead of removing or disabling it here.",
            )
            .into());
        }
        if name == CORE || name.starts_with("@deepseek-ai/dsh-") {
            return Err(t(
                "官方内核组件随内核统一管理，不能在此删除或覆盖。",
                "官方核心元件隨核心統一管理，無法在此移除或覆寫。",
                "Official kernel components are managed with the kernel and cannot be removed or overwritten here.",
            )
            .into());
        }
        let path = self.profile_path(profile_str)?;
        let file = path.join("package.json");
        let mut data: Value = read_json(&file)?;

        let deps_contains = data
            .get("dependencies")
            .and_then(Value::as_object)
            .map(|m| m.contains_key(&name))
            .unwrap_or(false);
        let spec = data
            .get("dependencies")
            .and_then(|d| d.get(&name))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let bundles_contains = data
            .get("dsh")
            .and_then(|d| d.get("profile"))
            .and_then(|p| p.get("bundles"))
            .and_then(Value::as_array)
            .map(|arr| arr.iter().any(|v| v.as_str() == Some(name.as_str())))
            .unwrap_or(false);

        if action_kind != "plugin_install" && !deps_contains && !bundles_contains {
            return Err(t(
                "该 profile 中不存在此插件。",
                "該 profile 中不存在此外掛。",
                "Plugin does not exist in this profile.",
            )
            .into());
        }

        let target_version = if action_kind == "plugin_install" {
            let v = exact_version(req_version.unwrap_or(""))?;
            if spec.starts_with("link:")
                || spec.starts_with("file:")
                || spec.starts_with("workspace:")
            {
                return Err(t(
                    "本地源码插件不能用 npm 版本覆盖；可以停用或移除它。",
                    "本機原始碼外掛不可用 npm 版本覆寫；可停用或移除。",
                    "Local source plugins cannot be overwritten with an npm version; you can disable or remove them.",
                )
                .into());
            }
            let metadata = self.registry_view(&format!("{name}@{v}"), &[])?;
            if metadata.get("name").and_then(Value::as_str) != Some(name.as_str())
                || metadata.get("version").and_then(Value::as_str) != Some(v.as_str())
                || !has_dsh_bundle(&metadata)
            {
                return Err(t(
                    "此版本未声明有效的 Harness bundle，未安装。",
                    "此版本未聲明有效的 Harness bundle，未安裝。",
                    "This version does not declare a valid Harness bundle; not installed.",
                )
                .into());
            }
            Some(v)
        } else {
            None
        };

        self.stop_normal()?;

        if action_kind == "plugin_remove" && !deps_contains {
            let bundles = ensure_bundles_array(&mut data);
            bundles.retain(|v| v.as_str() != Some(name.as_str()));
            atomic_json(&file, &data)?;
            return Ok(ActionMessage {
                message: t(
                    "已移除失效的插件 bundle 声明。",
                    "已移除失效的外掛 bundle 聲明。",
                    "Removed stale plugin bundle declaration.",
                )
                .into(),
            });
        }

        if action_kind == "plugin_toggle" {
            let enabled = req_enabled.unwrap_or(false);
            let has_name = ensure_bundles_array(&mut data)
                .iter()
                .any(|v| v.as_str() == Some(name.as_str()));
            if enabled && !has_name {
                let installed: Value =
                    read_json(&path.join("node_modules").join(&name).join("package.json"))?;
                if !has_dsh_bundle(&installed) {
                    return Err(t(
                        "此包未声明 Harness bundle。",
                        "此套件未聲明 Harness bundle。",
                        "This package does not declare a Harness bundle.",
                    )
                    .into());
                }
                ensure_bundles_array(&mut data).push(Value::String(name.clone()));
            } else if !enabled {
                ensure_bundles_array(&mut data).retain(|v| v.as_str() != Some(name.as_str()));
            }
            atomic_json(&file, &data)?;
        } else {
            let pnpm = self.tool("pnpm")?;
            let mut args = vec!["--dir".to_string(), path.to_string_lossy().into_owned()];
            if action_kind == "plugin_install" {
                let ver = target_version.as_ref().expect("version");
                args.extend([
                    "add".into(),
                    "--save-exact".into(),
                    format!("{name}@{ver}"),
                    "--ignore-scripts".into(),
                ]);
            } else {
                args.extend([
                    "remove".into(),
                    name.clone(),
                    "--config.ignore-scripts=true".into(),
                ]);
            }
            if path.join("pnpm-workspace.yaml").is_file() {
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

            let mut data: Value = read_json(&file)?;
            if action_kind == "plugin_remove" {
                ensure_bundles_array(&mut data).retain(|v| v.as_str() != Some(name.as_str()));
            } else {
                let ver = target_version.as_ref().expect("version");
                let installed: Value =
                    read_json(&path.join("node_modules").join(&name).join("package.json"))?;
                if installed.get("name").and_then(Value::as_str) != Some(name.as_str())
                    || installed.get("version").and_then(Value::as_str) != Some(ver.as_str())
                {
                    return Err(t(
                        "插件安装后的版本与请求不符，请刷新并查看日志；未自动启用。",
                        "外掛安裝後的版本與請求不符，請重新整理並檢視日誌；未自動啟用。",
                        "Installed plugin version does not match requested version; refresh and inspect logs (not auto-enabled).",
                    )
                    .into());
                }
                let bundles = ensure_bundles_array(&mut data);
                if has_dsh_bundle(&installed) && !bundles.iter().any(|v| v.as_str() == Some(name.as_str())) {
                    bundles.push(Value::String(name.clone()));
                }
            }
            atomic_json(&file, &data)?;
        }

        Ok(ActionMessage {
            message: t(
                "插件配置已更新。普通后端保持停止，选择启动模式后生效。",
                "外掛設定已更新。一般後端保持停止，選擇啟動模式後生效。",
                "Plugin configuration updated. Normal backend remains stopped; start a mode to apply.",
            )
            .into(),
        })
    }

    pub fn dispatch(&self, request: Request) -> Result<Response, String> {
        match &request {
            Request::Status => return Ok(Response::Inventory(self.inventory())),
            Request::Versions { package } => {
                return self.versions(package).map(Response::Versions)
            }
            Request::VersionInfo { package, version } => {
                return self
                    .version_info(package, version)
                    .map(Response::VersionInfo)
            }
            Request::TuiInventory => return Ok(Response::TuiInventory(self.tui_inventory())),
            Request::TuiDoctor => return Ok(Response::TuiDoctor(self.tui_doctor())),
            Request::SharedConfigStatus => {
                return self.shared_config_status().map(Response::SharedConfig)
            }
            _ => {}
        }

        let _lock = self.lock()?;
        match &request {
            Request::OpenNormal => self.open_normal().map(Response::Open),
            Request::OpenSafe => self.open_safe().map(Response::Open),
            Request::StopSafe => {
                self.stop_safe()?;
                Ok(Response::Message(ActionMessage {
                    message: t("安全模式已停止。", "安全模式已停止。", "Safe mode stopped.").into(),
                }))
            }
            Request::StopNormal => {
                self.stop_normal()?;
                Ok(Response::Message(ActionMessage {
                    message: t(
                        "普通后端已停止。",
                        "一般後端已停止。",
                        "Normal backend stopped.",
                    )
                    .into(),
                }))
            }
            Request::InstallCore { version } => {
                self.install_core(version).map(Response::Message)
            }
            Request::SwitchCore { version, entry } => self
                .switch_core(version, entry.as_deref())
                .map(Response::Message),
            Request::UninstallCore { version, entry } => {
                self.uninstall_core(version, entry).map(Response::Message)
            }
            Request::PluginInstall { .. }
            | Request::PluginRemove { .. }
            | Request::PluginToggle { .. } => self.plugin_action(&request).map(Response::Message),
            Request::InstallTui { version } => {
                self.install_tui(version).map(Response::Message)
            }
            Request::SwitchTui { version, entry } => self
                .switch_tui(version, entry.as_deref())
                .map(Response::Message),
            Request::AlignTui => self.align_tui().map(Response::Message),
            Request::UninstallTui { version, entry } => self
                .uninstall_tui(version, entry)
                .map(Response::Message),
            Request::PrepareTuiLaunch { safe } => {
                self.prepare_tui_launch(*safe).map(Response::TuiLaunch)
            }
            Request::UnifyProfileConfig { priority } => self
                .unify_profile_config(*priority)
                .map(Response::Message),
            Request::SplitProfileConfig => {
                self.split_profile_config().map(Response::Message)
            }
            Request::PluginSync {
                from_profile,
                to_profile,
                package,
            } => self
                .plugin_sync(from_profile, to_profile, package)
                .map(Response::Message),
            Request::Status
            | Request::Versions { .. }
            | Request::VersionInfo { .. }
            | Request::TuiInventory
            | Request::TuiDoctor
            | Request::SharedConfigStatus => {
                unreachable!()
            }
        }
    }
}

trait StartsWithDsh {
    fn startswith_dsh(&self) -> bool;
}

impl StartsWithDsh for str {
    fn startswith_dsh(&self) -> bool {
        self.starts_with("@deepseek-ai/dsh-")
    }
}

pub(crate) fn has_dsh_bundle(pkg: &Value) -> bool {
    pkg.get("dsh")
        .and_then(|d| d.get("bundle"))
        .map(|b| match b {
            Value::Null | Value::Bool(false) => false,
            Value::String(s) => !s.is_empty(),
            Value::Array(a) => !a.is_empty(),
            Value::Object(m) => !m.is_empty(),
            _ => true,
        })
        .unwrap_or(false)
}

pub(crate) fn ensure_bundles_array(data: &mut Value) -> &mut Vec<Value> {
    if !data.is_object() {
        *data = Value::Object(Map::new());
    }
    let root = data.as_object_mut().expect("object");
    let dsh = root
        .entry("dsh")
        .or_insert_with(|| Value::Object(Map::new()));
    if !dsh.is_object() {
        *dsh = Value::Object(Map::new());
    }
    let dsh_obj = dsh.as_object_mut().expect("object");
    let profile = dsh_obj
        .entry("profile")
        .or_insert_with(|| Value::Object(Map::new()));
    if !profile.is_object() {
        *profile = Value::Object(Map::new());
    }
    let prof_obj = profile.as_object_mut().expect("object");
    let bundles = prof_obj
        .entry("bundles")
        .or_insert_with(|| Value::Array(Vec::new()));
    if !bundles.is_array() {
        *bundles = Value::Array(Vec::new());
    }
    bundles.as_array_mut().expect("array")
}

pub fn find_project_root() -> PathBuf {
    if let Some(root) = std::env::var_os("DSH_TAURI_ROOT").map(PathBuf::from) {
        if root.join("backend.json").is_file() {
            return root;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("backend.json").is_file() {
                return dir.to_path_buf();
            }
            if let Some(target) = dir.parent() {
                if let Some(root) = target.parent() {
                    if root.join("backend.json").is_file() {
                        return root.to_path_buf();
                    }
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("backend.json").is_file() {
            return cwd;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn load_config(path: &Path) -> Result<Config, String> {
    let bytes = fs::read(path).map_err(|e| {
        tf!(
            "无法读取 {}：{e}",
            "無法讀取 {}：{e}",
            "Failed to read {}: {e}",
            path.display()
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|e| {
        tf!(
            "{} 格式错误：{e}",
            "{} 格式錯誤：{e}",
            "Invalid format in {}: {e}",
            path.display()
        )
    })
}
