use dsh_core::backend::ResolveResult;
use dsh_core::process::{atomic_json, read_json, resolve_path, RunError};
use dsh_core::validation::{exact_version, package_name, redact, CORE, OFFICIAL};
use dsh_core::{
    Config, HostOps, Maintenance, RangeKind, RangeRow, RangeStatus, RealHostOps, Request,
    Response, SpawnedChild,
};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct StubChild {
    pid: u32,
}

impl SpawnedChild for StubChild {
    fn pid(&self) -> u32 {
        self.pid
    }
    fn try_wait_exited(&mut self) -> Result<bool, String> {
        Ok(false)
    }
    fn terminate(&mut self) {}
}

type CaptureHook = Arc<dyn Fn(&str, &[String], Option<&Path>, &HashMap<String, String>) -> Result<String, RunError> + Send + Sync>;
type StreamHook = Arc<dyn Fn(&str, &[String], Option<&Path>, &HashMap<String, String>) -> Result<(), RunError> + Send + Sync>;
type SpawnHook = Arc<dyn Fn(&str, &[String], Option<&Path>, &HashMap<String, String>) -> Result<Box<dyn SpawnedChild>, String> + Send + Sync>;

#[derive(Clone, Default)]
struct MockHost {
    listening_ports: Arc<Mutex<Vec<u16>>>,
    listening_seq: Arc<Mutex<Option<VecDeque<bool>>>>,
    process_id: Arc<Mutex<Option<String>>>,
    kills: Arc<Mutex<Vec<u32>>>,
    captures: Arc<Mutex<Vec<(String, Vec<String>)>>>,
    streams: Arc<Mutex<Vec<(String, Vec<String>, Option<PathBuf>)>>>,
    capture_hook: Arc<Mutex<Option<CaptureHook>>>,
    stream_hook: Arc<Mutex<Option<StreamHook>>>,
    spawn_hook: Arc<Mutex<Option<SpawnHook>>>,
    candidate_urls_override: Arc<Mutex<Option<Vec<String>>>>,
    auth_ok: Arc<Mutex<bool>>,
    which_override: Arc<Mutex<HashMap<String, PathBuf>>>,
}

impl MockHost {
    fn new() -> Self {
        Self {
            auth_ok: Arc::new(Mutex::new(true)),
            ..Default::default()
        }
    }
}

impl HostOps for MockHost {
    fn run_capture(
        &self,
        cmd: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &HashMap<String, String>,
        timeout: Duration,
    ) -> Result<String, RunError> {
        self.captures
            .lock()
            .unwrap()
            .push((cmd.to_string(), args.to_vec()));
        if let Some(hook) = self.capture_hook.lock().unwrap().clone() {
            return hook(cmd, args, cwd, env);
        }
        RealHostOps.run_capture(cmd, args, cwd, env, timeout)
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
        self.streams
            .lock()
            .unwrap()
            .push((cmd.to_string(), args.to_vec(), cwd.map(Path::to_path_buf)));
        if let Some(hook) = self.stream_hook.lock().unwrap().clone() {
            return hook(cmd, args, cwd, env);
        }
        RealHostOps.run_streaming(cmd, args, cwd, env, timeout, log_path)
    }

    fn spawn_detached(
        &self,
        cmd: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &HashMap<String, String>,
        log_path: &Path,
    ) -> Result<Box<dyn SpawnedChild>, String> {
        if let Some(hook) = self.spawn_hook.lock().unwrap().clone() {
            return hook(cmd, args, cwd, env);
        }
        RealHostOps.spawn_detached(cmd, args, cwd, env, log_path)
    }

    fn listening(&self, port: u16) -> bool {
        if let Some(ref mut seq) = *self.listening_seq.lock().unwrap() {
            return seq.pop_front().unwrap_or(false);
        }
        self.listening_ports.lock().unwrap().contains(&port)
    }

    fn process_identity(&self, pid: u32) -> Option<String> {
        if let Some(ref id) = *self.process_id.lock().unwrap() {
            return Some(id.clone());
        }
        RealHostOps.process_identity(pid)
    }

    fn stop_process_group(&self, pid: u32, _is_alive: &dyn Fn() -> bool) -> Result<(), String> {
        self.kills.lock().unwrap().push(pid);
        Ok(())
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
        RealHostOps.resolve_normal(home, dsh_home, port, log_glob, journal_unit, launcher, base_env)
    }

    fn authenticate(&self, _url: &str) -> Result<(), String> {
        if *self.auth_ok.lock().unwrap() {
            Ok(())
        } else {
            Err("auth failed".into())
        }
    }

    fn candidate_urls(&self, log: &str, port: u16) -> Vec<String> {
        if let Some(ref urls) = *self.candidate_urls_override.lock().unwrap() {
            return urls.clone();
        }
        RealHostOps.candidate_urls(log, port)
    }

    fn remove_dir_all(&self, path: &Path) -> Result<(), String> {
        RealHostOps.remove_dir_all(path)
    }

    fn which(&self, name: &str, path_env: &str) -> Option<PathBuf> {
        if let Some(p) = self.which_override.lock().unwrap().get(name) {
            return Some(p.clone());
        }
        RealHostOps.which(name, path_env)
    }

    fn sleep(&self, _duration: Duration) {}
}

struct Fixture {
    root: PathBuf,
    profile: PathBuf,
    host: MockHost,
    manager: Maintenance<MockHost>,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("dsh-maint-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let config = Config {
            home: root.to_string_lossy().into_owned(),
            port: 3080,
            management_home: Some(root.join("manager").to_string_lossy().into_owned()),
            ..Default::default()
        };
        let host = MockHost::new();
        let manager = Maintenance::with_host(config, host.clone()).unwrap();
        let profile = root.join(".dsh/profiles/web");
        atomic_json(
            &profile.join("package.json"),
            &json!({
                "dependencies": { "example-plugin": "1.2.3" },
                "dsh": { "profile": { "bundles": [OFFICIAL[0], OFFICIAL[1], "example-plugin"] } }
            }),
        )
        .unwrap();
        atomic_json(
            &profile.join("node_modules/example-plugin/package.json"),
            &json!({
                "name": "example-plugin",
                "version": "1.2.3",
                "dsh": { "bundle": { "patch": "cordis.patch.yml" } }
            }),
        )
        .unwrap();
        Self {
            root,
            profile,
            host,
            manager,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn inventory_survives_missing_kernel_and_npm() {
    let mut f = Fixture::new();
    f.manager.config.core_executable = Some(f.root.join("no-such-dsh").to_string_lossy().into_owned());
    let inv = f.manager.inventory();
    assert!(inv.core.is_none());
    assert!(inv.core_error.is_some());
    assert_eq!(inv.profiles[0].plugins[0].version.as_deref(), Some("1.2.3"));
}

#[test]
fn inventory_reports_corrupt_profile_without_losing_other_status() {
    let mut f = Fixture::new();
    f.manager.config.core_executable = Some(f.root.join("no-such-dsh").to_string_lossy().into_owned());
    fs::write(f.profile.join("package.json"), "{broken").unwrap();
    let inv = f.manager.inventory();
    assert!(inv.profiles[0].error.is_some());
}

#[test]
fn rejects_traversal_and_shell_arguments() {
    let f = Fixture::new();
    for bad in ["../web", "/tmp/web", "a/b", "--help", "desktop"] {
        assert!(f.manager.profile_path(bad).is_err());
    }
    for bad in [
        "--registry=evil",
        "plugin;touch /tmp/x",
        "../plugin",
        "file:/tmp/x",
        "name@latest",
    ] {
        assert!(package_name(bad).is_err());
    }
    for bad in ["latest", "^0.1.5", "../0.1.5", "0.1.5;echo x"] {
        assert!(exact_version(bad).is_err());
    }
    assert_eq!(exact_version("0.1.5-rc.1").unwrap(), "0.1.5-rc.1");
}

#[test]
fn profile_symlink_cannot_escape() {
    let f = Fixture::new();
    std::os::unix::fs::symlink(&f.root, f.profile.parent().unwrap().join("outside")).unwrap();
    assert!(f.manager.profile_path("outside").is_err());
}

#[test]
fn official_components_cannot_be_removed() {
    let f = Fixture::new();
    let err = f
        .manager
        .plugin_action(&Request::PluginRemove {
            profile: "web".into(),
            package: "@deepseek-ai/dsh-base".into(),
        })
        .unwrap_err();
    assert!(err.contains("官方内核组件"));
    assert!(f.host.streams.lock().unwrap().is_empty());
}

#[test]
fn disabling_plugin_requires_no_kernel_and_keeps_dependency() {
    let mut f = Fixture::new();
    f.manager.config.core_executable = Some(f.root.join("missing-dsh").to_string_lossy().into_owned());
    f.manager
        .plugin_action(&Request::PluginToggle {
            profile: "web".into(),
            package: "example-plugin".into(),
            enabled: false,
        })
        .unwrap();
    let data: Value = read_json(&f.profile.join("package.json")).unwrap();
    assert_eq!(data["dependencies"]["example-plugin"], "1.2.3");
    assert_eq!(data["dsh"]["profile"]["bundles"], json!(OFFICIAL));
}

#[test]
fn local_plugin_cannot_be_overwritten_by_registry_version() {
    let f = Fixture::new();
    let mut data: Value = read_json(&f.profile.join("package.json")).unwrap();
    data["dependencies"]["example-plugin"] = json!("link:/source/plugin");
    atomic_json(&f.profile.join("package.json"), &data).unwrap();
    let err = f
        .manager
        .plugin_action(&Request::PluginInstall {
            profile: "web".into(),
            package: "example-plugin".into(),
            version: "2.0.0".into(),
        })
        .unwrap_err();
    assert!(err.contains("本地源码"));
}

#[test]
fn failed_stop_does_not_change_profile() {
    let mut f = Fixture::new();
    let before = fs::read(f.profile.join("package.json")).unwrap();
    f.manager.config.journal_unit = Some("dsh-test.service".into());
    *f.host.stream_hook.lock().unwrap() = Some(Arc::new(|_, _, _, _| Err(RunError::Failed("busy".into()))));
    let err = f
        .manager
        .plugin_action(&Request::PluginToggle {
            profile: "web".into(),
            package: "example-plugin".into(),
            enabled: false,
        })
        .unwrap_err();
    assert!(err.contains("busy"));
    assert_eq!(fs::read(f.profile.join("package.json")).unwrap(), before);
}

#[test]
fn failure_during_download_does_not_stop_or_switch_running_core() {
    let f = Fixture::new();
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("npm".into(), PathBuf::from("npm"));
    *f.host.stream_hook.lock().unwrap() =
        Some(Arc::new(|_, _, _, _| Err(RunError::Failed("download failed".into()))));
    let err = f.manager.install_core("0.1.5-rc.1").unwrap_err();
    assert!(err.contains("download failed"));
    assert_eq!(
        fs::read_dir(f.manager.state.join("kernels"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn safe_mode_creates_isolated_home_and_ignores_custom_environment() {
    let mut f = Fixture::new();
    let old: Value = read_json(&f.profile.join("package.json")).unwrap();
    fs::write(f.root.join(".dsh/cordis.patch.yml"), "untrusted custom patch").unwrap();
    let core_entry = f.root.join("core/lib/bin.js");
    fs::create_dir_all(core_entry.parent().unwrap()).unwrap();
    fs::write(&core_entry, "console.log('ok')").unwrap();
    atomic_json(
        &f.root.join("core/package.json"),
        &json!({ "name": CORE, "version": "0.1.5-rc.1" }),
    )
    .unwrap();
    f.manager.config.core_executable = Some(core_entry.to_string_lossy().into_owned());
    f.manager.set_env("NODE_OPTIONS", "--require untrusted");
    f.manager.set_env("NODE_PATH", "/untrusted");
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("node".into(), PathBuf::from("/usr/bin/node"));
    *f.host.process_id.lock().unwrap() = Some("123".into());
    *f.host.candidate_urls_override.lock().unwrap() =
        Some(vec!["http://127.0.0.1:3081/?token=test".into()]);

    let captured = Arc::new(Mutex::new(None));
    let captured_clone = captured.clone();
    *f.host.spawn_hook.lock().unwrap() = Some(Arc::new(move |cmd, args, _cwd, env| {
        *captured_clone.lock().unwrap() = Some((cmd.to_string(), args.to_vec(), env.clone()));
        Ok(Box::new(StubChild { pid: 7654 }))
    }));

    let res = f.manager.open_safe().unwrap();
    assert_eq!(res.mode, "safe");
    let (_, args, env) = captured.lock().unwrap().clone().unwrap();
    let clean = PathBuf::from(&env["DSH_HOME"]);
    assert_ne!(clean, f.root.join(".dsh"));
    assert_eq!(env["DSH_PORT"], "3081");
    assert_eq!(&args[args.len() - 4..], ["--host", "127.0.0.1", "--port", "3081"]);
    assert!(!env.contains_key("DSH_SNAPSHOT"));
    assert!(!env.contains_key("DSH_PROFILE"));
    assert!(!env.contains_key("NODE_OPTIONS"));
    assert!(!env.contains_key("NODE_PATH"));
    assert!(!clean.join("cordis.patch.yml").exists());
    let safe_pkg: Value = read_json(&clean.join("profiles/web/package.json")).unwrap();
    assert_eq!(safe_pkg["dsh"]["profile"]["bundles"], json!(OFFICIAL));
    assert_eq!(read_json::<Value>(&f.profile.join("package.json")).unwrap(), old);
}

#[test]
fn safe_mode_does_not_take_over_occupied_port() {
    let mut f = Fixture::new();
    let core_entry = f.root.join("core/lib/bin.js");
    fs::create_dir_all(core_entry.parent().unwrap()).unwrap();
    fs::write(&core_entry, "ok").unwrap();
    atomic_json(
        &f.root.join("core/package.json"),
        &json!({ "name": CORE, "version": "0.1.5-rc.1" }),
    )
    .unwrap();
    f.manager.config.core_executable = Some(core_entry.to_string_lossy().into_owned());
    f.host.listening_ports.lock().unwrap().push(3081);
    let spawned = Arc::new(Mutex::new(false));
    let spawned_c = spawned.clone();
    *f.host.spawn_hook.lock().unwrap() = Some(Arc::new(move |_, _, _, _| {
        *spawned_c.lock().unwrap() = true;
        Ok(Box::new(StubChild { pid: 1 }))
    }));
    let err = f.manager.open_safe().unwrap_err();
    assert!(err.contains("占用"));
    assert!(!*spawned.lock().unwrap());
}

#[test]
fn reused_pid_is_not_signalled() {
    let f = Fixture::new();
    atomic_json(
        &f.manager.state.join("safe-process.json"),
        &json!({"pid": 123, "identity": "old", "log": "", "home": "", "version": "0.1.5"}),
    )
    .unwrap();
    *f.host.process_id.lock().unwrap() = Some("new".into());
    f.manager.stop_safe().unwrap();
    assert!(f.host.kills.lock().unwrap().is_empty());
}

#[test]
fn only_one_mutation_can_run() {
    let f = Fixture::new();
    let _lock = f.manager.lock().unwrap();
    let second = Maintenance::with_host(f.manager.config.clone(), MockHost::new()).unwrap();
    let err = second.lock().err().unwrap();
    assert!(err.contains("另一个"));
}

#[test]
fn core_switch_is_atomic_and_preserves_original_install() {
    let mut f = Fixture::new();
    let original = f.root.join("old/lib/bin.js");
    fs::create_dir_all(original.parent().unwrap()).unwrap();
    fs::write(&original, "old").unwrap();
    atomic_json(
        &f.root.join("old/package.json"),
        &json!({"name": CORE, "version": "0.1.5-rc.1"}),
    )
    .unwrap();

    let target = f.root.join("new/lib/bin.js");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&target, "new").unwrap();
    atomic_json(
        &f.root.join("new/package.json"),
        &json!({"name": CORE, "version": "0.1.7-rc.2"}),
    )
    .unwrap();

    let link = f.root.join("bin/dsh");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&original, &link).unwrap();
    f.manager.config.core_executable = Some(link.to_string_lossy().into_owned());

    let meta = f.manager.core_at(&target).unwrap();
    f.manager.activate(&meta).unwrap();
    assert_eq!(fs::canonicalize(&link).unwrap(), fs::canonicalize(&target).unwrap());
    assert_eq!(fs::read_to_string(&original).unwrap(), "old");
    let sel: Value = read_json(&f.manager.state.join("selection.json")).unwrap();
    assert_eq!(
        sel["originalEntry"].as_str().unwrap(),
        fs::canonicalize(&original).unwrap().to_string_lossy()
    );
}

#[test]
fn no_symlink_change_if_service_will_not_stop() {
    let mut f = Fixture::new();
    let link = f.root.join("bin/dsh");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink("/old/bin.js", &link).unwrap();
    f.manager.config.core_executable = Some(link.to_string_lossy().into_owned());
    f.manager.config.journal_unit = Some("dsh-test.service".into());
    *f.host.stream_hook.lock().unwrap() = Some(Arc::new(|_, _, _, _| Err(RunError::Failed("busy".into()))));

    let err = f
        .manager
        .activate(&dsh_core::CoreMeta {
            version: "1.0.0".into(),
            entry: "/new/bin.js".into(),
            root: "/new".into(),
        })
        .unwrap_err();
    assert!(err.contains("busy"));
    assert_eq!(fs::read_link(&link).unwrap(), PathBuf::from("/old/bin.js"));
}

#[test]
fn authentication_tokens_are_redacted() {
    assert_eq!(
        redact("http://localhost/?token=secret&x=1"),
        "http://localhost/?token=[REDACTED]&x=1"
    );
}

#[test]
fn versions_include_tags_and_handle_single_release() {
    let f = Fixture::new();
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("npm".into(), PathBuf::from("npm"));
    *f.host.capture_hook.lock().unwrap() = Some(Arc::new(|_, _, _, _| {
        Ok(json!({"versions": "1.0.0", "dist-tags": {"latest": "1.0.0"}}).to_string())
    }));
    let res = f.manager.versions("example-plugin").unwrap();
    assert_eq!(res.versions, vec!["1.0.0"]);
    assert_eq!(res.tags.get("latest").map(String::as_str), Some("1.0.0"));

    *f.host.capture_hook.lock().unwrap() = Some(Arc::new(|_, _, _, _| Ok(json!({"versions": []}).to_string())));
    let err = f.manager.versions("example-plugin").unwrap_err();
    assert!(err.contains("没有可用"));
}

#[test]
fn range_matching_uses_semver_prerelease_and_reports_invalid_unknown() {
    let cases = [
        ("^0.1.5-rc.1", Some("0.1.7-rc.2"), RangeKind::Dsh, RangeStatus::Match),
        ("^0.1.7-rc.1", Some("0.1.5-rc.1"), RangeKind::Dsh, RangeStatus::Mismatch),
        ("0.1.5-rc.1 || 0.1.2-rc.1", Some("0.1.7-rc.2"), RangeKind::Dsh, RangeStatus::Mismatch),
        (">=0.1.5 <0.2.0", Some("0.1.7-rc.2"), RangeKind::Dsh, RangeStatus::Match),
        ("workspace:^", Some("0.1.5-rc.1"), RangeKind::Dsh, RangeStatus::Match),
        ("nonsense!", Some("0.1.5-rc.1"), RangeKind::Dsh, RangeStatus::Invalid),
        (">=0.1.5", None, RangeKind::Dsh, RangeStatus::Unknown),
        (">=20", Some("22.1.0"), RangeKind::Engine, RangeStatus::Match),
        (">=24", Some("22.1.0"), RangeKind::Engine, RangeStatus::Mismatch),
    ];
    let mut rows: Vec<RangeRow> = cases
        .iter()
        .map(|(r, v, k, _)| RangeRow {
            name: "p".into(),
            range: (*r).into(),
            version: v.map(str::to_string),
            kind: *k,
            optional: false,
            status: RangeStatus::Unknown,
            reason: None,
        })
        .collect();
    dsh_core::semver_npm::check_ranges(&mut rows);
    for (row, (_, _, _, expected)) in rows.iter().zip(cases.iter()) {
        assert_eq!(row.status, *expected);
    }
}

#[test]
fn version_declarations_available_without_kernel() {
    let mut f = Fixture::new();
    f.manager.config.core_executable = Some(f.root.join("missing").to_string_lossy().into_owned());
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("npm".into(), PathBuf::from("npm"));
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("node".into(), PathBuf::from("node"));
    *f.host.capture_hook.lock().unwrap() = Some(Arc::new(|cmd, _, _, _| {
        if cmd == "node" {
            return Ok("v22.1.0\n".into());
        }
        Ok(json!({
            "name": "example-plugin",
            "version": "1.2.3",
            "dsh": { "bundle": { "patch": "x" } },
            "peerDependencies": { (CORE): "^0.1.5-rc.1", "react": "^18" },
            "peerDependenciesMeta": { "react": { "optional": true } },
            "engines": { "node": ">=20" }
        })
        .to_string())
    }));

    let Response::VersionInfo(info) = f
        .manager
        .dispatch(Request::VersionInfo {
            package: "example-plugin".into(),
            version: "1.2.3".into(),
        })
        .unwrap()
    else {
        panic!("expected VersionInfo");
    };
    assert_eq!(info.core_status, RangeStatus::Unknown);
    assert_eq!(info.checks[0].name, CORE);
    assert_eq!(info.checks[0].range, "^0.1.5-rc.1");
    assert!(info.checks[1].optional);
    assert!(info.is_bundle);
    assert!(f.host.streams.lock().unwrap().is_empty());
}

#[test]
fn core_candidate_checks_installed_plugins_against_target() {
    let mut f = Fixture::new();
    let entry = f.root.join("core/lib/bin.js");
    fs::create_dir_all(entry.parent().unwrap()).unwrap();
    fs::write(&entry, "ok").unwrap();
    atomic_json(
        &f.root.join("core/package.json"),
        &json!({ "name": CORE, "version": "0.1.5-rc.1" }),
    )
    .unwrap();
    f.manager.config.core_executable = Some(entry.to_string_lossy().into_owned());
    atomic_json(
        &f.profile.join("node_modules/example-plugin/package.json"),
        &json!({
            "name": "example-plugin",
            "version": "1.2.3",
            "peerDependencies": { (CORE): "0.1.5-rc.1" },
            "dsh": { "bundle": { "patch": "x" } }
        }),
    )
    .unwrap();
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("npm".into(), PathBuf::from("npm"));
    *f.host.capture_hook.lock().unwrap() = Some(Arc::new(|cmd, _, _, _| {
        if cmd == "node" {
            return Ok("v22.1.0\n".into());
        }
        Ok(json!({ "name": CORE, "version": "0.1.7-rc.2" }).to_string())
    }));
    let info = f.manager.version_info(CORE, "0.1.7-rc.2").unwrap();
    assert_eq!(info.target_core.as_deref(), Some("0.1.7-rc.2"));
    assert_eq!(info.installed_plugins[0].core_status, RangeStatus::Mismatch);
    assert_eq!(
        info.installed_plugins[0].checks[0].version.as_deref(),
        Some("0.1.7-rc.2")
    );
}

#[test]
fn missing_declarations_and_wrong_metadata_version() {
    let mut f = Fixture::new();
    f.manager.config.core_executable = Some(f.root.join("missing").to_string_lossy().into_owned());
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("npm".into(), PathBuf::from("npm"));
    *f.host.capture_hook.lock().unwrap() = Some(Arc::new(|_, _, _, _| {
        Ok(json!({ "name": "example-plugin", "version": "1.2.3" }).to_string())
    }));
    let info = f.manager.version_info("example-plugin", "1.2.3").unwrap();
    assert_eq!(info.core_status, RangeStatus::Undeclared);
    assert!(!info.is_bundle);

    *f.host.capture_hook.lock().unwrap() = Some(Arc::new(|_, _, _, _| {
        Ok(json!({ "name": "example-plugin", "version": "9.9.9" }).to_string())
    }));
    let err = f.manager.version_info("example-plugin", "1.2.3").unwrap_err();
    assert!(err.contains("所选版本不符"));
}

#[test]
fn registry_timeout_has_actionable_error() {
    let f = Fixture::new();
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("npm".into(), PathBuf::from("npm"));
    *f.host.capture_hook.lock().unwrap() =
        Some(Arc::new(|_, _, _, _| Err(RunError::Timeout("timed out".into()))));
    let err = f.manager.versions("example-plugin").unwrap_err();
    assert!(err.contains("查询超时"));
}

#[test]
fn core_download_revalidates_and_retries_etarget_with_disposable_cache() {
    let f = Fixture::new();
    let seen = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let seen_c = seen.clone();
    *f.host.stream_hook.lock().unwrap() = Some(Arc::new(move |cmd, args, _, _| {
        let mut full = vec![cmd.to_string()];
        full.extend(args.iter().cloned());
        let mut guard = seen_c.lock().unwrap();
        let first = guard.is_empty();
        guard.push(full.clone());
        if first {
            return Err(RunError::Failed(
                "npm error code ETARGET\nNo matching version found for @deepseek-ai/dsh-acp-app@0.2.0-rc.2.".into(),
            ));
        }
        let idx = full.iter().position(|a| a == "--cache").unwrap();
        let cache = Path::new(&full[idx + 1]);
        assert!(cache.is_dir());
        assert_eq!(fs::read_dir(cache).unwrap().count(), 0);
        fs::write(cache.join("example"), "temporary npm data").unwrap();
        Ok(())
    }));
    f.manager
        .run_core_npm(&["npm".into(), "install".into(), "--prefix".into(), "/stage".into()], None)
        .unwrap();
    let guard = seen.lock().unwrap();
    assert_eq!(guard.len(), 2);
    assert!(guard[0].contains(&"--prefer-online".to_string()));
    assert!(guard[0].contains(&"--prefer-offline=false".to_string()));
    assert!(!guard[0].contains(&"--cache".to_string()));
    let idx = guard[1].iter().position(|a| a == "--cache").unwrap();
    assert!(!Path::new(&guard[1][idx + 1]).exists());
}

#[test]
fn unpublished_dependency_preserves_active_core_and_cleans_stage() {
    let f = Fixture::new();
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("npm".into(), PathBuf::from("npm"));
    let last_cache = Arc::new(Mutex::new(None::<PathBuf>));
    let last_cache_c = last_cache.clone();
    *f.host.stream_hook.lock().unwrap() = Some(Arc::new(move |_, args, _, _| {
        if let Some(idx) = args.iter().position(|a| a == "--cache") {
            *last_cache_c.lock().unwrap() = Some(PathBuf::from(&args[idx + 1]));
        }
        Err(RunError::Failed(
            "npm error code ETARGET\nNo matching version found for @deepseek-ai/dsh-acp-app@0.2.0-rc.2.".into(),
        ))
    }));
    let err = f.manager.install_core("0.2.0-rc.2").unwrap_err();
    assert!(err.contains("当前 npm 源仍找不到 @deepseek-ai/dsh-acp-app@0.2.0-rc.2"));
    assert_eq!(f.host.streams.lock().unwrap().len(), 2);
    assert!(!last_cache.lock().unwrap().as_ref().unwrap().exists());
    assert_eq!(fs::read_dir(f.manager.state.join("kernels")).unwrap().count(), 0);
}

#[test]
fn unrelated_download_errors_not_retried_and_fresh_cache_keeps_network_error() {
    let f = Fixture::new();
    *f.host.stream_hook.lock().unwrap() =
        Some(Arc::new(|_, _, _, _| Err(RunError::Failed("npm error EACCES".into()))));
    let err = f.manager.run_core_npm(&["npm".into(), "install".into()], None).unwrap_err();
    assert!(err.contains("EACCES"));
    assert_eq!(f.host.streams.lock().unwrap().len(), 1);

    let count = Arc::new(Mutex::new(0usize));
    let count_c = count.clone();
    *f.host.stream_hook.lock().unwrap() = Some(Arc::new(move |_, _, _, _| {
        let mut g = count_c.lock().unwrap();
        *g += 1;
        if *g == 1 {
            Err(RunError::Failed("ETARGET".into()))
        } else {
            Err(RunError::Failed("ENETUNREACH".into()))
        }
    }));
    let err2 = f.manager.run_core_npm(&["npm".into(), "install".into()], None).unwrap_err();
    assert!(err2.contains("ENETUNREACH"));
    assert_eq!(*count.lock().unwrap(), 2);
}

#[test]
fn registry_query_revalidates_cached_versions() {
    let f = Fixture::new();
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("npm".into(), PathBuf::from("npm"));
    *f.host.capture_hook.lock().unwrap() = Some(Arc::new(|_, _, _, _| Ok("\"0.2.0-rc.2\"".into())));
    f.manager
        .registry_view("@deepseek-ai/dsh-acp-app@0.2.0-rc.2", &["version"])
        .unwrap();
    let captures = f.host.captures.lock().unwrap();
    assert!(captures[0].1.contains(&"--prefer-online".to_string()));
    assert!(captures[0].1.contains(&"--prefer-offline=false".to_string()));
}

#[test]
fn plugin_install_uses_noninteractive_pnpm_and_verifies_version() {
    let f = Fixture::new();
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("npm".into(), PathBuf::from("npm"));
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("pnpm".into(), PathBuf::from("pnpm"));
    *f.host.capture_hook.lock().unwrap() = Some(Arc::new(|_, _, _, _| {
        Ok(json!({"name": "example-plugin", "version": "1.2.3", "dsh": {"bundle": {"patch": "x"}}}).to_string())
    }));
    *f.host.stream_hook.lock().unwrap() = Some(Arc::new(|_, _, _, _| Ok(())));

    f.manager
        .plugin_action(&Request::PluginInstall {
            profile: "web".into(),
            package: "example-plugin".into(),
            version: "1.2.3".into(),
        })
        .unwrap();

    let streams = f.host.streams.lock().unwrap();
    let args = &streams[0].1;
    for flag in [
        "--config.update-notifier=false",
        "--reporter=append-only",
        "--ignore-scripts",
        "--yes",
        "--config.interactive=false",
    ] {
        assert!(args.contains(&flag.to_string()), "missing {flag} in {args:?}");
    }
}

#[test]
fn plugin_wrong_installed_version_is_not_reported_as_success() {
    let f = Fixture::new();
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("npm".into(), PathBuf::from("npm"));
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("pnpm".into(), PathBuf::from("pnpm"));
    *f.host.capture_hook.lock().unwrap() = Some(Arc::new(|_, _, _, _| {
        Ok(json!({"name": "example-plugin", "version": "2.0.0", "dsh": {"bundle": {"patch": "x"}}}).to_string())
    }));
    *f.host.stream_hook.lock().unwrap() = Some(Arc::new(|_, _, _, _| Ok(())));

    let err = f
        .manager
        .plugin_action(&Request::PluginInstall {
            profile: "web".into(),
            package: "example-plugin".into(),
            version: "2.0.0".into(),
        })
        .unwrap_err();
    assert!(err.contains("安装后的版本与请求不符"));
}

#[test]
fn normalize_core_passes_legacy_peer_deps() {
    let f = Fixture::new();
    let stage = f.root.join("stage");
    atomic_json(
        &stage.join("package.json"),
        &json!({"name": "dsh-shell-runtime", "private": true, "dependencies": { (CORE): "0.2.0" }}),
    )
    .unwrap();
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("npm".into(), PathBuf::from("npm"));
    *f.host.stream_hook.lock().unwrap() = Some(Arc::new(|_, _, _, _| Ok(())));

    f.manager.normalize_core(&stage, "0.2.0").unwrap();
    let streams = f.host.streams.lock().unwrap();
    assert!(streams
        .iter()
        .any(|(_, a, _)| a.contains(&"install".to_string()) && a.contains(&"--legacy-peer-deps".to_string())));
    assert!(streams
        .iter()
        .any(|(_, a, _)| a.contains(&"dedupe".to_string()) && a.contains(&"--legacy-peer-deps".to_string())));
}

#[test]
fn stop_normal_waits_for_port_release() {
    let mut f = Fixture::new();
    f.manager.config.journal_unit = Some("dsh-test.service".into());
    *f.host.stream_hook.lock().unwrap() = Some(Arc::new(|_, _, _, _| Ok(())));
    *f.host.listening_seq.lock().unwrap() = Some(VecDeque::from([true, true, false]));
    f.manager.stop_normal().unwrap();
}

#[test]
fn plugin_install_injects_workspace_root_flag_when_workspace_file_exists() {
    let f = Fixture::new();
    atomic_json(&f.profile.join("package.json"), &json!({"dependencies": {}})).unwrap();
    fs::write(f.profile.join("pnpm-workspace.yaml"), "packages: [\".\"]\n").unwrap();
    atomic_json(
        &f.profile.join("node_modules/example-plugin/package.json"),
        &json!({"name": "example-plugin", "version": "1.0.0", "dsh": {"bundle": {"patch": "x"}}}),
    )
    .unwrap();
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("npm".into(), PathBuf::from("npm"));
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("pnpm".into(), PathBuf::from("pnpm"));
    *f.host.capture_hook.lock().unwrap() = Some(Arc::new(|_, _, _, _| {
        Ok(json!({"name": "example-plugin", "version": "1.0.0", "dsh": {"bundle": {"patch": "x"}}}).to_string())
    }));
    *f.host.stream_hook.lock().unwrap() = Some(Arc::new(|_, _, _, _| Ok(())));

    f.manager
        .plugin_action(&Request::PluginInstall {
            profile: "web".into(),
            package: "example-plugin".into(),
            version: "1.0.0".into(),
        })
        .unwrap();

    let streams = f.host.streams.lock().unwrap();
    assert!(streams[0].1.contains(&"-w".to_string()));
    let _ = resolve_path(&f.root);
}

fn write_kernel_stage(f: &Fixture, extra: &[(&str, Value)]) -> PathBuf {
    let stage = f.root.join("stage");
    atomic_json(
        &stage.join("package.json"),
        &json!({"name": "dsh-shell-runtime", "private": true, "dependencies": { (CORE): "0.3.0-rc.1" }}),
    )
    .unwrap();
    for (name, pkg) in extra {
        atomic_json(
            &stage
                .join("node_modules")
                .join(name)
                .join("package.json"),
            pkg,
        )
        .unwrap();
    }
    stage
}

#[test]
fn normalize_core_fills_missing_non_optional_peers_and_approves_scripts() {
    let f = Fixture::new();
    let stage = write_kernel_stage(
        &f,
        &[
            (
                "@deepseek-ai/dsh-app-boot",
                json!({
                    "name": "@deepseek-ai/dsh-app-boot",
                    "version": "0.3.0-rc.1",
                    "peerDependencies": {
                        "@deepseek-ai/cordis-plugin-group": "~1.2.0",
                        "@deepseek-ai/dsh-scope": "0.3.0-rc.1",
                        "@deepseek-ai/cordis-plugin-optional": "^1.0.0"
                    },
                    "peerDependenciesMeta": {
                        "@deepseek-ai/cordis-plugin-optional": { "optional": true }
                    }
                }),
            ),
            (
                CORE,
                json!({
                    "name": CORE,
                    "version": "0.3.0-rc.1",
                    "peerDependencies": { "@deepseek-ai/dsh-scope": "0.3.0-rc.1" }
                }),
            ),
        ],
    );
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("npm".into(), PathBuf::from("npm"));
    *f.host.stream_hook.lock().unwrap() = Some(Arc::new(|_, _, _, _| Ok(())));

    f.manager.normalize_core(&stage, "0.3.0-rc.1").unwrap();

    let manifest: Value = read_json(&stage.join("package.json")).unwrap();
    assert_eq!(manifest["dependencies"]["@deepseek-ai/cordis-plugin-group"], "~1.2.0");
    assert_eq!(manifest["dependencies"]["@deepseek-ai/dsh-scope"], "0.3.0-rc.1");
    assert!(manifest["dependencies"]
        .as_object()
        .unwrap()
        .get("@deepseek-ai/cordis-plugin-optional")
        .is_none());
    assert_eq!(manifest["overrides"][CORE], "0.3.0-rc.1");

    let streams = f.host.streams.lock().unwrap();
    let verbs: Vec<&str> = streams.iter().map(|s| s.1.first().map(String::as_str).unwrap_or("")).collect();
    let pos = |verb: &str| verbs.iter().position(|v| *v == verb).expect(verb);
    assert!(pos("install") < pos("dedupe"));
    assert!(pos("dedupe") < pos("install-scripts"));
    assert!(pos("install-scripts") < pos("rebuild"));
}

#[test]
fn normalize_core_rejects_conflicting_peer_ranges_without_running_npm() {
    let f = Fixture::new();
    let stage = write_kernel_stage(
        &f,
        &[
            (
                "@deepseek-ai/dsh-app-boot",
                json!({
                    "name": "@deepseek-ai/dsh-app-boot",
                    "version": "0.3.0-rc.1",
                    "peerDependencies": { "@deepseek-ai/cordis-plugin-group": "~1.2.0" }
                }),
            ),
            (
                "@deepseek-ai/dsh-session",
                json!({
                    "name": "@deepseek-ai/dsh-session",
                    "version": "0.3.0-rc.1",
                    "peerDependencies": { "@deepseek-ai/cordis-plugin-group": "^1.2.0" }
                }),
            ),
        ],
    );
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("npm".into(), PathBuf::from("npm"));
    *f.host.stream_hook.lock().unwrap() = Some(Arc::new(|_, _, _, _| Ok(())));

    let err = f.manager.normalize_core(&stage, "0.3.0-rc.1").unwrap_err();
    assert!(err.contains("冲突"), "{err}");
    assert!(f.host.streams.lock().unwrap().is_empty());
}

#[test]
fn normalize_core_install_scripts_failure_is_best_effort() {
    let f = Fixture::new();
    let stage = write_kernel_stage(&f, &[]);
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("npm".into(), PathBuf::from("npm"));
    *f.host.stream_hook.lock().unwrap() = Some(Arc::new(|_cmd, args, _cwd, _env| {
        if args.first().map(String::as_str) == Some("install-scripts") {
            Err(RunError::Failed("unknown command".into()))
        } else {
            Ok(())
        }
    }));

    f.manager.normalize_core(&stage, "0.3.0-rc.1").unwrap();
    let streams = f.host.streams.lock().unwrap();
    assert!(streams.iter().any(|s| s.1.first().map(String::as_str) == Some("install-scripts")));
    assert!(!streams.iter().any(|s| s.1.first().map(String::as_str) == Some("rebuild")));
}

#[test]
fn dsh_tui_is_protected_from_generic_plugin_actions() {
    let f = Fixture::new();
    for request in [
        Request::PluginRemove {
            profile: "web".into(),
            package: "@deepseek-harness-tui/dsh-tui".into(),
        },
        Request::PluginToggle {
            profile: "web".into(),
            package: "@deepseek-harness-tui/dsh-tui".into(),
            enabled: false,
        },
    ] {
        let err = f.manager.plugin_action(&request).unwrap_err();
        assert!(err.contains("专用管理"), "{err}");
    }
    assert!(f.host.streams.lock().unwrap().is_empty());
}

#[test]
fn config_web_open_mode_defaults_and_parses() {
    let without: Config =
        serde_json::from_str(r#"{"home": "/tmp/h", "port": 3080}"#).unwrap();
    assert_eq!(without.web_open_mode, None);
    let with_mode: Config = serde_json::from_str(
        r#"{"home": "/tmp/h", "port": 3080, "web_open_mode": "webview"}"#,
    )
    .unwrap();
    assert_eq!(with_mode.web_open_mode.as_deref(), Some("webview"));
}

#[test]
fn version_info_for_core_populates_tui_compat() {
    let mut f = Fixture::new();
    // current kernel on disk
    let core_entry = f.root.join("core/lib/bin.js");
    fs::create_dir_all(core_entry.parent().unwrap()).unwrap();
    fs::write(&core_entry, "console.log('core')\n").unwrap();
    atomic_json(
        &f.root.join("core/package.json"),
        &json!({"name": CORE, "version": "0.1.5-rc.1"}),
    )
    .unwrap();
    f.manager.config.core_executable =
        Some(core_entry.to_string_lossy().into_owned());

    // managed dsh-tui 0.21.0
    let tui_root = f
        .manager
        .tui_state_dir()
        .join("versions/0.21.0-abcd/node_modules/@deepseek-harness-tui/dsh-tui");
    fs::create_dir_all(tui_root.join("lib")).unwrap();
    fs::write(tui_root.join("lib/cli.js"), "console.log('tui')\n").unwrap();
    atomic_json(
        &tui_root.join("package.json"),
        &json!({
            "name": "@deepseek-harness-tui/dsh-tui",
            "version": "0.21.0",
            "bin": { "dsh-tui": "lib/cli.js", "dst": "lib/cli.js" },
            "peerDependencies": { (CORE): ">=0.2.0" }
        }),
    )
    .unwrap();
    let managed_dir = f
        .manager
        .tui_state_dir()
        .join("versions/0.21.0-abcd");
    atomic_json(
        &managed_dir.join("package.json"),
        &json!({"name": "dsh-tui-shell-runtime", "private": true, "dependencies": {"@deepseek-harness-tui/dsh-tui": "0.21.0"}}),
    )
    .unwrap();
    atomic_json(
        &managed_dir.join("ready.json"),
        &json!({"entry": tui_root.join("lib/cli.js").to_string_lossy(), "version": "0.21.0"}),
    )
    .unwrap();
    let bin = f.root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(tui_root.join("lib/cli.js"), bin.join("dsh-tui")).unwrap();
    std::os::unix::fs::symlink(tui_root.join("lib/cli.js"), bin.join("dst")).unwrap();

    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("npm".into(), PathBuf::from("npm"));
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("node".into(), PathBuf::from("/usr/bin/node"));
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("dsh-tui".into(), bin.join("dsh-tui"));
    f.host
        .which_override
        .lock()
        .unwrap()
        .insert("dst".into(), bin.join("dst"));
    *f.host.capture_hook.lock().unwrap() = Some(Arc::new(|_cmd, args, _cwd, _env| {
        if args.first().map(String::as_str) == Some("view") {
            Ok(json!({"name": CORE, "version": "0.3.0-rc.1", "description": "core", "peerDependencies": {}}).to_string())
        } else if args.first().map(String::as_str) == Some("--version") {
            Ok("v24.0.0\n".into())
        } else {
            Err(RunError::Failed("unexpected capture".into()))
        }
    }));

    let info = f.manager.version_info(CORE, "0.3.0-rc.1").unwrap();
    let compat = info.tui_compat.expect("tui_compat populated for CORE");
    assert_eq!(compat.version.as_deref(), Some("0.21.0"));
    assert_eq!(compat.status, RangeStatus::Match);
    assert_eq!(compat.checks.len(), 1);
    assert_eq!(compat.checks[0].range, ">=0.2.0");
}

#[test]
fn core_messages_and_config_lang_respect_scoped_locale() {
    use dsh_core::{load_config, Locale, ScopedLocale};

    // Config `lang` deserializes cleanly while remaining optional.
    let dir = std::env::temp_dir().join(format!("dsh-lang-cfg-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let cfg_path = dir.join("backend.json");
    fs::write(
        &cfg_path,
        r#"{"home":"/home/demo","port":3080,"lang":"zh-TW"}"#,
    )
    .unwrap();
    let cfg = load_config(&cfg_path).unwrap();
    assert_eq!(cfg.lang.as_deref(), Some("zh-TW"));
    let _ = fs::remove_dir_all(&dir);

    let has_cjk = |s: &str| s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));

    {
        let _g = ScopedLocale::set(Locale::En);
        let err = dsh_core::validation::exact_version("latest").unwrap_err();
        assert!(!has_cjk(&err), "English validation error leaked CJK: {err}");
        let f = Fixture::new();
        let report = f.manager.tui_doctor();
        for check in &report.checks {
            assert!(
                !has_cjk(&check.detail),
                "English doctor check '{}' leaked CJK: {}",
                check.name,
                check.detail
            );
        }
    }

    {
        let _g = ScopedLocale::set(Locale::ZhTw);
        let err = dsh_core::validation::package_name("BAD NAME").unwrap_err();
        assert!(err.contains("套件名稱"), "got: {err}");
        let f = Fixture::new();
        let report = f.manager.tui_doctor();
        let dsh_check = report.checks.iter().find(|c| c.name == "dsh").unwrap();
        assert!(dsh_check.detail.contains("核心"), "got: {}", dsh_check.detail);
    }
}


