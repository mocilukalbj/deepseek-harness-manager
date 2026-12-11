use dsh_core::backend::ResolveResult;
use dsh_core::process::{atomic_json, read_json, RunError};
use dsh_core::validation::{CORE};
use dsh_core::{Config, CoreMeta, HostOps, Maintenance, RealHostOps, Request, SpawnedChild};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type StreamHook = Arc<dyn Fn(&str, &[String], Option<&Path>, &HashMap<String, String>) -> Result<(), RunError> + Send + Sync>;
type RemoveHook = Arc<dyn Fn(&Path) -> Result<(), String> + Send + Sync>;

#[derive(Clone, Default)]
struct UninstallMockHost {
    listening_ports: Arc<Mutex<Vec<u16>>>,
    streams: Arc<Mutex<Vec<(String, Vec<String>)>>>,
    stream_hook: Arc<Mutex<Option<StreamHook>>>,
    remove_hook: Arc<Mutex<Option<RemoveHook>>>,
    stop_normal_count: Arc<Mutex<usize>>,
    stop_normal_hook: Arc<Mutex<Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>>>>,
}

impl HostOps for UninstallMockHost {
    fn run_capture(
        &self,
        cmd: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &HashMap<String, String>,
        timeout: Duration,
    ) -> Result<String, RunError> {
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
            .push((cmd.to_string(), args.to_vec()));
        if cmd == "systemctl" && args.get(1).map(String::as_str) == Some("stop") {
            *self.stop_normal_count.lock().unwrap() += 1;
            if let Some(hook) = self.stop_normal_hook.lock().unwrap().clone() {
                return hook().map_err(RunError::Failed);
            }
            return Ok(());
        }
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
        RealHostOps.spawn_detached(cmd, args, cwd, env, log_path)
    }

    fn listening(&self, port: u16) -> bool {
        self.listening_ports.lock().unwrap().contains(&port)
    }

    fn process_identity(&self, pid: u32) -> Option<String> {
        RealHostOps.process_identity(pid)
    }

    fn stop_process_group(&self, pid: u32, is_alive: &dyn Fn() -> bool) -> Result<(), String> {
        RealHostOps.stop_process_group(pid, is_alive)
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

    fn authenticate(&self, url: &str) -> Result<(), String> {
        RealHostOps.authenticate(url)
    }

    fn candidate_urls(&self, log: &str, port: u16) -> Vec<String> {
        RealHostOps.candidate_urls(log, port)
    }

    fn remove_dir_all(&self, path: &Path) -> Result<(), String> {
        if let Some(hook) = self.remove_hook.lock().unwrap().clone() {
            return hook(path);
        }
        RealHostOps.remove_dir_all(path)
    }

    fn which(&self, name: &str, path_env: &str) -> Option<PathBuf> {
        RealHostOps.which(name, path_env)
    }

    fn sleep(&self, _duration: Duration) {}
}

struct UninstallFixture {
    root: PathBuf,
    link: PathBuf,
    host: UninstallMockHost,
    manager: Maintenance<UninstallMockHost>,
    current: CoreMeta,
    old: CoreMeta,
    selection: PathBuf,
    data: PathBuf,
    profile: PathBuf,
}

impl UninstallFixture {
    fn new() -> Self {
        let raw_root = std::env::temp_dir().join(format!("dsh-uninstall-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&raw_root).unwrap();
        let root = fs::canonicalize(&raw_root).unwrap();
        let link = root.join("bin/dsh");
        let config = Config {
            home: root.to_string_lossy().into_owned(),
            port: 13089,
            management_home: Some(root.join("manager").to_string_lossy().into_owned()),
            core_executable: Some(link.to_string_lossy().into_owned()),
            journal_unit: Some("dsh-uninstall-test.service".into()),
            ..Default::default()
        };
        let host = UninstallMockHost::default();
        let manager = Maintenance::with_host(config, host.clone()).unwrap();

        let current = Self::make_managed_in(&manager, "0.1.7-rc.2", "current");
        let old = Self::make_managed_in(&manager, "0.1.5-rc.1", "old");
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(&current.entry, &link).unwrap();

        let selection = manager.state.join("selection.json");
        atomic_json(
            &selection,
            &json!({
                "activationPath": link.to_string_lossy(),
                "originalEntry": old.entry,
                "version": current.version
            }),
        )
        .unwrap();

        let data = root.join(".dsh/storages/session.json");
        atomic_json(&data, &json!({"message": "keep my session"})).unwrap();
        let profile = root.join(".dsh/profiles/web/package.json");
        atomic_json(
            &profile,
            &json!({
                "dependencies": { "keep-plugin": "1.0.0" },
                "dsh": { "profile": { "bundles": ["keep-plugin"] } }
            }),
        )
        .unwrap();

        Self {
            root,
            link,
            host,
            manager,
            current,
            old,
            selection,
            data,
            profile,
        }
    }

    fn make_managed_in(
        manager: &Maintenance<UninstallMockHost>,
        version: &str,
        suffix: &str,
    ) -> CoreMeta {
        let folder = manager.state.join("kernels").join(format!("{version}-{suffix}"));
        let entry = folder.join("node_modules/@deepseek-ai/dsh/lib/bin.js");
        fs::create_dir_all(entry.parent().unwrap()).unwrap();
        fs::write(&entry, format!("console.log({});", json!(version))).unwrap();
        atomic_json(
            &entry.parent().unwrap().parent().unwrap().join("package.json"),
            &json!({"name": CORE, "version": version, "bin": {"dsh": "lib/bin.js"}}),
        )
        .unwrap();
        atomic_json(
            &folder.join("package.json"),
            &json!({"name": "dsh-shell-runtime", "private": true, "dependencies": { (CORE): version }}),
        )
        .unwrap();
        atomic_json(
            &folder.join("ready.json"),
            &json!({"entry": entry.to_string_lossy(), "version": version}),
        )
        .unwrap();
        manager.core_at(&entry).unwrap()
    }

    fn make_global(&mut self) -> CoreMeta {
        let prefix = self.root.join("npm");
        let entry = prefix.join("lib/node_modules/@deepseek-ai/dsh/lib/bin.js");
        fs::create_dir_all(entry.parent().unwrap()).unwrap();
        fs::write(&entry, "console.log(\"old\");").unwrap();
        let script = format!("touch {}", self.root.join("unexpected-script").display());
        atomic_json(
            &entry.parent().unwrap().parent().unwrap().join("package.json"),
            &json!({
                "name": CORE,
                "version": "0.1.5-rc.1",
                "bin": { "dsh": "lib/bin.js" },
                "scripts": { "uninstall": script }
            }),
        )
        .unwrap();
        self.link = prefix.join("bin/dsh");
        fs::create_dir_all(self.link.parent().unwrap()).unwrap();
        symlink(&self.current.entry, &self.link).unwrap();
        self.manager.config.core_executable = Some(self.link.to_string_lossy().into_owned());
        atomic_json(
            &self.selection,
            &json!({
                "activationPath": self.link.to_string_lossy(),
                "originalEntry": entry.to_string_lossy(),
                "version": self.current.version
            }),
        )
        .unwrap();
        self.manager.core_at(&entry).unwrap()
    }

    fn uninstall(&self, core: &CoreMeta) -> Result<String, String> {
        match self.manager.dispatch(Request::UninstallCore {
            version: core.version.clone(),
            entry: core.entry.clone(),
        })? {
            dsh_core::Response::Message(m) => Ok(m.message),
            _ => unreachable!(),
        }
    }
}

impl Drop for UninstallFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn managed_removal_preserves_active_runtime_user_data_and_plugins() {
    let f = UninstallFixture::new();
    let before = fs::read(&f.profile).unwrap();
    let msg = f.uninstall(&f.old).unwrap();
    let old_folder = Path::new(&f.old.root).ancestors().nth(3).unwrap();
    assert!(!old_folder.exists());
    assert!(Path::new(&f.current.entry).exists());
    assert_eq!(
        fs::canonicalize(&f.link).unwrap(),
        fs::canonicalize(&f.current.entry).unwrap()
    );
    assert_eq!(fs::read(&f.profile).unwrap(), before);
    assert_eq!(
        read_json::<Value>(&f.data).unwrap(),
        json!({"message": "keep my session"})
    );
    assert!(read_json::<Value>(&f.selection).unwrap().get("originalEntry").is_none());
    assert!(msg.contains("已卸载"));
    assert_eq!(*f.host.stop_normal_count.lock().unwrap(), 1);
    assert_eq!(f.manager.inventory().cores.len(), 1);
}

#[test]
fn current_runtime_is_protected_before_stopping() {
    let f = UninstallFixture::new();
    let err = f.uninstall(&f.current).unwrap_err();
    assert!(err.contains("当前使用"));
    assert_eq!(*f.host.stop_normal_count.lock().unwrap(), 0);
    assert!(Path::new(&f.current.entry).exists());
}

#[test]
fn same_version_installations_are_targeted_by_entry() {
    let f = UninstallFixture::new();
    let duplicate = UninstallFixture::make_managed_in(&f.manager, &f.current.version, "duplicate");
    f.uninstall(&duplicate).unwrap();
    assert!(Path::new(&f.current.entry).exists());
    assert!(!Path::new(&duplicate.entry).exists());
    assert!(Path::new(&f.old.entry).exists());
}

#[test]
fn switch_same_version_targets_the_selected_installation() {
    let f = UninstallFixture::new();
    let duplicate = UninstallFixture::make_managed_in(&f.manager, &f.current.version, "duplicate");
    f.manager
        .dispatch(Request::SwitchCore {
            version: duplicate.version.clone(),
            entry: Some(duplicate.entry.clone()),
        })
        .unwrap();
    assert_eq!(
        fs::canonicalize(&f.link).unwrap(),
        fs::canonicalize(&duplicate.entry).unwrap()
    );
}

#[test]
fn unregistered_or_stale_targets_are_rejected() {
    let f = UninstallFixture::new();
    for (entry, version) in [
        ("/tmp/unknown-core/lib/bin.js", "0.1.5-rc.1"),
        (f.old.entry.as_str(), "9.9.9"),
        ("../kernel", "0.1.5-rc.1"),
    ] {
        assert!(f
            .manager
            .dispatch(Request::UninstallCore {
                entry: entry.into(),
                version: version.into(),
            })
            .is_err());
    }
    assert!(Path::new(&f.old.entry).exists());
    assert_eq!(*f.host.stop_normal_count.lock().unwrap(), 0);
}

#[test]
fn failed_stop_preserves_installation_and_selection() {
    let f = UninstallFixture::new();
    let before = fs::read(&f.selection).unwrap();
    *f.host.stop_normal_hook.lock().unwrap() = Some(Arc::new(|| Err("cannot stop".into())));
    let err = f.uninstall(&f.old).unwrap_err();
    assert!(err.contains("cannot stop"));
    assert!(Path::new(&f.old.entry).exists());
    assert_eq!(fs::read(&f.selection).unwrap(), before);
}

#[test]
fn newly_activated_target_is_rechecked_before_deletion() {
    let f = UninstallFixture::new();
    let link = f.link.clone();
    let old_entry = f.old.entry.clone();
    *f.host.stop_normal_hook.lock().unwrap() = Some(Arc::new(move || {
        fs::remove_file(&link).unwrap();
        symlink(&old_entry, &link).unwrap();
        Ok(())
    }));
    let err = f.uninstall(&f.old).unwrap_err();
    assert!(err.contains("当前使用"));
    assert!(Path::new(&f.old.entry).exists());
}

#[test]
fn unowned_safe_port_blocks_deletion() {
    let f = UninstallFixture::new();
    f.host.listening_ports.lock().unwrap().push(f.manager.safe_port);
    let err = f.uninstall(&f.old).unwrap_err();
    assert!(err.contains("端口仍被占用"));
    assert!(Path::new(&f.old.entry).exists());
}

#[test]
fn symlinked_installation_cannot_delete_outside_managed_directory() {
    let f = UninstallFixture::new();
    let folder = Path::new(&f.old.root).ancestors().nth(3).unwrap().to_path_buf();
    let outside = f.root.join("outside");
    fs::rename(&folder, &outside).unwrap();
    symlink(&outside, &folder).unwrap();
    assert!(f.uninstall(&f.old).is_err());
    assert!(outside.join("ready.json").exists());
}

#[test]
fn invalid_installation_record_is_not_removable() {
    let f = UninstallFixture::new();
    let folder = Path::new(&f.old.root).ancestors().nth(3).unwrap().to_path_buf();
    atomic_json(
        &folder.join("package.json"),
        &json!({"name": "other-project", "dependencies": { (CORE): f.old.version }}),
    )
    .unwrap();
    let rows = f.manager.inventory().cores;
    let old_row = rows.iter().find(|c| c.entry == f.old.entry).unwrap();
    assert!(!old_row.can_uninstall);
    let err = f.uninstall(&f.old).unwrap_err();
    assert!(err.contains("安装记录"));
    assert_eq!(*f.host.stop_normal_count.lock().unwrap(), 0);
}

#[test]
fn data_inside_installation_is_protected() {
    let mut f = UninstallFixture::new();
    f.manager.dsh_home = PathBuf::from(&f.old.root).join("user-data");
    atomic_json(&f.manager.dsh_home.join("keep.json"), &json!({"keep": true})).unwrap();
    let err = f.uninstall(&f.old).unwrap_err();
    assert!(err.contains("用户数据"));
    assert!(f.manager.dsh_home.join("keep.json").exists());
}

#[test]
fn delete_failure_keeps_registration() {
    let f = UninstallFixture::new();
    let before = fs::read(&f.selection).unwrap();
    *f.host.remove_hook.lock().unwrap() = Some(Arc::new(|_| Err("read only".into())));
    let err = f.uninstall(&f.old).unwrap_err();
    assert!(err.contains("read only"));
    assert_eq!(fs::read(&f.selection).unwrap(), before);
}

#[test]
fn missing_active_kernel_still_allows_old_runtime_cleanup() {
    let f = UninstallFixture::new();
    fs::remove_file(&f.link).unwrap();
    f.uninstall(&f.old).unwrap();
    assert!(!Path::new(&f.old.entry).exists());
}

#[test]
fn npm_global_uninstall_restores_active_link_and_keeps_other_packages() {
    let mut f = UninstallFixture::new();
    let old = f.make_global();
    let prefix = Path::new(&old.root).ancestors().nth(4).unwrap().to_path_buf();
    let other = prefix.join("lib/node_modules/other-package/package.json");
    atomic_json(&other, &json!({"name": "other-package", "version": "1.0.0"})).unwrap();
    f.manager.set_env(
        "npm_config_cache",
        f.root.join("npm-cache").to_string_lossy().as_ref(),
    );

    let msg = f.uninstall(&old).unwrap();
    assert!(!Path::new(&old.root).exists());
    assert!(other.exists());
    assert!(f.data.exists());
    assert_eq!(
        fs::canonicalize(&f.link).unwrap(),
        fs::canonicalize(&f.current.entry).unwrap()
    );
    assert!(read_json::<Value>(&f.selection).unwrap().get("originalEntry").is_none());
    assert!(!f.root.join("unexpected-script").exists());
    let node = f.manager.tool("node").unwrap();
    let out = Command::new(node).arg(&f.link).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), f.current.version);
    assert!(msg.contains("已卸载"));
}

#[test]
fn npm_failure_restores_link_and_keeps_original_record() {
    let mut f = UninstallFixture::new();
    let old = f.make_global();
    let before = fs::read(&f.selection).unwrap();
    let link = f.link.clone();
    *f.host.stream_hook.lock().unwrap() = Some(Arc::new(move |_, _, _, _| {
        let _ = fs::remove_file(&link);
        Err(RunError::Failed("npm failed".into()))
    }));
    let err = f.uninstall(&old).unwrap_err();
    assert!(err.contains("npm failed"));
    assert_eq!(
        fs::canonicalize(&f.link).unwrap(),
        fs::canonicalize(&f.current.entry).unwrap()
    );
    assert_eq!(fs::read(&f.selection).unwrap(), before);
}

#[test]
fn unexpected_npm_bin_declaration_is_rejected() {
    let mut f = UninstallFixture::new();
    let old = f.make_global();
    let p = Path::new(&old.root).join("package.json");
    let mut data: Value = read_json(&p).unwrap();
    data["bin"]["other-tool"] = json!("lib/bin.js");
    atomic_json(&p, &data).unwrap();
    let err = f.uninstall(&old).unwrap_err();
    assert!(err.contains("入口声明异常"));
    assert_eq!(*f.host.stop_normal_count.lock().unwrap(), 0);
}

#[test]
fn changed_npm_entry_is_not_overwritten() {
    let mut f = UninstallFixture::new();
    let old = f.make_global();
    let link = f.link.clone();
    *f.host.stop_normal_hook.lock().unwrap() = Some(Arc::new(move || {
        fs::remove_file(&link).unwrap();
        symlink("/some/other/kernel", &link).unwrap();
        Ok(())
    }));
    let err = f.uninstall(&old).unwrap_err();
    assert!(err.contains("npm 入口发生变化"));
    assert!(f.host.streams.lock().unwrap().iter().all(|(cmd, _)| cmd != "npm"));
    assert_eq!(
        fs::read_link(&f.link).unwrap(),
        PathBuf::from("/some/other/kernel")
    );
}
