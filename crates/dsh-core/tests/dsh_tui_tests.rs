use dsh_core::backend::ResolveResult;
use dsh_core::dsh_tui::{TuiAlignment, TUI_PACKAGE};
use dsh_core::process::{atomic_json, read_json, RunError};
use dsh_core::validation::CORE;
use dsh_core::{Config, HostOps, Maintenance, RangeStatus, RealHostOps, SpawnedChild};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

type StreamHook = Arc<dyn Fn(&str, &[String], Option<&Path>, &HashMap<String, String>) -> Result<(), RunError> + Send + Sync>;
type CaptureHook = Arc<dyn Fn(&str, &[String]) -> Result<String, RunError> + Send + Sync>;

#[derive(Clone, Default)]
struct MockHost {
    streams: Arc<Mutex<Vec<(String, Vec<String>)>>>,
    stream_hook: Arc<Mutex<Option<StreamHook>>>,
    capture_hook: Arc<Mutex<Option<CaptureHook>>>,
    which_override: Arc<Mutex<HashMap<String, PathBuf>>>,
}

impl HostOps for MockHost {
    fn run_capture(&self, cmd: &str, args: &[String], _cwd: Option<&Path>, _env: &HashMap<String, String>, _t: Duration) -> Result<String, RunError> {
        if let Some(hook) = self.capture_hook.lock().unwrap().clone() {
            return hook(cmd, args);
        }
        Err(RunError::Failed("unexpected capture".into()))
    }
    fn run_streaming(&self, cmd: &str, args: &[String], cwd: Option<&Path>, env: &HashMap<String, String>, _t: Duration, _log: &Path) -> Result<(), RunError> {
        self.streams.lock().unwrap().push((cmd.to_string(), args.to_vec()));
        if let Some(hook) = self.stream_hook.lock().unwrap().clone() {
            return hook(cmd, args, cwd, env);
        }
        Ok(())
    }
    fn spawn_detached(&self, _c: &str, _a: &[String], _cwd: Option<&Path>, _e: &HashMap<String, String>, _l: &Path) -> Result<Box<dyn SpawnedChild>, String> {
        // SAFETY of test double: never actually spawned in these tests.
        Err("spawn not used".into())
    }
    fn listening(&self, _p: u16) -> bool { false }
    fn process_identity(&self, _pid: u32) -> Option<String> { None }
    fn stop_process_group(&self, _p: u32, _f: &dyn Fn() -> bool) -> Result<(), String> { Ok(()) }
    fn resolve_normal(&self, h: &Path, d: &Path, p: u16, g: Option<&str>, j: Option<&str>, l: Option<&str>, e: &HashMap<String, String>) -> Result<ResolveResult, String> {
        RealHostOps.resolve_normal(h, d, p, g, j, l, e)
    }
    fn authenticate(&self, u: &str) -> Result<(), String> { RealHostOps.authenticate(u) }
    fn candidate_urls(&self, log: &str, p: u16) -> Vec<String> { RealHostOps.candidate_urls(log, p) }
    fn remove_dir_all(&self, p: &Path) -> Result<(), String> { RealHostOps.remove_dir_all(p) }
    fn which(&self, name: &str, path: &str) -> Option<PathBuf> {
        if let Some(p) = self.which_override.lock().unwrap().get(name) {
            return Some(p.clone());
        }
        RealHostOps.which(name, path)
    }
    fn sleep(&self, _d: Duration) {}
}

fn write_tui_pkg(root: &Path, version: &str) {
    let pkg_dir = root.join("node_modules/@deepseek-harness-tui/dsh-tui");
    fs::create_dir_all(pkg_dir.join("lib")).unwrap();
    fs::write(pkg_dir.join("lib/cli.js"), "console.log('tui')\n").unwrap();
    atomic_json(
        &pkg_dir.join("package.json"),
        &json!({
            "name": TUI_PACKAGE,
            "version": version,
            "bin": { "dsh-tui": "lib/cli.js", "dst": "lib/cli.js" },
            "peerDependencies": { (CORE): ">=0.2.0" },
            "dsh": { "bundle": { "patch": "cordis.patch.yml" } }
        }),
    )
    .unwrap();
}

fn stream_install_hook() -> StreamHook {
    Arc::new(|_cmd, args, _cwd, _env| {
        // Profile sync: pnpm --dir <profile> add --save-exact <pkg>@<ver> ...
        if let Some(dir_idx) = args.iter().position(|a| a == "--dir") {
            if args.iter().any(|a| a == "add") {
                let dir = PathBuf::from(&args[dir_idx + 1]);
                let spec = args
                    .iter()
                    .find(|a| a.starts_with(&format!("{TUI_PACKAGE}@")))
                    .cloned()
                    .unwrap_or_default();
                let version = spec
                    .rsplit('@')
                    .next()
                    .unwrap_or("0.21.0")
                    .to_string();
                write_tui_pkg(&dir, &version);
            }
            return Ok(());
        }
        let prefix_idx = args.iter().position(|a| a == "--prefix");
        if args.first().map(String::as_str) != Some("install") || prefix_idx.is_none() {
            return Ok(());
        }
        let prefix = PathBuf::from(&args[prefix_idx.unwrap() + 1]);
        let is_stage = args.iter().any(|a| a.starts_with(&format!("{TUI_PACKAGE}@")));
        let version = if is_stage {
            args.iter()
                .find(|a| a.starts_with(&format!("{TUI_PACKAGE}@")))
                .and_then(|s| s.rsplit('@').next())
                .unwrap_or("0.21.0")
                .to_string()
        } else {
            let data: Value = read_json(&prefix.join("package.json")).unwrap_or(json!({}));
            data["dependencies"][TUI_PACKAGE]
                .as_str()
                .unwrap_or("0.21.0")
                .to_string()
        };
        write_tui_pkg(&prefix, &version);
        Ok(())
    })
}

struct Fixture {
    root: PathBuf,
    host: MockHost,
    manager: Maintenance<MockHost>,
    old_entry: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let raw = std::env::temp_dir().join(format!("dsh-tui-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&raw).unwrap();
        let root = fs::canonicalize(&raw).unwrap();
        let host = MockHost::default();

        // kernel fixture
        let core_lib = root.join("core/lib");
        fs::create_dir_all(&core_lib).unwrap();
        fs::write(core_lib.join("bin.js"), "console.log('core')\n").unwrap();
        atomic_json(&root.join("core/package.json"), &json!({"name": CORE, "version": "0.3.0-rc.1"})).unwrap();

        // pre-existing global tui 0.20.0 with bin launchers
        let global_root = root.join("global");
        write_tui_pkg(&global_root, "0.20.0");
        let old_entry = global_root.join("node_modules/@deepseek-harness-tui/dsh-tui/lib/cli.js");
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        symlink(&old_entry, bin.join("dsh-tui")).unwrap();
        symlink(&old_entry, bin.join("dst")).unwrap();
        symlink(core_lib.join("bin.js"), bin.join("dsh")).unwrap();

        let config = Config {
            home: root.to_string_lossy().into_owned(),
            port: 3080,
            management_home: Some(root.join("manager").to_string_lossy().into_owned()),
            core_executable: Some(bin.join("dsh").to_string_lossy().into_owned()),
            tui_executable: Some(bin.join("dsh-tui").to_string_lossy().into_owned()),
            ..Default::default()
        };
        let manager = Maintenance::with_host(config, host.clone()).unwrap();
        host.which_override.lock().unwrap().insert("npm".into(), PathBuf::from("npm"));
        host.which_override.lock().unwrap().insert("dsh-tui".into(), bin.join("dsh-tui"));
        host.which_override.lock().unwrap().insert("dst".into(), bin.join("dst"));
        host.which_override.lock().unwrap().insert("node".into(), PathBuf::from("/usr/bin/node"));
        host.which_override.lock().unwrap().insert("pnpm".into(), PathBuf::from("/usr/bin/pnpm"));
        host.which_override.lock().unwrap().insert("dsh".into(), bin.join("dsh"));
        *host.stream_hook.lock().unwrap() = Some(stream_install_hook());
        *host.capture_hook.lock().unwrap() = Some(Arc::new(|_cmd, args| {
            if args.first().map(String::as_str) == Some("--version") {
                Ok("v24.0.0\n".into())
            } else {
                Err(RunError::Failed("unexpected".into()))
            }
        }));
        Self { root, host, manager, old_entry }
    }

    fn link_target(&self, name: &str) -> PathBuf {
        fs::read_link(self.root.join("bin").join(name)).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.root); }
}

#[test]
fn install_tui_switches_launchers_and_profile() {
    let f = Fixture::new();
    let inv0 = f.manager.tui_inventory();
    assert_eq!(inv0.current.as_ref().map(|c| c.version.as_str()), Some("0.20.0"));

    f.manager.install_tui("0.21.0").unwrap();

    let target = f.link_target("dsh-tui");
    assert!(target.to_string_lossy().contains("0.21.0-"), "{target:?}");
    let dst_target = f.link_target("dst");
    assert!(dst_target.to_string_lossy().contains("0.21.0-"), "{dst_target:?}");

    let profile: Value = read_json(&f.root.join(".dsh/profiles/dsh-tui/package.json")).unwrap();
    assert_eq!(profile["dependencies"][TUI_PACKAGE], "0.21.0");
    assert!(profile["dsh"]["profile"]["bundles"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str() == Some(TUI_PACKAGE)));

    let selection: Value = read_json(&f.manager.tui_state_dir().join("tui-selection.json")).unwrap();
    assert_eq!(selection["version"], "0.21.0");
    assert_eq!(selection["originalEntry"], json!(f.old_entry.to_string_lossy()));

    let inv = f.manager.tui_inventory();
    assert_eq!(inv.alignment, TuiAlignment::Aligned);
    assert_eq!(inv.managed_version.as_deref(), Some("0.21.0"));
    assert_eq!(inv.original_global_version.as_deref(), Some("0.20.0"));
    assert_eq!(inv.compat.as_ref().map(|c| c.status), Some(RangeStatus::Match));
    assert_eq!(inv.versions.len(), 2);
}

#[test]
fn install_tui_failure_keeps_existing_launchers() {
    let f = Fixture::new();
    let before = f.link_target("dsh-tui");
    *f.host.stream_hook.lock().unwrap() = Some(Arc::new(|_c, _a, _cwd, _e| {
        Err(RunError::Failed("boom".into()))
    }));
    let err = f.manager.install_tui("0.21.0").unwrap_err();
    assert!(err.contains("boom"), "{err}");
    assert_eq!(f.link_target("dsh-tui"), before);
    let versions = f.manager.tui_state_dir().join("versions");
    let count = fs::read_dir(&versions).map(|d| d.count()).unwrap_or(0);
    assert_eq!(count, 0);
}

#[test]
fn install_tui_etarget_retries_with_fresh_cache() {
    let f = Fixture::new();
    let attempts = Arc::new(Mutex::new(0));
    let attempts2 = attempts.clone();
    let inner = stream_install_hook();
    *f.host.stream_hook.lock().unwrap() = Some(Arc::new(move |cmd, args, cwd, env| {
        let is_stage = args.iter().any(|a| a.starts_with(&format!("{TUI_PACKAGE}@")));
        if is_stage {
            let mut n = attempts2.lock().unwrap();
            *n += 1;
            if *n == 1 {
                return Err(RunError::Failed(
                    "npm error code ETARGET\nnpm error notarget No matching version found for @deepseek-harness-tui/dsh-tui@0.21.0."
                        .into(),
                ));
            }
        }
        inner(cmd, args, cwd, env)
    }));
    f.manager.install_tui("0.21.0").unwrap();
    assert!(*attempts.lock().unwrap() >= 2);
}

#[test]
fn switch_and_align_sync_profile() {
    let f = Fixture::new();
    f.manager.install_tui("0.21.0").unwrap();
    f.manager.install_tui("0.22.0").unwrap();

    f.manager.switch_tui("0.21.0", None).unwrap();
    let profile: Value = read_json(&f.root.join(".dsh/profiles/dsh-tui/package.json")).unwrap();
    assert_eq!(profile["dependencies"][TUI_PACKAGE], "0.21.0");
    assert!(f.link_target("dsh-tui").to_string_lossy().contains("0.21.0-"));

    // tamper profile to a different exact version -> misaligned
    let mut data: Value = read_json(&f.root.join(".dsh/profiles/dsh-tui/package.json")).unwrap();
    data["dependencies"][TUI_PACKAGE] = json!("0.22.0");
    atomic_json(&f.root.join(".dsh/profiles/dsh-tui/package.json"), &data).unwrap();
    assert_eq!(f.manager.tui_inventory().alignment, TuiAlignment::Misaligned);

    f.manager.align_tui().unwrap();
    let profile: Value = read_json(&f.root.join(".dsh/profiles/dsh-tui/package.json")).unwrap();
    assert_eq!(profile["dependencies"][TUI_PACKAGE], "0.21.0");
    assert_eq!(f.manager.tui_inventory().alignment, TuiAlignment::Aligned);
}

#[test]
fn uninstall_guards_current_and_redirects_and_keeps_data() {
    let f = Fixture::new();
    f.manager.install_tui("0.21.0").unwrap();
    f.manager.install_tui("0.22.0").unwrap();
    let inv = f.manager.tui_inventory();
    let current = inv.current.clone().unwrap();
    let old = inv.versions.iter().find(|v| v.version == "0.21.0").unwrap().clone();

    // user data must survive
    let session = f.root.join(".dsh/storages/session.json");
    atomic_json(&session, &json!({"keep": true})).unwrap();

    let err = f.manager.uninstall_tui(&current.version, &current.entry).unwrap_err();
    assert!(err.contains("不能卸载当前使用的 dsh-tui"), "{err}");

    // redirect guard: managed folder replaced by a symlink to outside
    let folder = Path::new(&old.root).ancestors().nth(3).unwrap().to_path_buf();
    let outside = f.root.join("outside-tui");
    fs::rename(&folder, &outside).unwrap();
    symlink(&outside, &folder).unwrap();
    assert!(f.manager.uninstall_tui(&old.version, &old.entry).is_err());
    assert!(outside.join("ready.json").exists());
    fs::remove_file(&folder).unwrap();
    fs::rename(&outside, &folder).unwrap();

    f.manager.uninstall_tui(&old.version, &old.entry).unwrap();
    let data: Value = read_json(&session).unwrap();
    assert_eq!(data["keep"], true);
    let inv2 = f.manager.tui_inventory();
    assert!(inv2.versions.iter().all(|v| v.version != "0.21.0"));
}

#[test]
fn inventory_versions_include_native_global_current() {
    let f = Fixture::new();
    let inv = f.manager.tui_inventory();
    assert_eq!(inv.versions.len(), 1);
    assert_eq!(inv.versions[0].version, "0.20.0");
    assert!(inv.versions[0].current);
}

#[test]
fn profile_version_is_installed_copy_not_declared_spec() {
    let f = Fixture::new();
    f.manager.install_tui("0.21.0").unwrap();
    let installed = f
        .root
        .join(".dsh/profiles/dsh-tui/node_modules/@deepseek-harness-tui/dsh-tui/package.json");
    let mut data: Value = read_json(&installed).unwrap();
    data["version"] = json!("0.19.0");
    atomic_json(&installed, &data).unwrap();

    let inv = f.manager.tui_inventory();
    assert_eq!(inv.profile_spec.as_deref(), Some("0.21.0"));
    assert_eq!(inv.profile_version.as_deref(), Some("0.19.0"));
    assert_eq!(inv.alignment, TuiAlignment::Misaligned);
}

#[test]
fn compat_prefers_profile_runtime_over_global_launcher() {
    let f = Fixture::new();
    f.manager.install_tui("0.21.0").unwrap();
    let installed = f
        .root
        .join(".dsh/profiles/dsh-tui/node_modules/@deepseek-harness-tui/dsh-tui/package.json");
    let mut data: Value = read_json(&installed).unwrap();
    data["peerDependencies"][CORE] = json!(">=99.0.0");
    atomic_json(&installed, &data).unwrap();

    let inv = f.manager.tui_inventory();
    let compat = inv.compat.expect("compat present");
    assert_eq!(compat.status, RangeStatus::Mismatch);
    assert_eq!(compat.version.as_deref(), Some("0.21.0"));
    assert!(
        compat.entry.as_deref().unwrap_or_default().contains("profiles/dsh-tui"),
        "{:?}",
        compat.entry
    );
    assert_eq!(
        f.manager.tui_compat_for("0.3.0-rc.1").unwrap().status,
        RangeStatus::Mismatch
    );
    let report = f.manager.tui_doctor();
    let check = report.checks.iter().find(|c| c.name == "compat").unwrap();
    assert!(check.detail.contains("profiles/dsh-tui"), "{}", check.detail);
    assert!(!check.ok);
}

#[test]
fn safe_launch_prefers_compatible_profile_copy_via_node() {
    let f = Fixture::new();
    f.manager.install_tui("0.21.0").unwrap();
    let inv = f.manager.tui_inventory();
    let cur_root = PathBuf::from(&inv.current.as_ref().unwrap().root);
    let mut data: Value = read_json(&cur_root.join("package.json")).unwrap();
    data["peerDependencies"][CORE] = json!(">=99.0.0");
    atomic_json(&cur_root.join("package.json"), &data).unwrap();

    let plan = f.manager.prepare_tui_launch(true).unwrap();
    assert_eq!(plan.version.as_deref(), Some("0.21.0"));
    assert_eq!(plan.command, "/usr/bin/node");
    assert_eq!(plan.args.len(), 1);
    assert!(plan.args[0].contains("profiles/dsh-tui"), "{}", plan.args[0]);
}

#[test]
fn doctor_credentials_file_is_presence_only() {
    let f = Fixture::new();
    let secret_a = "testsecretvalue-a";
    let secret_b = "testsecretvalue-b";
    fs::create_dir_all(f.root.join(".dsh")).unwrap();
    fs::write(
        f.root.join(".dsh/.credentials.yaml"),
        format!("api_key: {secret_a}\nother_token: {secret_b}\nnested:\n  inner: {secret_a}\n"),
    )
    .unwrap();

    let report = f.manager.tui_doctor();
    assert!(report.ui_key_configured);
    assert!(report.key_sources.iter().any(|s| s == ".credentials.yaml"));
    let serialized = serde_json::to_string(&report).unwrap();
    assert!(!serialized.contains(secret_a), "{serialized}");
    assert!(!serialized.contains(secret_b), "{serialized}");
    let check = report
        .checks
        .iter()
        .find(|c| c.name == "credentials_file")
        .expect("credentials_file check");
    assert!(check.ok);
    assert!(check.detail.contains("api_key"), "{}", check.detail);
    assert!(!check.detail.contains(secret_a));
}

#[test]
fn sync_profile_uses_pnpm_and_declares_base_bundle() {
    let f = Fixture::new();
    f.manager.install_tui("0.21.0").unwrap();

    let streams = f.host.streams.lock().unwrap().clone();
    let profile = f.root.join(".dsh/profiles/dsh-tui");
    let profile_str = profile.to_string_lossy().into_owned();
    let expected_arg = format!("{TUI_PACKAGE}@0.21.0");
    assert!(
        streams.iter().any(|(cmd, args)| {
            cmd.contains("pnpm")
                && args.iter().any(|a| a == "--dir")
                && args.windows(2).any(|w| w[0] == "--dir" && w[1] == profile_str)
                && args.iter().any(|a| a == "add")
                && args.iter().any(|a| a == "--save-exact")
                && args.iter().any(|a| a == &expected_arg)
                && args.iter().any(|a| a == "--yes")
                && args.iter().any(|a| a == "--config.interactive=false")
                && args.iter().any(|a| a == "--config.confirm-modules-purge=false")
                && args.iter().any(|a| a == "--reporter=append-only")
        }),
        "expected pnpm profile sync in streams"
    );
    assert!(
        !streams.iter().any(|(cmd, args)| {
            cmd.contains("npm")
                && args.windows(2).any(|w| w[0] == "--prefix" && w[1] == profile_str)
        }),
        "npm was used on profiles/dsh-tui"
    );

    let profile_pkg: Value = read_json(&profile.join("package.json")).unwrap();
    let bundles = profile_pkg["dsh"]["profile"]["bundles"]
        .as_array()
        .expect("bundles");
    assert!(bundles.iter().any(|v| v.as_str() == Some("@deepseek-ai/dsh-base")));
    assert!(bundles.iter().any(|v| v.as_str() == Some(TUI_PACKAGE)));
}

#[test]
fn safe_launch_is_isolated_and_doctor_hides_secrets() {
    let f = Fixture::new();
    f.manager.install_tui("0.21.0").unwrap();
    fs::write(f.root.join(".dsh/cordis.patch.yml"), "user secret patch").unwrap();
    f.manager.set_env("NODE_OPTIONS", "--require untrusted");
    f.manager.set_env("DEEPSEEK_API_KEY", "sk-do-not-print-this");

    let normal = f.manager.prepare_tui_launch(false).unwrap();
    assert_eq!(normal.command, f.root.join("bin/dsh-tui").to_string_lossy());
    assert_eq!(normal.dsh_home, f.root.join(".dsh").to_string_lossy());
    assert_eq!(normal.version.as_deref(), Some("0.21.0"));

    let plan = f.manager.prepare_tui_launch(true).unwrap();
    let clean = PathBuf::from(&plan.dsh_home);
    assert!(clean.starts_with(f.manager.state.join("safe-runs")), "{clean:?}");
    assert!(clean.file_name().unwrap().to_string_lossy().starts_with("tui-session-"));
    assert!(!clean.join("cordis.patch.yml").exists());
    assert!(!plan.env.contains_key("NODE_OPTIONS"));
    assert_eq!(plan.env["DSH_HOME"], plan.dsh_home);
    let linked = clean.join("profiles/dsh-tui/node_modules/@deepseek-harness-tui/dsh-tui");
    assert!(linked.is_dir(), "offline bundle link missing: {linked:?}");
    let safe_pkg: Value = read_json(&clean.join("profiles/dsh-tui/package.json")).unwrap();
    let bundles = safe_pkg["dsh"]["profile"]["bundles"]
        .as_array()
        .expect("bundles array");
    assert!(bundles.iter().any(|v| v.as_str() == Some("@deepseek-ai/dsh-base")));
    assert!(bundles.iter().any(|v| v.as_str() == Some(TUI_PACKAGE)));
    // Safe launch goes through node with the entry script as the sole
    // argument (no reliance on the executable bit / shebang).
    assert_eq!(plan.command, "/usr/bin/node");
    assert_eq!(plan.args.len(), 1);
    assert!(plan.args[0].ends_with("lib/cli.js"), "{}", plan.args[0]);

    let report = f.manager.tui_doctor();
    assert!(report.ui_key_configured);
    assert!(report.key_sources.iter().any(|s| s == "DEEPSEEK_API_KEY"));
    assert_eq!(report.node_version.as_deref(), Some("24.0.0"));
    assert_eq!(report.dsh_version.as_deref(), Some("0.3.0-rc.1"));
    let serialized = serde_json::to_string(&report).unwrap();
    assert!(!serialized.contains("sk-do-not-print-this"), "{serialized}");
    assert!(report.checks.iter().all(|c| !c.detail.contains("sk-do-not-print")));
}
