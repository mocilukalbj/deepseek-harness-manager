use crossterm::event::{KeyCode, KeyModifiers};
use dsh_core::{
    ActionMessage, CoreEntry, CoreMeta, InstalledPluginCheck, Inventory, OpenResult, PluginEntry,
    ProfileConfigPriority, ProfileEntry, RangeKind, RangeRow, RangeStatus, Request, Response,
    SharedConfigEntryInfo, SharedConfigStatus, SharedConfigStatusReport, TuiAlignment,
    TuiCompatInfo, TuiDoctorCheck, TuiDoctorReport, TuiEntry, TuiInventory, TuiMeta,
    VersionInfo, VersionsResult, TUI_PACKAGE,
};
use dsh_manager::app::{
    App, DoctorView, EditField, HitMap, InputMode, KernelFocus, NoticeKind, PendingWork,
    PluginFocus, QueryKind, SharedAction, Tab, TuiFocus, WorkEvent,
};
use dsh_manager::frontend::{browser_open_command, browser_url_for_mode, BrowserPlatform, OpenMode};
use dsh_manager::ui::draw;
use dsh_manager::webview::WebViewMode;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use std::collections::BTreeMap;
use std::path::Path;
use unicode_width::UnicodeWidthStr;
use url::Url;

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let area = buf.area;
    let mut out = String::new();
    for y in 0..area.height {
        let mut x = 0;
        while x < area.width {
            let sym = buf[(x, y)].symbol();
            out.push_str(sym);
            let w = sym.width().max(1) as u16;
            x += w;
        }
        out.push('\n');
    }
    out
}

fn render_with_hits(app: &mut App, width: u16, height: u16) -> (String, HitMap) {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut hit_map = HitMap::default();
    terminal
        .draw(|f| {
            hit_map = draw(f, app);
        })
        .unwrap();
    (buffer_text(&terminal), hit_map)
}

fn render_to_string(app: &mut App, width: u16, height: u16) -> String {
    render_with_hits(app, width, height).0
}

fn find_pos(screen: &str, needle: &str) -> (u16, u16) {
    for (row_idx, line) in screen.lines().enumerate() {
        if let Some(byte_idx) = line.find(needle) {
            let col = line[..byte_idx].width() as u16;
            return (col, row_idx as u16);
        }
    }
    panic!("needle {needle:?} not found in screen:\n{screen}");
}

fn click_text<F>(app: &mut App, width: u16, height: u16, needle: &str, handler: &mut F)
where
    F: FnMut(&Request) -> Result<Response, String>,
{
    let (screen, hits) = render_with_hits(app, width, height);
    let (col, row) = find_pos(&screen, needle);
    let work = app.handle_mouse_click(col, row, &hits);
    drive_mock(app, work, handler);
}

fn base_inventory() -> Inventory {
    let mut peers = BTreeMap::new();
    peers.insert("@deepseek-ai/dsh-llm".into(), "^0.1.5-rc.1".into());
    Inventory {
        core: None,
        core_error: Some("未安装内核".into()),
        cores: vec![],
        profiles: vec![
            ProfileEntry {
                name: "web".into(),
                error: None,
                plugins: vec![
                    PluginEntry {
                        name: "dsh-better-sidebar".into(),
                        version: Some("0.19.1".into()),
                        spec: "^0.19.1".into(),
                        enabled: true,
                        peers,
                        local: false,
                    },
                    PluginEntry {
                        name: "dsh-kernel-launcher".into(),
                        version: Some("0.1.0".into()),
                        spec: "link:/local/plugin".into(),
                        enabled: true,
                        peers: BTreeMap::new(),
                        local: true,
                    },
                ],
            },
            ProfileEntry {
                name: "dsh-tui".into(),
                error: None,
                plugins: vec![PluginEntry {
                    name: TUI_PACKAGE.into(),
                    version: Some("0.21.1".into()),
                    spec: "0.21.1".into(),
                    enabled: true,
                    peers: BTreeMap::new(),
                    local: false,
                }],
            },
        ],
        normal_running: false,
        safe_running: false,
        safe_port: 3081,
        dsh_home: "/home/demo/.dsh".into(),
        log_tail: String::new(),
    }
}

fn base_tui_inventory() -> TuiInventory {
    TuiInventory {
        package: TUI_PACKAGE.into(),
        current_launcher: Some("/home/demo/.npm-global/bin/dsh-tui".into()),
        dst_launcher: Some("/home/demo/.npm-global/bin/dst".into()),
        launcher_error: None,
        core_version: Some("0.1.5-rc.1".into()),
        current: Some(TuiMeta {
            version: "0.20.2".into(),
            entry: "/managed/tui/0.20.2/bin/dsh-tui.js".into(),
            root: "/managed/tui/0.20.2".into(),
        }),
        managed_version: Some("0.20.2".into()),
        managed_entry: Some("/managed/tui/0.20.2/bin/dsh-tui.js".into()),
        original_global_version: None,
        original_entry: None,
        profile_spec: Some("0.21.1".into()),
        profile_version: Some("0.21.1".into()),
        profile_bundle_enabled: true,
        profile_error: None,
        versions: vec![
            TuiEntry {
                version: "0.20.2".into(),
                entry: "/managed/tui/0.20.2/bin/dsh-tui.js".into(),
                root: "/managed/tui/0.20.2".into(),
                current: true,
                uninstall_kind: Some("managed".into()),
                uninstall_path: Some("/managed/tui/0.20.2".into()),
                can_uninstall: false,
                uninstall_reason: "请先切换到其他 dsh-tui 版本，再卸载当前版本。".into(),
            },
            TuiEntry {
                version: "0.19.0".into(),
                entry: "/managed/tui/0.19.0/bin/dsh-tui.js".into(),
                root: "/managed/tui/0.19.0".into(),
                current: false,
                uninstall_kind: Some("managed".into()),
                uninstall_path: Some("/managed/tui/0.19.0".into()),
                can_uninstall: true,
                uninstall_reason: String::new(),
            },
        ],
        alignment: TuiAlignment::Misaligned,
        compat: Some(TuiCompatInfo {
            package: TUI_PACKAGE.into(),
            version: Some("0.20.2".into()),
            entry: Some("/managed/tui/0.20.2/bin/dsh-tui.js".into()),
            checks: vec![RangeRow {
                name: "@deepseek-ai/dsh".into(),
                range: "^0.1.5-rc.1".into(),
                version: Some("0.1.5-rc.1".into()),
                kind: RangeKind::Dsh,
                optional: false,
                status: RangeStatus::Match,
                reason: None,
            }],
            status: RangeStatus::Match,
        }),
    }
}

fn base_shared_report() -> SharedConfigStatusReport {
    SharedConfigStatusReport {
        status: SharedConfigStatus::Separate,
        shared_exists: false,
        web_exists: true,
        tui_exists: true,
        shared_count: 0,
        web_count: 2,
        tui_count: 2,
        entries: vec![
            SharedConfigEntryInfo {
                source: "web".into(),
                id: Some("llm-pi-ai".into()),
                name: Some("@deepseek-ai/dsh-llm-pi-ai".into()),
                is_insert: false,
                insert_ids: vec![],
            },
            SharedConfigEntryInfo {
                source: "dsh-tui".into(),
                id: Some("llm-pi-ai".into()),
                name: Some("@deepseek-ai/dsh-llm-pi-ai".into()),
                is_insert: false,
                insert_ids: vec![],
            },
        ],
        drift_ids: vec![],
        only_in_shared: vec![],
        only_in_web: vec![],
        only_in_tui: vec![],
    }
}

fn drifted_shared_report() -> SharedConfigStatusReport {
    SharedConfigStatusReport {
        status: SharedConfigStatus::UnifiedWithDrift,
        shared_exists: true,
        shared_count: 2,
        drift_ids: vec!["llm-pi-ai".into()],
        only_in_tui: vec!["tui-extra".into()],
        ..base_shared_report()
    }
}

fn mock_doctor_report() -> TuiDoctorReport {
    TuiDoctorReport {
        checks: vec![
            TuiDoctorCheck {
                name: "node".into(),
                ok: true,
                detail: "Node v22.23.4".into(),
            },
            TuiDoctorCheck {
                name: "dsh".into(),
                ok: true,
                detail: "当前内核 0.1.5-rc.1".into(),
            },
            TuiDoctorCheck {
                name: "alignment".into(),
                ok: false,
                detail: "profiles/dsh-tui 与当前启动器版本不一致，可执行对齐。".into(),
            },
            TuiDoctorCheck {
                name: "ui_key".into(),
                ok: false,
                detail: "未检测到已配置的密钥环境变量。".into(),
            },
        ],
        node_version: Some("22.23.4".into()),
        dsh_version: Some("0.1.5-rc.1".into()),
        alignment: TuiAlignment::Misaligned,
        compat_status: Some(RangeStatus::Match),
        ui_key_configured: false,
        key_sources: vec![],
    }
}

/// 刷新类请求的统一应答；其他请求交给各测试自定义。
fn refresh_arm(
    req: &Request,
    inv: &Inventory,
    tui: &TuiInventory,
    shared: &SharedConfigStatusReport,
) -> Result<Response, String> {
    match req {
        Request::Status => Ok(Response::Inventory(inv.clone())),
        Request::TuiInventory => Ok(Response::TuiInventory(tui.clone())),
        Request::SharedConfigStatus => Ok(Response::SharedConfig(shared.clone())),
        other => panic!("unexpected request: {other:?}"),
    }
}

fn drive_mock<F>(app: &mut App, work: Vec<PendingWork>, handler: &mut F)
where
    F: FnMut(&Request) -> Result<Response, String>,
{
    let mut queue = work;
    while !queue.is_empty() {
        let mut next = Vec::new();
        for item in queue {
            let res = handler(&item.request);
            let follow = app.handle_work_event(WorkEvent::Completed {
                kind: item.kind,
                result: res,
            });
            next.extend(follow);
        }
        queue = next;
    }
}

fn init_app(app: &mut App, inv: &Inventory, tui: &TuiInventory, shared: &SharedConfigStatusReport) {
    let init = app.request_initial_refresh();
    drive_mock(app, init, &mut |req| refresh_arm(req, inv, tui, shared));
}

fn mock_version_info(package: &str, version: &str, core: Option<&str>) -> VersionInfo {
    let status = if core.is_none() {
        RangeStatus::Unknown
    } else if version == "0.22.1" {
        RangeStatus::Mismatch
    } else {
        RangeStatus::Match
    };
    let range = if version == "0.22.1" {
        "^0.1.7-rc.1"
    } else {
        "^0.1.5-rc.1"
    };
    VersionInfo {
        package: package.into(),
        version: version.into(),
        description: String::new(),
        current_core: core.map(str::to_string),
        target_core: Some(version.into()),
        node_version: Some("22.1.0".into()),
        checks: vec![
            RangeRow {
                name: "@deepseek-ai/dsh-llm".into(),
                range: range.into(),
                version: core.map(str::to_string),
                kind: RangeKind::Dsh,
                optional: false,
                status,
                reason: None,
            },
            RangeRow {
                name: "react".into(),
                range: "^18".into(),
                version: None,
                kind: RangeKind::Other,
                optional: true,
                status: RangeStatus::Unknown,
                reason: None,
            },
        ],
        engines: vec![RangeRow {
            name: "node".into(),
            range: ">=20".into(),
            version: Some("22.1.0".into()),
            kind: RangeKind::Engine,
            optional: false,
            status: RangeStatus::Match,
            reason: None,
        }],
        core_status: status,
        installed_plugins: vec![InstalledPluginCheck {
            profile: "web".into(),
            name: "agent-teams".into(),
            version: Some("0.1.20".into()),
            enabled: true,
            core_status: if version == "0.1.7-rc.2" {
                RangeStatus::Mismatch
            } else {
                RangeStatus::Match
            },
            checks: vec![RangeRow {
                name: "@deepseek-ai/dsh".into(),
                range: "0.1.5-rc.1".into(),
                version: Some(version.into()),
                kind: RangeKind::Dsh,
                optional: false,
                status: if version == "0.1.7-rc.2" {
                    RangeStatus::Mismatch
                } else {
                    RangeStatus::Match
                },
                reason: None,
            }],
        }],
        profile_errors: vec![],
        is_bundle: true,
        deprecated: None,
        tui_compat: None,
    }
}

#[test]
fn no_kernel_manager_disables_launch_and_keeps_management_enabled() {
    let mut app = App::new(None);
    let inv = base_inventory();
    let tui = base_tui_inventory();
    let shared = base_shared_report();
    init_app(&mut app, &inv, &tui, &shared);

    assert!(!app.can_open_normal());
    assert!(!app.can_open_safe());
    let screen = render_to_string(&mut app, 120, 36);
    assert!(screen.contains("未安装 / 不可用"));

    app.switch_tab(Tab::Plugins);
    let plugin_screen = render_to_string(&mut app, 120, 36);
    assert!(plugin_screen.contains("dsh-better-sidebar"));
    assert!(plugin_screen.contains("dsh-kernel-launcher"));
    assert!(plugin_screen.contains("本地源码"));
}

#[test]
fn kernel_versions_tags_prerelease_and_installed_plugin_compatibility() {
    let mut app = App::new(None);
    let inv = base_inventory();
    let tui = base_tui_inventory();
    let shared = base_shared_report();
    init_app(&mut app, &inv, &tui, &shared);

    app.handle_key(KeyCode::Char('2'), KeyModifiers::NONE);
    let work = app.handle_key(KeyCode::Char('f'), KeyModifiers::NONE);
    drive_mock(&mut app, work, &mut |req| match req {
        Request::Versions { package } => {
            assert_eq!(package, "@deepseek-ai/dsh");
            Ok(Response::Versions(VersionsResult {
                package: package.clone(),
                versions: vec!["0.1.7-rc.2".into(), "0.1.5-rc.1".into()],
                tags: BTreeMap::from([("latest".into(), "0.1.7-rc.2".into())]),
            }))
        }
        Request::VersionInfo { package, version } => {
            let mut info = mock_version_info(package, version, None);
            // 候选内核的 dsh-tui 兼容声明（info.tui_compat）置顶高亮。
            info.tui_compat = Some(TuiCompatInfo {
                package: TUI_PACKAGE.into(),
                version: Some("0.20.2".into()),
                entry: None,
                checks: vec![],
                status: if version == "0.1.7-rc.2" {
                    RangeStatus::Mismatch
                } else {
                    RangeStatus::Match
                },
            });
            Ok(Response::VersionInfo(info))
        }
        _ => refresh_arm(req, &inv, &tui, &shared),
    });

    let screen = render_to_string(&mut app, 130, 38);
    assert!(screen.contains("latest"));
    assert!(screen.contains("预发布"));
    assert!(screen.contains("agent-teams"));
    assert!(screen.contains("不匹配"));
    assert!(screen.contains("运行环境声明"));
    assert!(screen.contains("★ dsh-tui 兼容声明"));

    app.kernel_focus = KernelFocus::Compat;
    app.handle_key(KeyCode::Char(' '), KeyModifiers::NONE);
    let expanded = render_to_string(&mut app, 130, 38);
    assert!(expanded.contains("@deepseek-ai/dsh: 0.1.5-rc.1"));
}

#[test]
fn plugin_declarations_with_and_without_kernel() {
    let mut app = App::new(None);
    let mut inv = base_inventory();
    let tui = base_tui_inventory();
    let shared = base_shared_report();
    init_app(&mut app, &inv, &tui, &shared);

    app.switch_tab(Tab::Plugins);
    let work = app.handle_key(KeyCode::Char('c'), KeyModifiers::NONE);
    drive_mock(&mut app, work, &mut |req| match req {
        Request::Versions { package } => Ok(Response::Versions(VersionsResult {
            package: package.clone(),
            versions: vec!["0.22.1".into(), "0.19.1".into()],
            tags: BTreeMap::from([("latest".into(), "0.22.1".into())]),
        })),
        Request::VersionInfo { package, version } => {
            Ok(Response::VersionInfo(mock_version_info(package, version, None)))
        }
        _ => refresh_arm(req, &inv, &tui, &shared),
    });

    assert_eq!(app.plugin_query.version_input, "0.19.1");
    let no_core_screen = render_to_string(&mut app, 130, 38);
    assert!(no_core_screen.contains("@deepseek-ai/dsh-llm"));
    assert!(no_core_screen.contains("^0.1.5-rc.1"));
    assert!(no_core_screen.contains("未核验"));

    inv.core = Some(CoreMeta {
        version: "0.1.5-rc.1".into(),
        entry: "/dsh/bin.js".into(),
        root: "/dsh".into(),
    });
    inv.core_error = None;
    let ref_work = app.request_refresh(false);
    drive_mock(&mut app, ref_work, &mut |req| refresh_arm(req, &inv, &tui, &shared));

    let w_22 = app.select_published_version(QueryKind::Plugin, 0).unwrap();
    drive_mock(&mut app, vec![w_22], &mut |req| match req {
        Request::VersionInfo { package, version } => Ok(Response::VersionInfo(mock_version_info(
            package,
            version,
            Some("0.1.5-rc.1"),
        ))),
        _ => refresh_arm(req, &inv, &tui, &shared),
    });
    let mismatch_screen = render_to_string(&mut app, 130, 38);
    assert_eq!(app.plugin_query.version_input, "0.22.1");
    assert!(mismatch_screen.contains("不匹配"));
    assert!(mismatch_screen.contains("^0.1.7-rc.1"));

    let w_19 = app.select_published_version(QueryKind::Plugin, 1).unwrap();
    drive_mock(&mut app, vec![w_19], &mut |req| match req {
        Request::VersionInfo { package, version } => Ok(Response::VersionInfo(mock_version_info(
            package,
            version,
            Some("0.1.5-rc.1"),
        ))),
        _ => refresh_arm(req, &inv, &tui, &shared),
    });
    let match_screen = render_to_string(&mut app, 130, 38);
    assert!(match_screen.contains("^0.1.5-rc.1"));
    assert!(match_screen.contains("声明匹配"));
    assert!(!match_screen.contains("不匹配"));
}

#[test]
fn stale_details_and_stale_versions_responses_are_discarded() {
    let mut app = App::new(None);
    app.switch_tab(Tab::Plugins);
    app.set_field_value(EditField::PluginPackage, "dsh-better-sidebar");
    app.set_field_value(EditField::PluginVersion, "0.19.1");

    let detail_work = app.load_details(QueryKind::Plugin).unwrap();
    app.set_field_value(EditField::PluginVersion, "0.99.0");
    app.handle_work_event(WorkEvent::Completed {
        kind: detail_work.kind,
        result: Ok(Response::VersionInfo(mock_version_info(
            "dsh-better-sidebar",
            "0.19.1",
            Some("0.1.5-rc.1"),
        ))),
    });
    let screen1 = render_to_string(&mut app, 120, 36);
    assert!(screen1.contains("版本已变化"));
    assert!(!screen1.contains("^0.1.5-rc.1"));

    app.set_field_value(EditField::PluginPackage, "slow-plugin");
    let list_work = app.fetch_versions(QueryKind::Plugin).unwrap();
    app.set_field_value(EditField::PluginPackage, "renamed-plugin");
    let follow = app.handle_work_event(WorkEvent::Completed {
        kind: list_work.kind,
        result: Ok(Response::Versions(VersionsResult {
            package: "slow-plugin".into(),
            versions: vec!["1.0.0".into()],
            tags: BTreeMap::new(),
        })),
    });
    assert!(follow.is_empty());
    assert!(app.plugin_query.versions.is_empty());
    assert!(!app.plugin_query.loading_list);
}

#[test]
fn query_error_and_empty_versions_allow_retry() {
    let mut app = App::new(None);
    app.switch_tab(Tab::Plugins);
    app.set_field_value(EditField::PluginPackage, "fail-plugin");
    let work = app.fetch_versions(QueryKind::Plugin).unwrap();
    app.handle_work_event(WorkEvent::Completed {
        kind: work.kind,
        result: Err("registry offline".into()),
    });
    assert!(!app.plugin_query.loading_list);
    assert_eq!(app.notice_kind, NoticeKind::Error);
    let screen_err = render_to_string(&mut app, 120, 36);
    assert!(screen_err.contains("registry offline"));
    assert!(screen_err.contains("获取失败"));

    app.set_field_value(EditField::PluginPackage, "empty-plugin");
    let work2 = app.fetch_versions(QueryKind::Plugin).unwrap();
    app.handle_work_event(WorkEvent::Completed {
        kind: work2.kind,
        result: Ok(Response::Versions(VersionsResult {
            package: "empty-plugin".into(),
            versions: vec![],
            tags: BTreeMap::new(),
        })),
    });
    assert!(!app.plugin_query.loading_list);
    let screen_empty = render_to_string(&mut app, 120, 36);
    assert!(screen_empty.contains("没有可用"));
}

#[test]
fn uninstall_confirmation_safety_and_exact_targeting() {
    let active = "/managed/current/lib/bin.js";
    let old = "/managed/old/lib/bin.js";
    let mut inv = base_inventory();
    inv.core = Some(CoreMeta {
        version: "0.1.5-rc.1".into(),
        entry: active.into(),
        root: "/managed/current".into(),
    });
    inv.core_error = None;
    inv.cores = vec![
        CoreEntry {
            version: "0.1.5-rc.1".into(),
            entry: active.into(),
            root: "/managed/current".into(),
            current: true,
            uninstall_kind: Some("managed".into()),
            uninstall_path: Some("/managed/current".into()),
            can_uninstall: false,
            uninstall_reason: "请先切换到其他内核，再卸载当前版本。".into(),
        },
        CoreEntry {
            version: "0.1.5-rc.1".into(),
            entry: old.into(),
            root: "/managed/old".into(),
            current: false,
            uninstall_kind: Some("managed".into()),
            uninstall_path: Some("/managed/old".into()),
            can_uninstall: true,
            uninstall_reason: String::new(),
        },
        CoreEntry {
            version: "0.1.2-rc.1".into(),
            entry: "/external/bin.js".into(),
            root: "/external".into(),
            current: false,
            uninstall_kind: None,
            uninstall_path: None,
            can_uninstall: false,
            uninstall_reason: "外部安装：请使用原安装方式卸载。".into(),
        },
    ];
    let tui = base_tui_inventory();
    let shared = base_shared_report();

    let mut app = App::new(None);
    init_app(&mut app, &inv, &tui, &shared);

    app.switch_tab(Tab::Kernel);
    app.kernel_focus = KernelFocus::Cores;

    app.handle_key(KeyCode::Char('d'), KeyModifiers::NONE);
    assert_eq!(app.input_mode, InputMode::Normal);

    app.core_index = 2;
    app.handle_key(KeyCode::Char('d'), KeyModifiers::NONE);
    assert_eq!(app.input_mode, InputMode::Normal);

    app.core_index = 1;
    app.handle_key(KeyCode::Char('d'), KeyModifiers::NONE);
    assert!(matches!(app.input_mode, InputMode::ConfirmUninstallCore { .. }));
    let confirm_screen = render_to_string(&mut app, 130, 38);
    assert!(confirm_screen.contains("/managed/old"));

    let cancel_work = app.handle_key(KeyCode::Char('n'), KeyModifiers::NONE);
    assert!(cancel_work.is_empty());
    assert_eq!(app.input_mode, InputMode::Normal);

    app.handle_key(KeyCode::Char('d'), KeyModifiers::NONE);
    let fail_work = app.handle_key(KeyCode::Char('y'), KeyModifiers::NONE);
    drive_mock(&mut app, fail_work, &mut |req| match req {
        Request::UninstallCore { .. } => Err("模拟卸载失败".into()),
        _ => refresh_arm(req, &inv, &tui, &shared),
    });
    assert!(!app.busy);
    assert!(app.notice.contains("模拟卸载失败"));
    assert!(app
        .state
        .as_ref()
        .unwrap()
        .cores
        .iter()
        .any(|c| c.entry == old));

    app.core_index = 1;
    app.handle_key(KeyCode::Char('d'), KeyModifiers::NONE);
    let ok_work = app.handle_key(KeyCode::Char('y'), KeyModifiers::NONE);
    let mut seen_req = None;
    drive_mock(&mut app, ok_work, &mut |req| match req {
        Request::UninstallCore { version, entry } => {
            seen_req = Some((version.clone(), entry.clone()));
            inv.cores.retain(|c| c.entry != old);
            Ok(Response::Message(ActionMessage {
                message: format!("已卸载内核 {version}"),
            }))
        }
        _ => refresh_arm(req, &inv, &tui, &shared),
    });
    assert_eq!(seen_req, Some(("0.1.5-rc.1".into(), old.into())));
    assert!(app
        .state
        .as_ref()
        .unwrap()
        .cores
        .iter()
        .any(|c| c.entry == active));
    assert!(!app
        .state
        .as_ref()
        .unwrap()
        .cores
        .iter()
        .any(|c| c.entry == old));
}

#[test]
fn renders_all_five_tabs_and_overlays_at_small_and_wide_sizes() {
    let mut app = App::new(None);
    let mut inv = base_inventory();
    inv.log_tail = (0..60)
        .map(|i| format!("12:00:{i:02} · sample log line"))
        .collect::<Vec<_>>()
        .join("\n");
    let tui = base_tui_inventory();
    let shared = drifted_shared_report();
    init_app(&mut app, &inv, &tui, &shared);
    app.doctor = DoctorView::Loaded(mock_doctor_report());
    app.doctor_show = true;

    for (w, h) in [(80u16, 24u16), (140, 42)] {
        for tab in Tab::ALL {
            app.switch_tab(tab);
            let out = render_to_string(&mut app, w, h);
            assert!(!out.trim().is_empty(), "tab {tab:?} at {w}x{h}");
        }
        // 窄终端使用紧凑页签名，宽终端使用完整页签名。
        app.switch_tab(Tab::Tui);
        let tui_screen = render_to_string(&mut app, w, h);
        if w < 100 {
            assert!(tui_screen.contains("3 TUI"));
        } else {
            assert!(tui_screen.contains("3 dsh-tui"));
            assert!(tui_screen.contains("Profile: 0.21.1"));
            assert!(tui_screen.contains("[未对齐]"));
        }

        app.switch_tab(Tab::Kernel);
        app.input_mode = InputMode::ConfirmUninstallCore {
            version: "0.1.5-rc.1".into(),
            entry: "/managed/old/lib/bin.js".into(),
            uninstall_path: "/managed/old".into(),
        };
        let _ = render_to_string(&mut app, w, h);

        app.switch_tab(Tab::Tui);
        app.input_mode = InputMode::ConfirmUninstallTui {
            version: "0.19.0".into(),
            entry: "/managed/tui/0.19.0/bin/dsh-tui.js".into(),
            uninstall_path: "/managed/tui/0.19.0".into(),
        };
        let tui_modal = render_to_string(&mut app, w, h);
        assert!(tui_modal.contains("卸载 dsh-tui 确认"));
        assert!(tui_modal.contains("/managed/tui/0.19.0"));

        app.switch_tab(Tab::Plugins);
        app.input_mode = InputMode::ConfirmShared {
            action: SharedAction::Unify(ProfileConfigPriority::WebFirst),
        };
        let shared_modal = render_to_string(&mut app, w, h);
        assert!(shared_modal.contains("整合为共享配置（Web 优先）"));
        assert!(shared_modal.contains("隔离 DSH_HOME"));

        app.plugin_focus = PluginFocus::Installed;
        app.input_mode = InputMode::ConfirmRemovePlugin {
            profile: "web".into(),
            package: "dsh-better-sidebar".into(),
        };
        let _ = render_to_string(&mut app, w, h);
        app.input_mode = InputMode::Normal;
    }
}

#[test]
fn mouse_clicks_header_tabs_refresh_and_quit() {
    let mut app = App::new(None);
    let inv = base_inventory();
    let tui = base_tui_inventory();
    let shared = base_shared_report();
    let mut refreshes = 0;

    click_text(&mut app, 130, 38, "2 内核版本", &mut |_| unreachable!());
    assert_eq!(app.tab, Tab::Kernel);

    click_text(&mut app, 130, 38, "3 dsh-tui", &mut |_| unreachable!());
    assert_eq!(app.tab, Tab::Tui);

    click_text(&mut app, 130, 38, "4 插件与配置", &mut |_| unreachable!());
    assert_eq!(app.tab, Tab::Plugins);

    click_text(&mut app, 130, 38, "5 操作日志", &mut |_| unreachable!());
    assert_eq!(app.tab, Tab::Logs);

    click_text(&mut app, 130, 38, "[R 刷新]", &mut |req| {
        if matches!(req, Request::Status) {
            refreshes += 1;
        }
        refresh_arm(req, &inv, &tui, &shared)
    });
    assert_eq!(refreshes, 1);

    click_text(&mut app, 130, 38, "[q 退出]", &mut |_| unreachable!());
    assert!(app.should_quit);
}

#[test]
fn mouse_clicks_launch_buttons_respect_kernel_state() {
    let mut app = App::new(None);
    let mut inv = base_inventory();
    let tui = base_tui_inventory();
    let shared = base_shared_report();
    init_app(&mut app, &inv, &tui, &shared);

    // Without kernel, clicking open normal / safe does nothing.
    let mut fired = Vec::new();
    click_text(&mut app, 130, 38, "[o] 普通 Web", &mut |req| {
        fired.push(req.clone());
        refresh_arm(req, &inv, &tui, &shared)
    });
    click_text(&mut app, 130, 38, "[s] 安全 Web", &mut |req| {
        fired.push(req.clone());
        refresh_arm(req, &inv, &tui, &shared)
    });
    assert!(fired.is_empty());

    // With kernel, clicking launch & stop buttons emits exact requests.
    inv.core = Some(CoreMeta {
        version: "0.1.5-rc.1".into(),
        entry: "/dsh/bin.js".into(),
        root: "/dsh".into(),
    });
    inv.normal_running = true;
    inv.safe_running = true;
    let ref_work = app.request_refresh(false);
    drive_mock(&mut app, ref_work, &mut |req| refresh_arm(req, &inv, &tui, &shared));

    for label in ["[o] 普通 Web", "[x] 停后端", "[s] 安全 Web", "[k] 停安全"] {
        click_text(&mut app, 130, 38, label, &mut |req| match req {
            Request::OpenNormal | Request::OpenSafe => {
                fired.push(req.clone());
                Ok(Response::Open(OpenResult {
                    url: "http://127.0.0.1:3080/?token=t".into(),
                    version: "0.1.5-rc.1".into(),
                    mode: "normal".into(),
                    started: false,
                }))
            }
            Request::StopNormal | Request::StopSafe => {
                fired.push(req.clone());
                Ok(Response::Message(ActionMessage {
                    message: "ok".into(),
                }))
            }
            _ => refresh_arm(req, &inv, &tui, &shared),
        });
    }
    assert_eq!(
        fired,
        vec![
            Request::OpenNormal,
            Request::StopNormal,
            Request::OpenSafe,
            Request::StopSafe
        ]
    );

    click_text(&mut app, 130, 38, "[g] 进入版本管理 →", &mut |_| unreachable!());
    assert_eq!(app.tab, Tab::Kernel);
}

#[test]
fn launch_tab_open_mode_toggle_and_tui_handoff_buttons() {
    let mut app = App::new(None);
    let inv = base_inventory();
    let tui = base_tui_inventory();
    let shared = base_shared_report();
    init_app(&mut app, &inv, &tui, &shared);
    assert_eq!(app.open_mode, OpenMode::Browser);

    // [m] 循环切换打开方式。
    click_text(&mut app, 140, 42, "[m] 打开方式:", &mut |_| unreachable!());
    assert_eq!(app.open_mode, OpenMode::WebView);
    app.handle_key(KeyCode::Char('m'), KeyModifiers::NONE);
    assert_eq!(app.open_mode, OpenMode::Auto);
    app.handle_key(KeyCode::Char('m'), KeyModifiers::NONE);
    assert_eq!(app.open_mode, OpenMode::Browser);

    // [t] / [u] 发起 TTY 交接请求；[j] 跳转管理页。
    let mut fired = Vec::new();
    click_text(&mut app, 140, 42, "[t] 启动 dsh-tui", &mut |req| {
        match req {
            Request::PrepareTuiLaunch { .. } => {
                fired.push(req.clone());
                Ok(Response::TuiLaunch(dsh_core::TuiLaunchPlan {
                command: "/managed/tui/0.20.2/bin/dsh-tui.js".into(),
                args: vec![],
                cwd: "/home/demo".into(),
                dsh_home: "/home/demo/.dsh".into(),
                env: Default::default(),
                mode: "normal".into(),
                safe: false,
                version: Some("0.20.2".into()),
                }))
            }
            _ => refresh_arm(req, &inv, &tui, &shared),
        }
    });
    assert_eq!(fired, vec![Request::PrepareTuiLaunch { safe: false }]);
    assert!(app.notice.contains("交接"));

    let work = app.handle_key(KeyCode::Char('u'), KeyModifiers::NONE);
    assert_eq!(work[0].request, Request::PrepareTuiLaunch { safe: true });
    drive_mock(&mut app, work, &mut |req| match req {
        Request::PrepareTuiLaunch { .. } => Ok(Response::TuiLaunch(dsh_core::TuiLaunchPlan {
            command: "/managed/tui/0.20.2/bin/dsh-tui.js".into(),
            args: vec![],
            cwd: "/home/demo/.local/share/dsh-tauri/safe-runs/tui-session-x".into(),
            dsh_home: "/home/demo/.local/share/dsh-tauri/safe-runs/tui-session-x".into(),
            env: Default::default(),
            mode: "safe".into(),
            safe: true,
            version: Some("0.20.2".into()),
        })),
        _ => refresh_arm(req, &inv, &tui, &shared),
    });

    click_text(&mut app, 140, 42, "[j] 管理 dsh-tui →", &mut |_| unreachable!());
    assert_eq!(app.tab, Tab::Tui);
}

#[test]
fn tui_exited_event_reports_code_and_refreshes_silently() {
    let mut app = App::new(None);
    let inv = base_inventory();
    let tui = base_tui_inventory();
    let shared = base_shared_report();
    init_app(&mut app, &inv, &tui, &shared);
    app.busy = true;

    let follow = app.handle_work_event(WorkEvent::TuiExited {
        safe: false,
        code: Some(3),
        error: None,
    });
    assert!(!app.busy);
    assert!(app.notice.contains("退出码 3"));
    assert!(follow.iter().any(|w| w.request == Request::Status));
    assert!(follow.iter().any(|w| w.request == Request::TuiInventory));
    assert!(follow
        .iter()
        .any(|w| w.request == Request::SharedConfigStatus));

    // 完成静默刷新后才允许下一轮刷新。
    drive_mock(&mut app, follow, &mut |req| refresh_arm(req, &inv, &tui, &shared));

    let follow = app.handle_work_event(WorkEvent::TuiExited {
        safe: true,
        code: None,
        error: None,
    });
    assert!(app.notice.contains("被信号终止"));
    assert!(!follow.is_empty());

    app.handle_work_event(WorkEvent::TuiExited {
        safe: false,
        code: None,
        error: Some("无法启动".into()),
    });
    assert_eq!(app.notice_kind, NoticeKind::Error);
    assert!(app.notice.contains("交接失败"));
}

#[test]
fn startup_tui_mode_dispatches_handoff_after_first_refresh() {
    let mut app = App::new(Some("tui".into()));
    let inv = base_inventory();
    let tui = base_tui_inventory();
    let shared = base_shared_report();
    let mut seen = Vec::new();
    let init = app.request_initial_refresh();
    drive_mock(&mut app, init, &mut |req| {
        seen.push(req.clone());
        match req {
            Request::PrepareTuiLaunch { safe } => {
                assert!(!safe);
                Ok(Response::Message(ActionMessage {
                    message: "ok".into(),
                }))
            }
            _ => refresh_arm(req, &inv, &tui, &shared),
        }
    });
    assert!(seen.contains(&Request::PrepareTuiLaunch { safe: false }));

    let mut app = App::new(Some("safe-tui".into()));
    let mut seen = Vec::new();
    let init = app.request_initial_refresh();
    drive_mock(&mut app, init, &mut |req| {
        seen.push(req.clone());
        match req {
            Request::PrepareTuiLaunch { safe } => {
                assert!(safe);
                Ok(Response::Message(ActionMessage {
                    message: "ok".into(),
                }))
            }
            _ => refresh_arm(req, &inv, &tui, &shared),
        }
    });
    assert!(seen.contains(&Request::PrepareTuiLaunch { safe: true }));
}

#[test]
fn tui_tab_versions_query_install_and_align() {
    let mut app = App::new(None);
    let inv = base_inventory();
    let tui = base_tui_inventory();
    let shared = base_shared_report();
    init_app(&mut app, &inv, &tui, &shared);
    app.switch_tab(Tab::Tui);

    // [f] 固定查询 @deepseek-harness-tui/dsh-tui。
    let work = app.handle_key(KeyCode::Char('f'), KeyModifiers::NONE);
    let mut fetched = None;
    drive_mock(&mut app, work, &mut |req| match req {
        Request::Versions { package } => {
            fetched = Some(package.clone());
            Ok(Response::Versions(VersionsResult {
                package: package.clone(),
                versions: vec!["0.22.0".into(), "0.21.1".into(), "0.20.2".into()],
                tags: BTreeMap::from([("latest".into(), "0.22.0".into())]),
            }))
        }
        Request::VersionInfo { package, version } => {
            assert_eq!(package, TUI_PACKAGE);
            Ok(Response::VersionInfo(mock_version_info(
                package,
                version,
                Some("0.1.5-rc.1"),
            )))
        }
        _ => refresh_arm(req, &inv, &tui, &shared),
    });
    assert_eq!(fetched.as_deref(), Some(TUI_PACKAGE));
    assert_eq!(app.tui_query.version_input, "0.20.2"); // 当前启动器版本优先

    // 精确版本输入后一键安装（同步更新启动器 + profile）。
    app.set_field_value(EditField::TuiVersion, "0.21.1");

    // [i] 一键安装（同步更新启动器 + profile）。
    let work = app.handle_key(KeyCode::Char('i'), KeyModifiers::NONE);
    assert_eq!(work[0].request, Request::InstallTui { version: "0.21.1".into() });
    drive_mock(&mut app, work, &mut |req| match req {
        Request::InstallTui { .. } => Ok(Response::Message(ActionMessage {
            message: "已安装并切换至 dsh-tui 0.21.1。".into(),
        })),
        _ => refresh_arm(req, &inv, &tui, &shared),
    });
    assert!(app.notice.contains("已安装并切换"));

    // [a] 对齐到 Profile：把启动器升到 profile 版本。
    let work = app.handle_key(KeyCode::Char('a'), KeyModifiers::NONE);
    assert_eq!(work[0].request, Request::InstallTui { version: "0.21.1".into() });
    drive_mock(&mut app, work, &mut |req| match req {
        Request::InstallTui { .. } => Ok(Response::Message(ActionMessage {
            message: "已对齐".into(),
        })),
        _ => refresh_arm(req, &inv, &tui, &shared),
    });

    // [A] 对齐到启动器：profile 跟随当前启动器。
    let work = app.handle_key(KeyCode::Char('A'), KeyModifiers::NONE);
    assert_eq!(work[0].request, Request::AlignTui);
    drive_mock(&mut app, work, &mut |req| match req {
        Request::AlignTui => Ok(Response::Message(ActionMessage {
            message: "已对齐：profiles/dsh-tui 已同步到当前 dsh-tui 0.20.2。".into(),
        })),
        _ => refresh_arm(req, &inv, &tui, &shared),
    });

    // 点击对齐按钮同样生效。
    click_text(&mut app, 140, 42, "[A] 对齐到启动器", &mut |req| match req {
        Request::AlignTui => Ok(Response::Message(ActionMessage {
            message: "已对齐".into(),
        })),
        _ => refresh_arm(req, &inv, &tui, &shared),
    });
}

#[test]
fn tui_tab_doctor_report_render_and_scroll() {
    let mut app = App::new(None);
    let inv = base_inventory();
    let tui = base_tui_inventory();
    let shared = base_shared_report();
    init_app(&mut app, &inv, &tui, &shared);
    app.switch_tab(Tab::Tui);

    let work = app.handle_key(KeyCode::Char('D'), KeyModifiers::NONE);
    assert_eq!(work[0].request, Request::TuiDoctor);
    assert!(matches!(app.doctor, DoctorView::Loading));
    drive_mock(&mut app, work, &mut |req| match req {
        Request::TuiDoctor => Ok(Response::TuiDoctor(mock_doctor_report())),
        _ => refresh_arm(req, &inv, &tui, &shared),
    });
    assert!(matches!(app.doctor, DoctorView::Loaded(_)));
    assert!(app.doctor_show);

    let screen = render_to_string(&mut app, 140, 42);
    assert!(screen.contains("诊断报告"));
    assert!(screen.contains("✓ node"));
    assert!(screen.contains("✗ alignment"));
    assert!(screen.contains("2 项待处理"));

    // 过期诊断响应被丢弃。
    let stale_gen = app.doctor_gen;
    app.doctor_gen += 1;
    app.handle_work_event(WorkEvent::Completed {
        kind: dsh_manager::app::WorkKind::Doctor { gen: stale_gen },
        result: Ok(Response::TuiDoctor(mock_doctor_report())),
    });
    assert!(matches!(app.doctor, DoctorView::Loaded(_)));

    // 滚轮在报告区滚动（无需键盘焦点）。
    let (screen, hits) = render_with_hits(&mut app, 140, 42);
    let (col, row) = find_pos(&screen, "诊断报告");
    app.report_max_scroll = 10;
    app.report_scroll = 5;
    app.handle_mouse_scroll(col, row + 1, -1, &hits);
    assert!(app.report_scroll < 5);
}

#[test]
fn tui_uninstall_confirmation_masks_background_and_targets_entry() {
    let mut app = App::new(None);
    let inv = base_inventory();
    let mut tui = base_tui_inventory();
    let shared = base_shared_report();
    init_app(&mut app, &inv, &tui, &shared);
    app.switch_tab(Tab::Tui);

    // 当前使用中的版本不可卸载。
    app.managed_index = 0;
    app.handle_key(KeyCode::Char('d'), KeyModifiers::NONE);
    assert_eq!(app.input_mode, InputMode::Normal);

    // 旧托管版本可卸载：弹出确认模态。
    app.managed_index = 1;
    app.handle_key(KeyCode::Char('d'), KeyModifiers::NONE);
    assert!(matches!(app.input_mode, InputMode::ConfirmUninstallTui { .. }));
    let modal = render_to_string(&mut app, 140, 42);
    assert!(modal.contains("/managed/tui/0.19.0"));

    // 模态遮罩：背景页签点击被忽略，滚轮也被忽略。
    click_text(&mut app, 140, 42, "2 内核版本", &mut |_| unreachable!());
    assert_eq!(app.tab, Tab::Tui);
    assert!(matches!(app.input_mode, InputMode::ConfirmUninstallTui { .. }));
    let (screen, hits) = render_with_hits(&mut app, 140, 42);
    let (col, row) = find_pos(&screen, "本机托管版本");
    let before = app.managed_index;
    app.handle_mouse_scroll(col, row + 1, 1, &hits);
    assert_eq!(app.managed_index, before);

    // 取消。
    click_text(&mut app, 140, 42, "[n / Esc] 取消", &mut |_| unreachable!());
    assert_eq!(app.input_mode, InputMode::Normal);

    // 确认：精确指向所选 entry。
    app.handle_key(KeyCode::Char('d'), KeyModifiers::NONE);
    let mut seen = None;
    let work = app.handle_key(KeyCode::Char('y'), KeyModifiers::NONE);
    drive_mock(&mut app, work, &mut |req| match req {
        Request::UninstallTui { version, entry } => {
            seen = Some((version.clone(), entry.clone()));
            tui.versions.retain(|v| v.entry != entry.as_str());
            Ok(Response::Message(ActionMessage {
                message: format!("已卸载 dsh-tui {version}。"),
            }))
        }
        _ => refresh_arm(req, &inv, &tui, &shared),
    });
    assert_eq!(
        seen,
        Some((
            "0.19.0".into(),
            "/managed/tui/0.19.0/bin/dsh-tui.js".into()
        ))
    );
    assert!(app.notice.contains("已卸载 dsh-tui 0.19.0"));
    assert!(!app.busy);

    // 鼠标路径：点击行选中 → 点击 [d] 卸载 → 点击确认。
    app.tui = Some(base_tui_inventory());
    app.managed_index = 1;
    click_text(&mut app, 140, 42, "0.19.0", &mut |_| unreachable!());
    assert_eq!(app.managed_index, 1);
    click_text(&mut app, 140, 42, "[d] 卸载", &mut |_| unreachable!());
    assert!(matches!(app.input_mode, InputMode::ConfirmUninstallTui { .. }));
    click_text(&mut app, 140, 42, "[y] 确认卸载", &mut |req| match req {
        Request::UninstallTui { .. } => Ok(Response::Message(ActionMessage {
            message: "已卸载".into(),
        })),
        _ => refresh_arm(req, &inv, &tui, &shared),
    });
    assert_eq!(app.input_mode, InputMode::Normal);
}

#[test]
fn tui_managed_list_click_and_wheel_regression() {
    let mut app = App::new(None);
    let inv = base_inventory();
    let tui = base_tui_inventory();
    let shared = base_shared_report();
    init_app(&mut app, &inv, &tui, &shared);
    app.switch_tab(Tab::Tui);
    app.managed_index = 1;

    let (screen, hits) = render_with_hits(&mut app, 140, 42);
    let (col, row) = find_pos(&screen, "[当前使用]");
    app.handle_mouse_scroll(col, row, -1, &hits);
    assert_eq!(app.managed_index, 0);
    app.handle_mouse_scroll(col, row, 1, &hits);
    assert_eq!(app.managed_index, 1);

    // 点击版本行选中。
    click_text(&mut app, 140, 42, "[当前使用]", &mut |_| unreachable!());
    assert_eq!(app.managed_index, 0);
    assert_eq!(app.tui_focus, TuiFocus::Managed);

    // Enter 切换选中版本（非当前）。
    app.managed_index = 1;
    let work = app.handle_key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        work[0].request,
        Request::SwitchTui {
            version: "0.19.0".into(),
            entry: Some("/managed/tui/0.19.0/bin/dsh-tui.js".into()),
        }
    );
}

#[test]
fn shared_config_unify_merge_split_with_confirm_and_modal_mask() {
    let mut app = App::new(None);
    let inv = base_inventory();
    let tui = base_tui_inventory();
    let mut shared = base_shared_report();
    init_app(&mut app, &inv, &tui, &shared);
    app.switch_tab(Tab::Plugins);

    // 面板展示状态与条目摘要。
    let panel = render_to_string(&mut app, 140, 42);
    assert!(panel.contains("Web + TUI 共享配置"));
    assert!(panel.contains("未整合"));
    assert!(panel.contains("[W] 整合(Web 优先)"));

    // [W] → 二次确认模态；背景点击被遮罩。
    app.handle_key(KeyCode::Char('W'), KeyModifiers::NONE);
    assert!(matches!(
        app.input_mode,
        InputMode::ConfirmShared { action: SharedAction::Unify(ProfileConfigPriority::WebFirst) }
    ));
    click_text(&mut app, 140, 42, "5 操作日志", &mut |_| unreachable!());
    assert_eq!(app.tab, Tab::Plugins);
    assert!(app.input_mode.is_modal());

    // 取消不产生请求。
    let cancel = app.handle_key(KeyCode::Esc, KeyModifiers::NONE);
    assert!(cancel.is_empty());
    assert_eq!(app.input_mode, InputMode::Normal);

    // 确认整合：Web 优先。
    app.handle_key(KeyCode::Char('W'), KeyModifiers::NONE);
    let mut seen = Vec::new();
    let work = app.handle_key(KeyCode::Char('y'), KeyModifiers::NONE);
    shared = SharedConfigStatusReport {
        status: SharedConfigStatus::Unified,
        shared_exists: true,
        shared_count: 3,
        ..shared.clone()
    };
    drive_mock(&mut app, work, &mut |req| {
        seen.push(req.clone());
        match req {
            Request::UnifyProfileConfig { priority } => {
                assert_eq!(*priority, ProfileConfigPriority::WebFirst);
                Ok(Response::Message(ActionMessage {
                    message: "已统一共享配置".into(),
                }))
            }
            _ => refresh_arm(req, &inv, &tui, &shared),
        }
    });
    assert!(seen.contains(&Request::UnifyProfileConfig {
        priority: ProfileConfigPriority::WebFirst
    }));
    assert_eq!(app.shared_priority, ProfileConfigPriority::WebFirst);
    let unified = render_to_string(&mut app, 140, 42);
    assert!(unified.contains("已整合"));

    // 漂移 → [M] 合并漂移项（沿用上次优先侧）。
    shared = drifted_shared_report();
    let ref_work = app.request_refresh(false);
    drive_mock(&mut app, ref_work, &mut |req| refresh_arm(req, &inv, &tui, &shared));
    let drifted = render_to_string(&mut app, 140, 42);
    assert!(drifted.contains("检测到漂移"));

    app.shared_expanded = true;
    let expanded = render_to_string(&mut app, 140, 42);
    assert!(expanded.contains("漂移条目: llm-pi-ai"));
    assert!(expanded.contains("仅 dsh-tui: tui-extra"));

    click_text(&mut app, 140, 42, "[M] 合并漂移", &mut |_| unreachable!());
    assert!(matches!(
        app.input_mode,
        InputMode::ConfirmShared { action: SharedAction::MergeDrift }
    ));
    let work = app.handle_key(KeyCode::Char('y'), KeyModifiers::NONE);
    let mut merged_priority = None;
    drive_mock(&mut app, work, &mut |req| match req {
        Request::UnifyProfileConfig { priority } => {
            merged_priority = Some(*priority);
            Ok(Response::Message(ActionMessage {
                message: "已合并".into(),
            }))
        }
        _ => refresh_arm(req, &inv, &tui, &shared),
    });
    assert_eq!(merged_priority, Some(ProfileConfigPriority::WebFirst));

    // [U] 拆回独立配置（点击路径 + 确认）。
    click_text(&mut app, 140, 42, "[U] 拆回独立", &mut |_| unreachable!());
    assert!(matches!(
        app.input_mode,
        InputMode::ConfirmShared { action: SharedAction::Split }
    ));
    let mut split_seen = false;
    click_text(&mut app, 140, 42, "[y] 确认执行", &mut |req| match req {
        Request::SplitProfileConfig => {
            split_seen = true;
            Ok(Response::Message(ActionMessage {
                message: "已拆回独立配置".into(),
            }))
        }
        _ => refresh_arm(req, &inv, &tui, &shared),
    });
    assert!(split_seen);
    assert!(app.notice.contains("已拆回独立配置"));

    // TUI 优先整合按钮。
    click_text(&mut app, 140, 42, "[T] 整合(TUI 优先)", &mut |_| unreachable!());
    assert!(matches!(
        app.input_mode,
        InputMode::ConfirmShared { action: SharedAction::Unify(ProfileConfigPriority::TuiFirst) }
    ));
    let work = app.handle_key(KeyCode::Char('y'), KeyModifiers::NONE);
    let mut tui_priority = None;
    drive_mock(&mut app, work, &mut |req| match req {
        Request::UnifyProfileConfig { priority } => {
            tui_priority = Some(*priority);
            Ok(Response::Message(ActionMessage {
                message: "已统一".into(),
            }))
        }
        _ => refresh_arm(req, &inv, &tui, &shared),
    });
    assert_eq!(tui_priority, Some(ProfileConfigPriority::TuiFirst));
    assert_eq!(app.shared_priority, ProfileConfigPriority::TuiFirst);
}

#[test]
fn shared_merge_requires_existing_shared_config() {
    let mut app = App::new(None);
    let inv = base_inventory();
    let tui = base_tui_inventory();
    let shared = base_shared_report(); // shared_exists = false
    init_app(&mut app, &inv, &tui, &shared);
    app.switch_tab(Tab::Plugins);

    app.handle_key(KeyCode::Char('M'), KeyModifiers::NONE);
    assert_eq!(app.input_mode, InputMode::Normal);
    assert!(app.notice.contains("尚未整合"));
    app.handle_key(KeyCode::Char('U'), KeyModifiers::NONE);
    assert_eq!(app.input_mode, InputMode::Normal);
}

#[test]
fn plugin_protection_and_cross_profile_sync() {
    let mut app = App::new(None);
    let inv = base_inventory();
    let tui = base_tui_inventory();
    let shared = base_shared_report();
    init_app(&mut app, &inv, &tui, &shared);
    app.switch_tab(Tab::Plugins);

    // 切到 dsh-tui profile：dsh-tui 插件受保护。
    app.selected_profile = "dsh-tui".into();
    app.plugin_index = 0;
    assert!(app.selected_plugin_protected());
    let screen = render_to_string(&mut app, 140, 42);
    assert!(screen.contains("[受保护]"));

    let work = app.handle_key(KeyCode::Char('t'), KeyModifiers::NONE);
    assert!(work.is_empty());
    assert!(app.notice.contains("页签 3"));
    // 查看/切换版本同样受保护：返回 None 并提示前往页签 3。
    let work = app.action_view_switch_selected_plugin();
    assert!(work.is_none());
    assert!(app.notice.contains("页签 3"));
    app.handle_key(KeyCode::Char('r'), KeyModifiers::NONE);
    assert_eq!(app.input_mode, InputMode::Normal);
    let work = app.handle_key(KeyCode::Char('S'), KeyModifiers::NONE);
    assert!(work.is_empty());

    // 点击受保护插件的移除按钮同样被拒绝。
    click_text(&mut app, 140, 42, "[r] 移除", &mut |_| unreachable!());
    assert_eq!(app.input_mode, InputMode::Normal);
    assert!(app.notice.contains("页签 3"));

    // web profile 的第三方插件可同步到 dsh-tui。
    app.selected_profile = "web".into();
    app.plugin_index = 0;
    assert!(!app.selected_plugin_protected());
    let mut seen = None;
    let work = app.handle_key(KeyCode::Char('S'), KeyModifiers::NONE);
    drive_mock(&mut app, work, &mut |req| match req {
        Request::PluginSync {
            from_profile,
            to_profile,
            package,
        } => {
            seen = Some((from_profile.clone(), to_profile.clone(), package.clone()));
            Ok(Response::Message(ActionMessage {
                message: "已同步".into(),
            }))
        }
        _ => refresh_arm(req, &inv, &tui, &shared),
    });
    assert_eq!(
        seen,
        Some(("web".into(), "dsh-tui".into(), "dsh-better-sidebar".into()))
    );

    // 反向：dsh-tui 的非保护插件同步到 web（此处用点击路径验证按钮标签）。
    app.selected_profile = "web".into();
    click_text(&mut app, 140, 42, "[S] 同步到 dsh-tui", &mut |req| match req {
        Request::PluginSync { to_profile, .. } => {
            assert_eq!(to_profile, "dsh-tui");
            Ok(Response::Message(ActionMessage {
                message: "已同步".into(),
            }))
        }
        _ => refresh_arm(req, &inv, &tui, &shared),
    });

    // 非前端 profile 不支持同步。
    app.selected_profile = "headless".into();
    let work = app.handle_key(KeyCode::Char('S'), KeyModifiers::NONE);
    assert!(work.is_empty());
    assert!(app.notice.contains("web ↔ dsh-tui"));
}

#[test]
fn browser_safe_mode_localhost_rewrite_and_token_redaction() {
    // 安全模式：127.0.0.1 → localhost（Cookie 隔离）；普通模式保持原样。
    let safe = Url::parse("http://127.0.0.1:3081/?token=secret123").unwrap();
    let rewritten = browser_url_for_mode(&safe, WebViewMode::Safe).unwrap();
    assert_eq!(rewritten.host_str(), Some("localhost"));
    assert!(rewritten.as_str().contains("token=secret123"));
    let normal = Url::parse("http://127.0.0.1:3080/?token=abc").unwrap();
    assert_eq!(
        browser_url_for_mode(&normal, WebViewMode::Normal)
            .unwrap()
            .host_str(),
        Some("127.0.0.1")
    );

    // 参数数组直调，绝不拼接 shell 字符串。
    let (exe, args) =
        browser_open_command(&rewritten, BrowserPlatform::Linux, None, None).unwrap();
    assert_eq!(exe, "xdg-open");
    assert_eq!(args, vec![rewritten.as_str().to_string()]);
    let (exe, args) = browser_open_command(
        &rewritten,
        BrowserPlatform::Wsl,
        Some(Path::new("/usr/bin/wslview")),
        None,
    )
    .unwrap();
    assert_eq!(exe, "/usr/bin/wslview");
    assert_eq!(args.len(), 1);
    let (exe, args) = browser_open_command(&rewritten, BrowserPlatform::Wsl, None, None).unwrap();
    assert_eq!(exe, "/mnt/c/Windows/System32/rundll32.exe");
    assert_eq!(args[0], "url.dll,FileProtocolHandler");
    assert_eq!(args[1], rewritten.as_str());

    // 状态栏 / 日志中的 token 脱敏。
    let shown = dsh_core::validation::redact(rewritten.as_str());
    assert!(!shown.contains("secret123"));
    assert!(shown.contains("token=[REDACTED]"));
}

#[test]
fn mouse_clicks_kernel_versions_compat_expand_and_uninstall_modal() {
    let active = "/managed/current/lib/bin.js";
    let old = "/managed/old/lib/bin.js";
    let mut inv = base_inventory();
    inv.core = Some(CoreMeta {
        version: "0.1.5-rc.1".into(),
        entry: active.into(),
        root: "/managed/current".into(),
    });
    inv.core_error = None;
    inv.cores = vec![
        CoreEntry {
            version: "0.1.5-rc.1".into(),
            entry: active.into(),
            root: "/managed/current".into(),
            current: true,
            uninstall_kind: Some("managed".into()),
            uninstall_path: Some("/managed/current".into()),
            can_uninstall: false,
            uninstall_reason: "请先切换到其他内核，再卸载当前版本。".into(),
        },
        CoreEntry {
            version: "0.1.5-rc.1".into(),
            entry: old.into(),
            root: "/managed/old".into(),
            current: false,
            uninstall_kind: Some("managed".into()),
            uninstall_path: Some("/managed/old".into()),
            can_uninstall: true,
            uninstall_reason: String::new(),
        },
    ];
    let tui = base_tui_inventory();
    let shared = base_shared_report();

    let mut app = App::new(None);
    init_app(&mut app, &inv, &tui, &shared);

    click_text(&mut app, 135, 40, "2 内核版本", &mut |_| unreachable!());
    click_text(&mut app, 135, 40, "[f] 获取可用版本", &mut |req| match req {
        Request::Versions { package } => Ok(Response::Versions(VersionsResult {
            package: package.clone(),
            versions: vec!["0.1.7-rc.2".into(), "0.1.5-rc.1".into()],
            tags: BTreeMap::from([("latest".into(), "0.1.7-rc.2".into())]),
        })),
        Request::VersionInfo { package, version } => Ok(Response::VersionInfo(mock_version_info(
            package,
            version,
            Some("0.1.5-rc.1"),
        ))),
        _ => refresh_arm(req, &inv, &tui, &shared),
    });

    click_text(&mut app, 135, 40, "0.1.7-rc.2 · latest", &mut |req| match req {
        Request::VersionInfo { package, version } => Ok(Response::VersionInfo(mock_version_info(
            package,
            version,
            Some("0.1.5-rc.1"),
        ))),
        _ => refresh_arm(req, &inv, &tui, &shared),
    });
    assert_eq!(app.core_query.version_input, "0.1.7-rc.2");

    click_text(&mut app, 135, 40, "▶ agent-teams", &mut |_| unreachable!());
    let expanded = render_to_string(&mut app, 135, 40);
    assert!(expanded.contains("▼ agent-teams"));
    assert!(expanded.contains("@deepseek-ai/dsh: 0.1.5-rc.1"));

    click_text(&mut app, 135, 40, old, &mut |_| unreachable!());
    assert_eq!(app.core_index, 1);

    click_text(&mut app, 135, 40, "[d] 卸载选中版本", &mut |_| unreachable!());
    assert!(matches!(app.input_mode, InputMode::ConfirmUninstallCore { .. }));

    // Background tab click while modal open is ignored
    click_text(&mut app, 135, 40, "1 启动与前端", &mut |_| unreachable!());
    assert_eq!(app.tab, Tab::Kernel);
    assert!(matches!(app.input_mode, InputMode::ConfirmUninstallCore { .. }));

    click_text(&mut app, 135, 40, "[n / Esc] 取消", &mut |_| unreachable!());
    assert_eq!(app.input_mode, InputMode::Normal);

    click_text(&mut app, 135, 40, "[d] 卸载选中版本", &mut |_| unreachable!());
    let mut uninstalled = None;
    click_text(&mut app, 135, 40, "[y] 确认卸载", &mut |req| match req {
        Request::UninstallCore { version, entry } => {
            uninstalled = Some((version.clone(), entry.clone()));
            inv.cores.retain(|c| c.entry != old);
            Ok(Response::Message(ActionMessage {
                message: "已卸载".into(),
            }))
        }
        _ => refresh_arm(req, &inv, &tui, &shared),
    });
    assert_eq!(uninstalled, Some(("0.1.5-rc.1".into(), old.into())));
}

#[test]
fn mouse_clicks_plugin_inputs_and_buttons_and_hover_scroll() {
    let mut app = App::new(None);
    let mut inv = base_inventory();
    inv.log_tail = (0..80)
        .map(|i| format!("12:00:{i:02} · line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let tui = base_tui_inventory();
    let shared = base_shared_report();
    init_app(&mut app, &inv, &tui, &shared);

    click_text(&mut app, 135, 40, "4 插件与配置", &mut |_| unreachable!());
    assert_eq!(app.tab, Tab::Plugins);

    click_text(&mut app, 135, 40, "npm 包名 [n]:", &mut |_| unreachable!());
    assert_eq!(app.input_mode, InputMode::Editing(EditField::PluginPackage));
    for c in "dsh-better-sidebar".chars() {
        app.handle_key(KeyCode::Char(c), KeyModifiers::NONE);
    }
    let mut fetched_pkg = None;
    click_text(&mut app, 135, 40, "[f] 获取可用版本", &mut |req| match req {
        Request::Versions { package } => {
            fetched_pkg = Some(package.clone());
            Ok(Response::Versions(VersionsResult {
                package: package.clone(),
                versions: vec!["0.22.1".into(), "0.19.1".into()],
                tags: BTreeMap::from([("latest".into(), "0.22.1".into())]),
            }))
        }
        Request::VersionInfo { package, version } => Ok(Response::VersionInfo(mock_version_info(
            package, version, None,
        ))),
        _ => refresh_arm(req, &inv, &tui, &shared),
    });
    assert_eq!(app.input_mode, InputMode::Normal);
    assert_eq!(fetched_pkg.as_deref(), Some("dsh-better-sidebar"));

    click_text(&mut app, 135, 40, "dsh-kernel-launcher", &mut |_| unreachable!());
    assert_eq!(app.plugin_index, 1);
    let mut toggled = None;
    click_text(&mut app, 135, 40, "[t] 停用", &mut |req| match req {
        Request::PluginToggle { package, enabled, .. } => {
            toggled = Some((package.clone(), *enabled));
            Ok(Response::Message(ActionMessage {
                message: "已更新".into(),
            }))
        }
        _ => refresh_arm(req, &inv, &tui, &shared),
    });
    assert_eq!(toggled, Some(("dsh-kernel-launcher".into(), false)));

    click_text(&mut app, 135, 40, "5 操作日志", &mut |_| unreachable!());
    let (screen, hits) = render_with_hits(&mut app, 135, 40);
    let (log_col, log_row) = find_pos(&screen, "line 79");
    let before_scroll = app.log_scroll;
    assert!(before_scroll > 0);
    app.handle_mouse_scroll(log_col, log_row, -1, &hits);
    assert!(app.log_scroll < before_scroll);
    assert!(!app.log_follow_tail);
}

#[test]
fn align_to_profile_switches_local_version_without_reinstall() {
    let mut app = App::new(None);
    let inv = base_inventory();
    let shared = base_shared_report();

    // profile 版本已有本机托管副本（0.19.0）但未对齐启动器（0.20.2）：
    // [a] 只切换软链接，不走网络安装。
    let mut tui = base_tui_inventory();
    tui.profile_version = Some("0.19.0".into());
    tui.profile_spec = Some("0.19.0".into());
    init_app(&mut app, &inv, &tui, &shared);
    app.switch_tab(Tab::Tui);
    let work = app.action_align_tui_to_profile().expect("align work");
    assert_eq!(
        work.request,
        Request::SwitchTui {
            version: "0.19.0".into(),
            entry: Some("/managed/tui/0.19.0/bin/dsh-tui.js".into()),
        }
    );
    drive_mock(&mut app, vec![work], &mut |req| match req {
        Request::SwitchTui { .. } => Ok(Response::Message(ActionMessage {
            message: "已切换至 dsh-tui 0.19.0".into(),
        })),
        _ => refresh_arm(req, &inv, &tui, &shared),
    });

    // 已经与启动器对齐时 [a] 不产生请求，只给提示。
    let mut aligned = base_tui_inventory();
    aligned.profile_version = Some("0.20.2".into());
    aligned.profile_spec = Some("0.20.2".into());
    aligned.alignment = TuiAlignment::Aligned;
    let mut app2 = App::new(None);
    init_app(&mut app2, &inv, &aligned, &shared);
    app2.switch_tab(Tab::Tui);
    assert!(app2.action_align_tui_to_profile().is_none());
    assert!(app2.notice.contains("无需操作"), "notice: {}", app2.notice);
    assert!(!app2.busy);
}

#[test]
fn shared_expanded_diff_keeps_id_summary_line_visible() {
    let mut app = App::new(None);
    let inv = base_inventory();
    let tui = base_tui_inventory();
    let mut shared = base_shared_report();
    shared.status = SharedConfigStatus::UnifiedWithDrift;
    shared.shared_exists = true;
    shared.shared_count = 6;
    shared.drift_ids = vec!["d1".into()];
    shared.only_in_shared = vec!["s1".into(), "s2".into(), "s3".into()];
    shared.only_in_web = vec!["w1".into(), "w2".into(), "w3".into()];
    shared.only_in_tui = vec!["t1".into(), "t2".into(), "t3".into()];
    init_app(&mut app, &inv, &tui, &shared);
    app.switch_tab(Tab::Plugins);
    app.shared_expanded = true;

    // 差异行超过面板可见容量时，条目 id 摘要（末行）仍必须出现。
    let screen = render_to_string(&mut app, 140, 42);
    assert!(screen.contains("条目 id"), "summary line missing:\n{screen}");
    assert!(screen.contains("仅 web: w1, w2, w3") || screen.contains("仅 web"));
}

#[test]
fn shared_panel_shows_insert_entries() {
    let mut app = App::new(None);
    let inv = base_inventory();
    let tui = base_tui_inventory();
    let mut shared = base_shared_report();
    shared.status = SharedConfigStatus::UnifiedWithDrift;
    shared.shared_exists = true;
    shared.shared_count = 3;
    shared.web_count = 2;
    shared.drift_ids = vec!["mcp-github".into()];
    shared.entries = vec![
        SharedConfigEntryInfo {
            source: "shared".into(),
            id: None,
            name: None,
            is_insert: true,
            insert_ids: vec!["mcp-github".into(), "mcp-other".into()],
        },
        SharedConfigEntryInfo {
            source: "shared".into(),
            id: Some("grp".into()),
            name: None,
            is_insert: true,
            insert_ids: vec!["child".into()],
        },
        SharedConfigEntryInfo {
            source: "web".into(),
            id: None,
            name: None,
            is_insert: true,
            insert_ids: vec!["mcp-github".into()],
        },
    ];
    init_app(&mut app, &inv, &tui, &shared);
    app.switch_tab(Tab::Plugins);
    app.shared_expanded = true;

    // Root inserts render by nested ids, group inserts by target
    // group; neither shows the placeholder for a missing top id.
    let screen = render_to_string(&mut app, 140, 42);
    assert!(screen.contains("insert: mcp-github, mcp-other"), "{screen}");
    assert!(screen.contains("insert→grp: child"), "{screen}");
    assert!(screen.contains("漂移条目: mcp-github"), "{screen}");
    assert!(!screen.contains("<无 id>"), "{screen}");
}

fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

#[test]
fn locale_cycle_by_key_and_header_click_updates_ui_and_clicks() {
    use dsh_core::Locale;

    let mut app = App::new_with_locale(None, Locale::ZhCn);
    let inv = base_inventory();
    let tui = base_tui_inventory();
    let shared = base_shared_report();
    init_app(&mut app, &inv, &tui, &shared);

    let s_cn = render_to_string(&mut app, 140, 42);
    assert!(s_cn.contains("[L 简]"));
    assert!(s_cn.contains("1 启动与前端"));

    // Click [L 简] in header -> Traditional Chinese.
    click_text(&mut app, 140, 42, "[L 简]", &mut |_| unreachable!());
    assert_eq!(app.locale, Locale::ZhTw);
    let s_tw = render_to_string(&mut app, 140, 42);
    assert!(s_tw.contains("[L 繁]"));
    assert!(s_tw.contains("1 啟動與前端"));
    assert!(s_tw.contains("2 核心版本"));
    assert!(s_tw.contains("4 外掛與設定"));
    assert!(s_tw.contains("[R 重新整理]"));

    // Press 'L' -> English.
    app.handle_key(KeyCode::Char('L'), KeyModifiers::NONE);
    assert_eq!(app.locale, Locale::En);
    let s_en = render_to_string(&mut app, 140, 42);
    assert!(s_en.contains("[L EN]"));
    assert!(s_en.contains("1 Launch"));
    assert!(s_en.contains("2 Kernel"));
    assert!(s_en.contains("4 Plugins & Config"));
    assert!(s_en.contains("[R Refresh]"));

    // Press 'L' -> back to Simplified Chinese.
    app.handle_key(KeyCode::Char('L'), KeyModifiers::NONE);
    assert_eq!(app.locale, Locale::ZhCn);
}

#[test]
fn english_and_traditional_chinese_render_cleanly_at_80x24_and_140x42() {
    use dsh_core::Locale;

    // English fixtures (simulating dsh-core running under Locale::En).
    let mut inv_en = base_inventory();
    inv_en.core = Some(CoreMeta {
        version: "0.1.5-rc.1".into(),
        entry: "/managed/kernels/0.1.5-rc.1/bin.js".into(),
        root: "/managed/kernels/0.1.5-rc.1".into(),
    });
    inv_en.core_error = None;
    inv_en.cores = vec![
        CoreEntry {
            version: "0.1.5-rc.1".into(),
            entry: "/managed/kernels/0.1.5-rc.1/bin.js".into(),
            root: "/managed/kernels/0.1.5-rc.1".into(),
            current: true,
            uninstall_kind: Some("managed".into()),
            uninstall_path: Some("/managed/kernels/0.1.5-rc.1".into()),
            can_uninstall: false,
            uninstall_reason: "Switch to another kernel first.".into(),
        },
        CoreEntry {
            version: "0.1.4".into(),
            entry: "/managed/kernels/0.1.4/bin.js".into(),
            root: "/managed/kernels/0.1.4".into(),
            current: false,
            uninstall_kind: Some("managed".into()),
            uninstall_path: Some("/managed/kernels/0.1.4".into()),
            can_uninstall: true,
            uninstall_reason: String::new(),
        },
    ];
    inv_en.log_tail = "12:00:00 · npm view @deepseek-ai/dsh\n".into();

    let mut tui_en = base_tui_inventory();
    for v in &mut tui_en.versions {
        v.uninstall_reason = if v.current {
            "Switch to another dsh-tui version first.".into()
        } else {
            String::new()
        };
    }

    let mut shared_en = base_shared_report();
    shared_en.status = SharedConfigStatus::UnifiedWithDrift;
    shared_en.shared_exists = true;
    shared_en.drift_ids = vec!["llm-pi-ai".into()];

    let mut app = App::new_with_locale(None, Locale::En);
    init_app(&mut app, &inv_en, &tui_en, &shared_en);
    app.doctor = DoctorView::Loaded(TuiDoctorReport {
        checks: vec![TuiDoctorCheck {
            name: "node".into(),
            ok: true,
            detail: "Node 24.0.0".into(),
        }],
        node_version: Some("24.0.0".into()),
        dsh_version: Some("0.1.5-rc.1".into()),
        alignment: TuiAlignment::Misaligned,
        compat_status: Some(RangeStatus::Match),
        ui_key_configured: true,
        key_sources: vec!["DEEPSEEK_API_KEY".into()],
    });
    app.doctor_show = true;
    app.shared_expanded = true;

    for (w, h) in [(80, 24), (140, 42)] {
        for tab in Tab::ALL {
            app.switch_tab(tab);
            let screen = render_to_string(&mut app, w, h);
            assert!(
                !has_cjk(&screen),
                "English UI leaked CJK on {tab:?} at {w}x{h}:\n{screen}"
            );
        }
        // Check modals in English have zero CJK leaks too.
        app.switch_tab(Tab::Tui);
        app.input_mode = InputMode::ConfirmUninstallTui {
            version: "0.19.0".into(),
            entry: "/managed/tui/0.19.0/bin.js".into(),
            uninstall_path: "/managed/tui/0.19.0".into(),
        };
        let m1 = render_to_string(&mut app, w, h);
        assert!(!has_cjk(&m1), "English TUI uninstall modal leaked CJK:\n{m1}");

        app.input_mode = InputMode::ConfirmShared {
            action: SharedAction::Unify(ProfileConfigPriority::WebFirst),
        };
        let m2 = render_to_string(&mut app, w, h);
        assert!(!has_cjk(&m2), "English shared modal leaked CJK:\n{m2}");
        app.input_mode = InputMode::Normal;
    }

    // Verify critical 80x24 English buttons remain visible and clickable (no truncation).
    app.switch_tab(Tab::Launch);
    let launch_80 = render_to_string(&mut app, 80, 24);
    for label in [
        "[L EN]",
        "[R Refresh]",
        "[q Quit]",
        "[o] Normal Web",
        "[x] Stop Web",
        "[s] Safe Web",
        "[k] Stop Safe",
        "[t] Launch dsh-tui",
        "[u] Safe TUI",
        "[D] Doctor",
        "[j] Manage dsh-tui →",
    ] {
        assert!(
            launch_80.contains(label),
            "80x24 English Launch missing {label:?}:\n{launch_80}"
        );
    }

    app.switch_tab(Tab::Plugins);
    let plug_80 = render_to_string(&mut app, 80, 24);
    for label in [
        "[W] Unify (Web)",
        "[T] Unify (TUI)",
        "[M] Merge drift",
        "[U] Split",
        "[c] Ver",
        "[t] Off",
        "[r] Del",
        "[S] Sync",
    ] {
        assert!(
            plug_80.contains(label),
            "80x24 English Plugins missing {label:?}:\n{plug_80}"
        );
    }

    // Traditional Chinese at 80x24: verify compact header & key labels fit cleanly.
    app.set_locale(Locale::ZhTw);
    app.switch_tab(Tab::Launch);
    let tw_launch_80 = render_to_string(&mut app, 80, 24);
    for label in [
        "1 啟動",
        "2 核心",
        "4 外掛",
        "5 日誌",
        "[L 繁]",
        "[R 重整]",
        "[q 結束]",
        "[o] 一般 Web",
        "[x] 停後端",
    ] {
        assert!(
            tw_launch_80.contains(label),
            "80x24 Traditional Chinese Launch missing {label:?}:\n{tw_launch_80}"
        );
    }
}

#[test]
fn fetch_error_placeholder_works_across_all_locales() {
    use dsh_core::Locale;

    for (loc, expected_placeholder) in [
        (Locale::ZhCn, "获取失败，按 [f] 重试"),
        (Locale::ZhTw, "取得失敗，按 [f] 重試"),
        (Locale::En, "Fetch failed; press [f] to retry"),
    ] {
        let mut app = App::new_with_locale(None, loc);
        let inv = base_inventory();
        let tui = base_tui_inventory();
        let shared = base_shared_report();
        init_app(&mut app, &inv, &tui, &shared);
        app.switch_tab(Tab::Kernel);
        let work = app.fetch_versions(QueryKind::Core).unwrap();
        app.handle_work_event(WorkEvent::Completed {
            kind: work.kind,
            result: Err("network error".into()),
        });
        let screen = render_to_string(&mut app, 140, 42);
        assert!(
            screen.contains(expected_placeholder),
            "Missing retry placeholder for {loc:?}:\n{screen}"
        );
    }
}


