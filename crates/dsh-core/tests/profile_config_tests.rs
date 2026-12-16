use dsh_core::backend::ResolveResult;
use dsh_core::process::{atomic_json, read_json, RunError};
use dsh_core::profile_config::{
    parse_patch, ProfileConfigPriority, SharedConfigStatus, EMPTY_PATCH_BODY,
};
use dsh_core::{Config, HostOps, Maintenance, RealHostOps, SpawnedChild};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

type StreamHook = Arc<dyn Fn(&str, &[String]) -> Result<(), RunError> + Send + Sync>;

#[derive(Clone, Default)]
struct MockHost {
    streams: Arc<Mutex<Vec<(String, Vec<String>)>>>,
    stream_hook: Arc<Mutex<Option<StreamHook>>>,
    which_override: Arc<Mutex<HashMap<String, PathBuf>>>,
}

impl HostOps for MockHost {
    fn run_capture(&self, _c: &str, _a: &[String], _cwd: Option<&Path>, _e: &HashMap<String, String>, _t: Duration) -> Result<String, RunError> {
        Err(RunError::Failed("unexpected capture".into()))
    }
    fn run_streaming(&self, cmd: &str, args: &[String], _cwd: Option<&Path>, _e: &HashMap<String, String>, _t: Duration, _l: &Path) -> Result<(), RunError> {
        self.streams.lock().unwrap().push((cmd.to_string(), args.to_vec()));
        if let Some(hook) = self.stream_hook.lock().unwrap().clone() {
            return hook(cmd, args);
        }
        Ok(())
    }
    fn spawn_detached(&self, _c: &str, _a: &[String], _cwd: Option<&Path>, _e: &HashMap<String, String>, _l: &Path) -> Result<Box<dyn SpawnedChild>, String> {
        Err("spawn not used".into())
    }
    fn listening(&self, _p: u16) -> bool { false }
    fn process_identity(&self, _p: u32) -> Option<String> { None }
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

struct Fixture {
    root: PathBuf,
    host: MockHost,
    manager: Maintenance<MockHost>,
}

impl Fixture {
    fn new() -> Self {
        let raw = std::env::temp_dir().join(format!("dsh-profile-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&raw).unwrap();
        let root = fs::canonicalize(&raw).unwrap();
        let host = MockHost::default();
        host.which_override.lock().unwrap().insert("pnpm".into(), PathBuf::from("pnpm"));
        let config = Config {
            home: root.to_string_lossy().into_owned(),
            port: 3080,
            management_home: Some(root.join("manager").to_string_lossy().into_owned()),
            journal_unit: Some("dsh-web.service".to_string()),
            ..Default::default()
        };
        let manager = Maintenance::with_host(config, host.clone()).unwrap();
        Self { root, host, manager }
    }

    fn write_patch(&self, profile: &str, text: &str) {
        let dir = self.root.join(".dsh/profiles").join(profile);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("cordis.patch.yml"), text).unwrap();
    }

    fn read_patch(&self, profile: &str) -> String {
        fs::read_to_string(
            self.root.join(".dsh/profiles").join(profile).join("cordis.patch.yml"),
        )
        .unwrap()
    }

    fn shared(&self) -> PathBuf {
        self.root.join(".dsh/cordis.patch.yml")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.root); }
}

const WEB_PATCH: &str = "# web header\n- id: alpha\n  name: Alpha\n  handler: !!js function() { return 'web'; } # keep me\n- id: shared-block\n  value: web-version\n";
const TUI_PATCH: &str = "- id: shared-block\n  value: tui-version\n- id: gamma\n  name: Gamma\n  handler: !!js ({ enabled: true })\n";

// Root insert block as found in real user profiles: nested items with
// a secret-looking config value, a comment and a !!js handler.
const WEB_INSERT_PATCH: &str = "# web header\n- insert:\n    - id: mcp-github\n      name: \"@deepseek-ai/dsh-mcp-client\"\n      config:\n        headers:\n          Authorization: Bearer WEB-SECRET-TOKEN\n      handler: !!js function() { return 'keep'; } # keep me\n    - id: mcp-other\n      value: other-web\n- id: alpha\n  value: web-version\n";

fn streams_stopped_normal(f: &Fixture) -> bool {
    f.host
        .streams
        .lock()
        .unwrap()
        .iter()
        .any(|(cmd, args)| cmd == "systemctl" && args.iter().any(|a| a == "stop"))
}

fn seed_conflict(f: &Fixture) {
    f.write_patch("web", WEB_PATCH);
    f.write_patch("dsh-tui", TUI_PATCH);
}

// Shared insert block written with 4-space dash indent.
const INDENTED_SHARED_WEB: &str = "- insert:\n    - id: a\n      value: shared-a\n    - id: b\n      value: shared-b\n- id: alpha\n  value: 1\n";

fn seed_indented_shared(f: &Fixture) {
    f.write_patch("web", INDENTED_SHARED_WEB);
    f.write_patch("dsh-tui", "- id: gamma\n  value: 1\n");
    f.manager
        .unify_profile_config(ProfileConfigPriority::WebFirst)
        .unwrap();
}

#[test]
fn parse_preserves_js_comments_and_format() {
    let parsed = parse_patch(WEB_PATCH).unwrap();
    assert_eq!(parsed.blocks.len(), 2);
    assert_eq!(parsed.blocks[0].id.as_deref(), Some("alpha"));
    assert_eq!(parsed.blocks[0].name.as_deref(), Some("Alpha"));
    assert!(parsed.blocks[0].raw.contains("!!js function()"));
    assert!(parsed.blocks[0].raw.contains("# keep me"));
    // lossless round trip
    assert_eq!(parsed.render(), WEB_PATCH);

    assert_eq!(parse_patch("").unwrap().blocks.len(), 0);
    assert_eq!(parse_patch("[]\n").unwrap().blocks.len(), 0);
    assert_eq!(parse_patch("# only a comment\n").unwrap().blocks.len(), 0);
    assert!(parse_patch("foo: bar\n").is_err());
    assert!(parse_patch("- id: a\n\tbad: tab\n").is_err());
    assert!(parse_patch("  - id: indented\n").is_err());
}

#[test]
fn unify_web_first_merges_backs_up_and_resets_profiles() {
    let f = Fixture::new();
    seed_conflict(&f);

    f.manager.unify_profile_config(ProfileConfigPriority::WebFirst).unwrap();

    let shared_text = fs::read_to_string(f.shared()).unwrap();
    let shared = parse_patch(&shared_text).unwrap();
    let ids: Vec<&str> = shared.blocks.iter().filter_map(|b| b.id.as_deref()).collect();
    assert_eq!(ids, vec!["alpha", "shared-block", "gamma"]);
    assert!(shared_text.contains("value: web-version"));
    assert!(!shared_text.contains("tui-version"));
    assert!(shared_text.contains("!!js function()"));
    assert!(shared_text.contains("# web header"));

    let mode = fs::metadata(f.shared()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    for profile in ["web", "dsh-tui"] {
        let reset = f.read_patch(profile);
        assert_eq!(reset, EMPTY_PATCH_BODY);
        assert!(reset.starts_with("[]\n"));
        assert_eq!(parse_patch(&reset).unwrap().blocks.len(), 0);
        let dir = f.root.join(".dsh/profiles").join(profile);
        let backups: Vec<PathBuf> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.to_string_lossy().contains(".bak-"))
            .collect();
        assert_eq!(backups.len(), 1, "{profile} backups: {backups:?}");
        let backup_mode = fs::metadata(&backups[0]).unwrap().permissions().mode();
        assert_eq!(backup_mode & 0o777, 0o600);
    }
    let web_backup_content = fs::read_to_string(
        fs::read_dir(f.root.join(".dsh/profiles/web"))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.to_string_lossy().contains(".bak-"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(web_backup_content, WEB_PATCH);

    let status = f.manager.shared_config_status().unwrap();
    assert_eq!(status.status, SharedConfigStatus::Unified);
    assert_eq!(status.shared_count, 3);
}

#[test]
fn unify_tui_first_wins_conflicts() {
    let f = Fixture::new();
    seed_conflict(&f);
    f.manager.unify_profile_config(ProfileConfigPriority::TuiFirst).unwrap();
    let shared_text = fs::read_to_string(f.shared()).unwrap();
    assert!(shared_text.contains("value: tui-version"));
    assert!(!shared_text.contains("value: web-version"));
}

#[test]
fn unify_without_id_fails_closed() {
    let f = Fixture::new();
    f.write_patch("web", "- name: NoId\n  value: 1\n");
    let err = f.manager.unify_profile_config(ProfileConfigPriority::WebFirst).unwrap_err();
    assert!(err.contains("缺少 id"), "{err}");
    assert!(!f.shared().exists());
    // Validation failure must not stop the running normal backend.
    assert!(!streams_stopped_normal(&f), "校验失败不应停止后端");
}

#[test]
fn unify_duplicate_non_insert_id_fails_closed_without_stopping() {
    let f = Fixture::new();
    f.write_patch("web", "- id: alpha\n  value: 1\n- id: alpha\n  value: 2\n");
    let err = f.manager.unify_profile_config(ProfileConfigPriority::WebFirst).unwrap_err();
    assert!(err.contains("重复 id"), "{err}");
    assert!(!f.shared().exists());
    assert!(!streams_stopped_normal(&f), "校验失败不应停止后端");
}

#[test]
fn drift_detection_and_separate_and_empty() {
    let f = Fixture::new();
    assert_eq!(f.manager.shared_config_status().unwrap().status, SharedConfigStatus::Empty);

    seed_conflict(&f);
    let separate = f.manager.shared_config_status().unwrap();
    assert_eq!(separate.status, SharedConfigStatus::Separate);
    assert_eq!(separate.web_count, 2);
    assert_eq!(separate.tui_count, 2);
    assert!(separate.only_in_web.iter().any(|i| i == "alpha"));
    assert!(separate.only_in_tui.iter().any(|i| i == "gamma"));

    f.manager.unify_profile_config(ProfileConfigPriority::WebFirst).unwrap();
    // drift: web regains a diverging block carrying a secret-looking value
    f.write_patch("web", "- id: alpha\n  token: sk-should-never surface\n");
    let drift = f.manager.shared_config_status().unwrap();
    assert_eq!(drift.status, SharedConfigStatus::UnifiedWithDrift);
    assert_eq!(drift.drift_ids, vec!["alpha".to_string()]);
    let serialized = serde_json::to_string(&drift).unwrap();
    assert!(!serialized.contains("sk-should-never"), "{serialized}");
}

#[test]
fn parse_insert_blocks_through_public_api() {
    let parsed = parse_patch(WEB_INSERT_PATCH).unwrap();
    assert_eq!(parsed.blocks.len(), 2);
    assert!(parsed.blocks[0].is_insert);
    assert_eq!(parsed.blocks[0].id, None);
    assert_eq!(parsed.blocks[0].insert_ids, vec!["mcp-github", "mcp-other"]);
    assert_eq!(parsed.render(), WEB_INSERT_PATCH);

    // Multiple root insert blocks in one file are legal.
    let multi = "- insert:\n    - id: one\n      value: 1\n- insert:\n    - id: two\n      value: 2\n";
    let parsed = parse_patch(multi).unwrap();
    assert_eq!(parsed.blocks.len(), 2);
    assert!(parsed.blocks.iter().all(|b| b.is_insert));
    assert_eq!(parsed.blocks[1].insert_ids, vec!["two"]);
}

#[test]
fn unify_root_insert_web_first_preserves_block() {
    let f = Fixture::new();
    f.write_patch("web", WEB_INSERT_PATCH);
    f.write_patch("dsh-tui", TUI_PATCH);
    f.manager.unify_profile_config(ProfileConfigPriority::WebFirst).unwrap();

    let shared_text = fs::read_to_string(f.shared()).unwrap();
    // The whole insert block survives verbatim: secret config, !!js
    // handler and trailing comment included.
    assert!(shared_text.contains(WEB_INSERT_PATCH.split("# web header\n").nth(1).unwrap().trim_end_matches("- id: alpha\n  value: web-version\n")), "{shared_text}");
    let shared = parse_patch(&shared_text).unwrap();
    assert_eq!(shared.blocks.len(), 4);
    assert!(shared.blocks[0].is_insert);
    assert_eq!(shared.blocks[0].insert_ids, vec!["mcp-github", "mcp-other"]);
    let ids: Vec<&str> = shared.blocks.iter().filter_map(|b| b.id.as_deref()).collect();
    assert_eq!(ids, vec!["alpha", "shared-block", "gamma"]);

    let status = f.manager.shared_config_status().unwrap();
    assert_eq!(status.status, SharedConfigStatus::Unified);
    assert_eq!(status.shared_count, 4);
}

#[test]
fn unify_identical_insert_block_is_deduped() {
    let f = Fixture::new();
    let insert = "- insert:\n    - id: mcp-github\n      value: same\n";
    f.write_patch("web", &format!("{insert}- id: alpha\n  value: web\n"));
    f.write_patch("dsh-tui", &format!("{insert}- id: alpha\n  value: tui\n"));
    f.manager.unify_profile_config(ProfileConfigPriority::WebFirst).unwrap();

    let shared_text = fs::read_to_string(f.shared()).unwrap();
    assert_eq!(shared_text.matches("- insert:").count(), 1, "{shared_text}");
    assert_eq!(shared_text.matches("mcp-github").count(), 1, "{shared_text}");
    assert!(shared_text.contains("value: web"));
    assert!(!shared_text.contains("value: tui"), "{shared_text}");
}

#[test]
fn unify_conflicting_insert_nested_id_priority_wins() {
    // WebFirst: web's mcp-github wins; tui's non-conflicting nested
    // item still merges in as its own partial insert block.
    let f = Fixture::new();
    f.write_patch(
        "web",
        "- insert:\n    - id: mcp-github\n      value: insert-from-web\n- insert:\n    - id: mcp-web-only\n      value: web-only\n",
    );
    f.write_patch(
        "dsh-tui",
        "- insert:\n    - id: mcp-github\n      value: insert-from-tui\n    - id: mcp-tui-only\n      value: tui-only\n",
    );
    f.manager.unify_profile_config(ProfileConfigPriority::WebFirst).unwrap();
    let shared_text = fs::read_to_string(f.shared()).unwrap();
    assert!(shared_text.contains("insert-from-web"), "{shared_text}");
    assert!(!shared_text.contains("insert-from-tui"), "{shared_text}");
    assert!(shared_text.contains("mcp-web-only"), "{shared_text}");
    assert!(shared_text.contains("mcp-tui-only"), "{shared_text}");
    assert_eq!(shared_text.matches("mcp-github").count(), 1, "{shared_text}");
    let shared = parse_patch(&shared_text).unwrap();
    let nested: Vec<&str> = shared.blocks.iter().flat_map(|b| b.insert_ids.iter().map(|s| s.as_str())).collect();
    assert_eq!(nested, vec!["mcp-github", "mcp-web-only", "mcp-tui-only"]);

    // TuiFirst flips the nested-id conflict winner.
    let f = Fixture::new();
    f.write_patch(
        "web",
        "- insert:\n    - id: mcp-github\n      value: insert-from-web\n",
    );
    f.write_patch(
        "dsh-tui",
        "- insert:\n    - id: mcp-github\n      value: insert-from-tui\n",
    );
    f.manager.unify_profile_config(ProfileConfigPriority::TuiFirst).unwrap();
    let shared_text = fs::read_to_string(f.shared()).unwrap();
    assert!(shared_text.contains("insert-from-tui"), "{shared_text}");
    assert!(!shared_text.contains("insert-from-web"), "{shared_text}");
}

#[test]
fn unify_group_insert_coexists_with_same_id_override() {
    let f = Fixture::new();
    f.write_patch(
        "web",
        "- id: grp\n  config:\n    enabled: web\n- id: grp\n  insert:\n    - id: child-web\n      value: 1\n",
    );
    f.write_patch(
        "dsh-tui",
        "- id: grp\n  config:\n    enabled: tui\n- id: other\n  value: 2\n",
    );
    f.manager.unify_profile_config(ProfileConfigPriority::WebFirst).unwrap();

    let shared_text = fs::read_to_string(f.shared()).unwrap();
    assert!(shared_text.contains("enabled: web"), "{shared_text}");
    assert!(!shared_text.contains("enabled: tui"), "{shared_text}");
    let shared = parse_patch(&shared_text).unwrap();
    let grp_inserts: Vec<_> = shared.blocks.iter().filter(|b| b.is_insert && b.id.as_deref() == Some("grp")).collect();
    assert_eq!(grp_inserts.len(), 1, "{shared_text}");
    assert_eq!(grp_inserts[0].insert_ids, vec!["child-web"]);
    let grp_override = shared.blocks.iter().find(|b| !b.is_insert && b.id.as_deref() == Some("grp")).unwrap();
    assert!(grp_override.raw.contains("enabled: web"));
}

#[test]
fn insert_status_separate_and_drift_without_secret_leak() {
    let f = Fixture::new();
    f.write_patch("web", WEB_INSERT_PATCH);
    f.write_patch("dsh-tui", "- id: gamma\n  value: 1\n");

    // Separate state: nested insert ids surface as web-only entries,
    // and no config value appears anywhere in the report.
    let separate = f.manager.shared_config_status().unwrap();
    assert_eq!(separate.status, SharedConfigStatus::Separate);
    assert!(separate.only_in_web.iter().any(|i| i == "mcp-github"), "{:?}", separate.only_in_web);
    assert!(separate.only_in_web.iter().any(|i| i == "mcp-other"));
    assert!(separate.only_in_tui.iter().any(|i| i == "gamma"));
    let entry = separate.entries.iter().find(|e| e.source == "web" && e.is_insert).expect("web insert entry");
    assert_eq!(entry.id, None);
    assert_eq!(entry.insert_ids, vec!["mcp-github", "mcp-other"]);
    let serialized = serde_json::to_string(&separate).unwrap();
    assert!(!serialized.contains("WEB-SECRET-TOKEN"), "{serialized}");
    assert!(!serialized.contains("Authorization"), "{serialized}");
    assert!(!serialized.contains("dsh-mcp-client"), "{serialized}");

    f.manager.unify_profile_config(ProfileConfigPriority::WebFirst).unwrap();
    // Drift: web regains an insert block whose mcp-github item changed.
    let drifted = WEB_INSERT_PATCH.replace("WEB-SECRET-TOKEN", "CHANGED-SECRET-TOKEN");
    f.write_patch("web", &drifted);
    let drift = f.manager.shared_config_status().unwrap();
    assert_eq!(drift.status, SharedConfigStatus::UnifiedWithDrift);
    assert_eq!(drift.drift_ids, vec!["mcp-github".to_string()]);
    let serialized = serde_json::to_string(&drift).unwrap();
    assert!(!serialized.contains("CHANGED-SECRET-TOKEN"), "{serialized}");
    assert!(!serialized.contains("WEB-SECRET-TOKEN"), "{serialized}");
    assert!(!serialized.contains("Bearer"), "{serialized}");
}

#[test]
fn group_insert_drift_detected_by_nested_id() {
    let f = Fixture::new();
    f.write_patch(
        "web",
        "- id: grp\n  insert:\n    - id: child\n      apiKey: GROUP-SECRET-KEY\n",
    );
    f.write_patch("dsh-tui", "- id: alpha\n  value: 1\n");
    f.manager.unify_profile_config(ProfileConfigPriority::WebFirst).unwrap();

    f.write_patch(
        "dsh-tui",
        "- id: grp\n  insert:\n    - id: child\n      apiKey: OTHER-SECRET-KEY\n",
    );
    let drift = f.manager.shared_config_status().unwrap();
    assert_eq!(drift.status, SharedConfigStatus::UnifiedWithDrift);
    assert_eq!(drift.drift_ids, vec!["child".to_string()]);
    let serialized = serde_json::to_string(&drift).unwrap();
    assert!(!serialized.contains("GROUP-SECRET-KEY"), "{serialized}");
    assert!(!serialized.contains("OTHER-SECRET-KEY"), "{serialized}");
    assert!(!serialized.contains("apiKey"), "{serialized}");
}

#[test]
fn split_without_drift_restores_insert_blocks() {
    let f = Fixture::new();
    f.write_patch("web", WEB_INSERT_PATCH);
    f.write_patch("dsh-tui", "- id: gamma\n  value: 1\n");
    f.manager.unify_profile_config(ProfileConfigPriority::WebFirst).unwrap();
    let shared_before = fs::read_to_string(f.shared()).unwrap();

    f.manager.split_profile_config().unwrap();
    assert!(!f.shared().exists());
    for profile in ["web", "dsh-tui"] {
        let text = f.read_patch(profile);
        assert_eq!(text, shared_before, "{profile}");
        let parsed = parse_patch(&text).unwrap();
        assert_eq!(parsed.blocks.len(), 3, "{profile}");
        assert!(parsed.blocks.iter().any(|b| b.is_insert && b.insert_ids.iter().any(|i| i == "mcp-github")), "{profile}: {text}");
    }
}

#[test]
fn split_merges_local_insert_drift() {
    let f = Fixture::new();
    f.write_patch("web", WEB_INSERT_PATCH);
    f.write_patch("dsh-tui", "- id: gamma\n  value: 1\n");
    f.manager.unify_profile_config(ProfileConfigPriority::WebFirst).unwrap();

    // Web drifts: mcp-github replaced locally, mcp-local added; the
    // shared mcp-other item must survive the merge.
    f.write_patch(
        "web",
        "- insert:\n    - id: mcp-github\n      config:\n        headers:\n          Authorization: Bearer LOCAL-DRIFT-SECRET\n    - id: mcp-local\n      value: local-only\n",
    );
    assert_eq!(
        f.manager.shared_config_status().unwrap().status,
        SharedConfigStatus::UnifiedWithDrift
    );

    f.manager.split_profile_config().unwrap();
    assert!(!f.shared().exists());

    let web = f.read_patch("web");
    assert!(web.contains("LOCAL-DRIFT-SECRET"), "{web}");
    assert!(!web.contains("WEB-SECRET-TOKEN"), "{web}");
    assert!(web.contains("mcp-local"), "{web}");
    assert!(web.contains("mcp-other"), "{web}");
    assert!(web.contains("id: alpha"), "{web}");
    assert!(web.contains("id: gamma"), "{web}");
    let web_parsed = parse_patch(&web).unwrap();
    let nested: Vec<&str> = web_parsed.blocks.iter().flat_map(|b| b.insert_ids.iter().map(|s| s.as_str())).collect();
    assert!(nested.contains(&"mcp-github") && nested.contains(&"mcp-other") && nested.contains(&"mcp-local"), "{nested:?}");

    let tui = f.read_patch("dsh-tui");
    assert!(tui.contains("WEB-SECRET-TOKEN"), "{tui}");
    assert!(!tui.contains("LOCAL-DRIFT-SECRET"), "{tui}");
    assert!(!tui.contains("mcp-local"), "{tui}");
    assert!(tui.contains("id: gamma"), "{tui}");
}

#[test]
fn parse_insert_followed_by_other_key_yields_no_nested_ids() {
    for text in [
        "- insert: []\n  other:\n    - id: fake\n",
        "- insert:\n  other:\n    - id: fake\n",
    ] {
        let parsed = parse_patch(text).unwrap();
        assert_eq!(parsed.blocks.len(), 1, "{text}");
        assert!(parsed.blocks[0].is_insert, "{text}");
        assert!(!parsed.blocks[0].insert_value_invalid, "{text}");
        assert!(parsed.blocks[0].insert_ids.is_empty(), "{text}: {:?}", parsed.blocks[0].insert_ids);
        assert_eq!(parsed.render(), text);
    }
}

#[test]
fn unify_inline_insert_value_fails_closed_without_stopping() {
    for text in ["- insert: not-a-list\n", "- insert: [{id: a}]\n"] {
        let f = Fixture::new();
        f.write_patch("web", text);
        let err = f
            .manager
            .unify_profile_config(ProfileConfigPriority::WebFirst)
            .unwrap_err();
        assert!(err.contains("insert"), "{text}: {err}");
        assert!(err.contains("拒绝合并"), "{text}: {err}");
        assert!(!f.shared().exists(), "{text}");
        assert!(!streams_stopped_normal(&f), "校验失败不应停止后端: {text}");
    }
}

#[test]
fn split_insert_drift_different_indent_partial_override() {
    let f = Fixture::new();
    seed_indented_shared(&f);
    // Local drift overrides only `a`, at 2-space dash indent instead
    // of the shared block's 4 spaces. Splicing the local slice into
    // the shared block would produce invalid YAML.
    f.write_patch("web", "- insert:\n  - id: a\n    value: local-a\n");
    assert_eq!(
        f.manager.shared_config_status().unwrap().status,
        SharedConfigStatus::UnifiedWithDrift
    );

    f.manager.split_profile_config().unwrap();
    assert!(!f.shared().exists());
    let web = f.read_patch("web");
    let parsed = parse_patch(&web).unwrap();
    // Shared block keeps only `b` at its own indent; the local `a`
    // survived verbatim as its own block at its own indent.
    let inserts: Vec<Vec<String>> = parsed
        .blocks
        .iter()
        .filter(|b| b.is_insert)
        .map(|b| b.insert_ids.clone())
        .collect();
    assert_eq!(inserts, vec![vec!["b".to_string()], vec!["a".to_string()]], "{web}");
    assert!(web.contains("\n    - id: b\n"), "{web}");
    assert!(web.contains("\n  - id: a\n"), "{web}");
    assert!(web.contains("value: shared-b"), "{web}");
    assert!(web.contains("value: local-a"), "{web}");
    assert!(!web.contains("value: shared-a"), "{web}");
    assert!(web.contains("id: alpha") && web.contains("id: gamma"), "{web}");

    let tui = f.read_patch("dsh-tui");
    assert!(tui.contains("value: shared-a") && tui.contains("value: shared-b"), "{tui}");
    assert!(!tui.contains("local-a"), "{tui}");
}

#[test]
fn split_insert_drift_different_indent_full_override() {
    let f = Fixture::new();
    seed_indented_shared(&f);
    // Local drift overrides every shared sub-entry at 2-space
    // indent. The shared block must vanish entirely rather than
    // leave a dangling bare `- insert:` header behind.
    f.write_patch(
        "web",
        "- insert:\n  - id: a\n    value: local-a\n  - id: b\n    value: local-b\n",
    );
    assert_eq!(
        f.manager.shared_config_status().unwrap().status,
        SharedConfigStatus::UnifiedWithDrift
    );

    f.manager.split_profile_config().unwrap();
    assert!(!f.shared().exists());
    let web = f.read_patch("web");
    let parsed = parse_patch(&web).unwrap();
    let inserts: Vec<Vec<String>> = parsed
        .blocks
        .iter()
        .filter(|b| b.is_insert)
        .map(|b| b.insert_ids.clone())
        .collect();
    assert_eq!(inserts, vec![vec!["a".to_string(), "b".to_string()]], "{web}");
    assert_eq!(web.matches("- insert:").count(), 1, "{web}");
    assert!(!web.contains("- insert:\n- id:"), "dangling insert header: {web}");
    assert!(!web.contains("    - id: a") && !web.contains("    - id: b"), "{web}");
    assert!(web.contains("\n  - id: a\n") && web.contains("\n  - id: b\n"), "{web}");
    assert!(web.contains("value: local-a") && web.contains("value: local-b"), "{web}");
    assert!(!web.contains("shared-a") && !web.contains("shared-b"), "{web}");
    assert!(web.contains("id: alpha") && web.contains("id: gamma"), "{web}");
}

#[test]
fn reunify_merges_insert_drift_from_priority_side() {
    let f = Fixture::new();
    f.write_patch("web", WEB_INSERT_PATCH);
    f.write_patch("dsh-tui", "- id: gamma\n  value: 1\n");
    f.manager.unify_profile_config(ProfileConfigPriority::WebFirst).unwrap();

    // Web drifts after unification: changed token plus a new nested
    // item. Re-unifying (the manager's merge-drift action) must fold
    // the drift into the shared file and reset both profiles.
    let drifted = WEB_INSERT_PATCH
        .replace("WEB-SECRET-TOKEN", "REUNIFIED-SECRET-TOKEN")
        .replace("\n- id: alpha", "\n    - id: mcp-local\n      value: local\n- id: alpha");
    f.write_patch("web", &drifted);
    assert_eq!(
        f.manager.shared_config_status().unwrap().status,
        SharedConfigStatus::UnifiedWithDrift
    );

    f.manager.unify_profile_config(ProfileConfigPriority::WebFirst).unwrap();
    let shared_text = fs::read_to_string(f.shared()).unwrap();
    assert!(shared_text.contains("REUNIFIED-SECRET-TOKEN"), "{shared_text}");
    assert!(!shared_text.contains("WEB-SECRET-TOKEN"), "{shared_text}");
    assert!(shared_text.contains("mcp-local"), "{shared_text}");
    assert!(shared_text.contains("mcp-other"), "{shared_text}");
    assert!(shared_text.contains("id: gamma"), "{shared_text}");
    for profile in ["web", "dsh-tui"] {
        assert_eq!(f.read_patch(profile), EMPTY_PATCH_BODY, "{profile}");
    }
    assert_eq!(f.manager.shared_config_status().unwrap().status, SharedConfigStatus::Unified);
}

#[test]
fn split_restores_both_profiles_and_removes_shared() {
    let f = Fixture::new();
    seed_conflict(&f);
    f.manager.unify_profile_config(ProfileConfigPriority::WebFirst).unwrap();
    let shared_before = fs::read_to_string(f.shared()).unwrap();

    f.manager.split_profile_config().unwrap();
    assert!(!f.shared().exists());
    for profile in ["web", "dsh-tui"] {
        let text = f.read_patch(profile);
        assert_eq!(text, shared_before, "{profile}");
        assert_eq!(parse_patch(&text).unwrap().blocks.len(), 3);
    }
    let backups: Vec<PathBuf> = fs::read_dir(f.root.join(".dsh"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().contains(".bak-"))
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(f.manager.shared_config_status().unwrap().status, SharedConfigStatus::Separate);
}

#[test]
fn empty_sequence_followed_by_items_fails_closed() {
    assert!(parse_patch("[]\n- id: a\n  value: 1\n").is_err());
    assert!(parse_patch("[]\n# comment\n- id: a\n  value: 1\n").is_err());
    assert!(parse_patch("# header\n[]\n- id: a\n  value: 1\n").is_err());
    assert!(parse_patch("- id: a\n  value: 1\n[]\n").is_err());
    assert_eq!(parse_patch("[]\n# comment\n").unwrap().blocks.len(), 0);
}

#[test]
fn unify_empty_writes_valid_empty_sequence() {
    let f = Fixture::new();
    f.manager
        .unify_profile_config(ProfileConfigPriority::WebFirst)
        .unwrap();
    let text = fs::read_to_string(f.shared()).unwrap();
    assert!(text.contains("[]\n"), "{text:?}");
    assert_eq!(parse_patch(&text).unwrap().blocks.len(), 0);
}

#[test]
fn split_preserves_drift_backs_up_targets_and_stops_normal() {
    let f = Fixture::new();
    seed_conflict(&f);
    f.manager
        .unify_profile_config(ProfileConfigPriority::WebFirst)
        .unwrap();
    // Web regains a diverging local patch: alpha overridden, beta local-only.
    f.write_patch(
        "web",
        "- id: alpha\n  name: AlphaLocal\n  value: web-local\n- id: beta\n  value: only-web\n",
    );
    assert_eq!(
        f.manager.shared_config_status().unwrap().status,
        SharedConfigStatus::UnifiedWithDrift
    );
    f.host.streams.lock().unwrap().clear();

    f.manager.split_profile_config().unwrap();

    // Normal backend was stopped first (systemctl via journal_unit).
    let streams = f.host.streams.lock().unwrap().clone();
    assert!(
        streams.iter().any(|(cmd, args)| {
            cmd == "systemctl" && args.iter().any(|a| a == "stop")
        }),
        "split must stop the normal backend first: {streams:?}"
    );

    assert!(!f.shared().exists());
    let web = f.read_patch("web");
    assert!(web.contains("web-local"), "local alpha must win: {web}");
    assert!(web.contains("only-web"), "local-only beta must survive: {web}");
    assert!(web.contains("gamma"), "shared gamma must be kept: {web}");
    let tui = f.read_patch("dsh-tui");
    assert!(!tui.contains("web-local"), "{tui}");
    assert!(!tui.contains("only-web"), "{tui}");
    assert!(tui.contains("value: web-version"), "{tui}");
    assert!(tui.contains("gamma"), "{tui}");

    // Existing non-empty targets were backed up before overwrite:
    // web got one backup from unify plus one from split.
    let web_dir = f.root.join(".dsh/profiles/web");
    let web_backups = fs::read_dir(&web_dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".bak-"))
        .count();
    assert!(web_backups >= 2, "web backups: {web_backups}");
    let shared_backups = fs::read_dir(f.root.join(".dsh"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".bak-"))
        .count();
    assert!(shared_backups >= 1, "shared backups: {shared_backups}");
}

#[test]
fn split_skips_missing_profile_dir() {
    let f = Fixture::new();
    f.write_patch("web", WEB_PATCH);
    f.manager
        .unify_profile_config(ProfileConfigPriority::WebFirst)
        .unwrap();
    let tui_dir = f.root.join(".dsh/profiles/dsh-tui");
    assert!(!tui_dir.exists());

    f.manager.split_profile_config().unwrap();

    assert!(!tui_dir.exists(), "split must not force-create profiles/dsh-tui");
    assert!(!f.shared().exists());
    assert_eq!(parse_patch(&f.read_patch("web")).unwrap().blocks.len(), 2);
}

fn install_hook() -> StreamHook {
    Arc::new(|_cmd, args| {
        let dir_idx = args.iter().position(|a| a == "--dir");
        let Some(dir_idx) = dir_idx else { return Ok(()) };
        if !args.iter().any(|a| a == "add") {
            return Ok(());
        }
        let dir = PathBuf::from(&args[dir_idx + 1]);
        let local_arg = args
            .iter()
            .find(|a| a.starts_with("link:") || a.starts_with("file:"))
            .cloned();
        let (name, spec): (String, String) = if let Some(local) = local_arg {
            let path_part = local.split_once(':').map(|(_, rest)| rest).unwrap_or(&local);
            let pkg_name = Path::new(path_part)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("local-plugin")
                .to_string();
            (pkg_name, local)
        } else {
            let spec_arg = args
                .iter()
                .find(|a| a.contains('@') && !a.starts_with('-'))
                .cloned()
                .unwrap_or_default();
            let (n, s) = spec_arg.rsplit_once('@').unwrap_or((spec_arg.as_str(), ""));
            (n.to_string(), s.to_string())
        };
        let file = dir.join("package.json");
        let mut data: Value = read_json(&file).unwrap_or(json!({"dependencies": {}, "dsh": {"profile": {"bundles": []}}}));
        data["dependencies"][name.as_str()] = json!(spec);
        atomic_json(&file, &data).unwrap();
        let pkg_dir = dir.join("node_modules").join(&name);
        fs::create_dir_all(&pkg_dir).unwrap();
        atomic_json(
            &pkg_dir.join("package.json"),
            &json!({"name": name, "version": "1.2.3", "dsh": {"bundle": {"patch": "cordis.patch.yml"}}}),
        )
        .unwrap();
        Ok(())
    })
}

fn seed_plugin(f: &Fixture, profile: &str, name: &str, spec: &str) {
    let dir = f.root.join(".dsh/profiles").join(profile);
    atomic_json(
        &dir.join("package.json"),
        &json!({
            "dependencies": { (name): spec },
            "dsh": { "profile": { "bundles": [name] } }
        }),
    )
    .unwrap();
    let pkg = dir.join("node_modules").join(name);
    fs::create_dir_all(&pkg).unwrap();
    atomic_json(
        &pkg.join("package.json"),
        &json!({"name": name, "version": "1.2.3", "dsh": {"bundle": {"patch": "cordis.patch.yml"}}}),
    )
    .unwrap();
}

#[test]
fn plugin_sync_copies_exact_and_link_specs_and_rejects_official() {
    let f = Fixture::new();
    *f.host.stream_hook.lock().unwrap() = Some(install_hook());
    seed_plugin(&f, "web", "example-plugin", "1.2.3");
    let tui_dir = f.root.join(".dsh/profiles/dsh-tui");
    atomic_json(&tui_dir.join("package.json"), &json!({"dependencies": {}, "dsh": {"profile": {"bundles": []}}})).unwrap();

    f.manager.plugin_sync("web", "dsh-tui", "example-plugin").unwrap();
    let target: Value = read_json(&tui_dir.join("package.json")).unwrap();
    assert_eq!(target["dependencies"]["example-plugin"], "1.2.3");
    assert!(target["dsh"]["profile"]["bundles"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str() == Some("example-plugin")));

    // link: spec syncs as-is: pnpm add receives the bare spec, never
    // a `name@link:...` composite.
    seed_plugin(&f, "web", "local-plugin", "link:/tmp/local-plugin");
    f.manager.plugin_sync("web", "dsh-tui", "local-plugin").unwrap();
    let target: Value = read_json(&tui_dir.join("package.json")).unwrap();
    assert_eq!(target["dependencies"]["local-plugin"], "link:/tmp/local-plugin");
    let streams = f.host.streams.lock().unwrap().clone();
    assert!(
        streams
            .iter()
            .flat_map(|(_, args)| args.iter())
            .any(|a| a == "link:/tmp/local-plugin"),
        "pnpm add must receive the bare link: spec"
    );
    assert!(
        !streams
            .iter()
            .flat_map(|(_, args)| args.iter())
            .any(|a| a.contains("@link:") || a.contains("@file:")),
        "local spec must not carry a name@ prefix"
    );

    let err = f.manager.plugin_sync("web", "dsh-tui", "@deepseek-ai/dsh-base").unwrap_err();
    assert!(err.contains("官方"), "{err}");
    let err = f.manager.plugin_sync("web", "dsh-tui", "@deepseek-harness-tui/dsh-tui").unwrap_err();
    assert!(err.contains("专用管理"), "{err}");

    seed_plugin(&f, "web", "range-plugin", "^1.0.0");
    let err = f.manager.plugin_sync("web", "dsh-tui", "range-plugin").unwrap_err();
    assert!(err.contains("精确版本"), "{err}");
}
