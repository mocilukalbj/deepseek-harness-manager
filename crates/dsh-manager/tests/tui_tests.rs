use crossterm::event::{KeyCode, KeyModifiers};
use dsh_core::{
    ActionMessage, CoreEntry, CoreMeta, InstalledPluginCheck, Inventory, OpenResult, PluginEntry,
    ProfileEntry, RangeKind, RangeRow, RangeStatus, Request, Response, VersionInfo, VersionsResult,
};
use dsh_manager::app::{
    App, EditField, HitMap, InputMode, KernelFocus, NoticeKind, PendingWork, PluginFocus,
    QueryKind, Tab, WorkEvent,
};
use dsh_manager::ui::draw;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use std::collections::BTreeMap;
use unicode_width::UnicodeWidthStr;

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
        profiles: vec![ProfileEntry {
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
        }],
        normal_running: false,
        safe_running: false,
        safe_port: 3081,
        dsh_home: "/home/demo/.dsh".into(),
        log_tail: String::new(),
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
    }
}

#[test]
fn no_kernel_manager_disables_launch_and_keeps_management_enabled() {
    let mut app = App::new(None);
    let init = app.request_initial_refresh().into_iter().collect();
    let inv = base_inventory();
    drive_mock(&mut app, init, &mut |req| match req {
        Request::Status => Ok(Response::Inventory(inv.clone())),
        _ => panic!("no backend auto-start expected"),
    });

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
    let init = app.request_initial_refresh().into_iter().collect();
    drive_mock(&mut app, init, &mut |req| match req {
        Request::Status => Ok(Response::Inventory(inv.clone())),
        _ => unreachable!(),
    });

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
            Ok(Response::VersionInfo(mock_version_info(package, version, None)))
        }
        _ => unreachable!(),
    });

    let screen = render_to_string(&mut app, 130, 38);
    assert!(screen.contains("latest"));
    assert!(screen.contains("预发布"));
    assert!(screen.contains("agent-teams"));
    assert!(screen.contains("不匹配"));
    assert!(screen.contains("运行环境声明"));

    app.kernel_focus = KernelFocus::Compat;
    app.handle_key(KeyCode::Char(' '), KeyModifiers::NONE);
    let expanded = render_to_string(&mut app, 130, 38);
    assert!(expanded.contains("@deepseek-ai/dsh: 0.1.5-rc.1"));
}

#[test]
fn plugin_declarations_with_and_without_kernel() {
    let mut app = App::new(None);
    let mut inv = base_inventory();
    let init = app.request_initial_refresh().into_iter().collect();
    drive_mock(&mut app, init, &mut |req| match req {
        Request::Status => Ok(Response::Inventory(inv.clone())),
        _ => unreachable!(),
    });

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
        _ => unreachable!(),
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
    let ref_work = app.request_refresh(false).into_iter().collect();
    drive_mock(&mut app, ref_work, &mut |req| match req {
        Request::Status => Ok(Response::Inventory(inv.clone())),
        _ => unreachable!(),
    });

    let w_22 = app.select_published_version(QueryKind::Plugin, 0).unwrap();
    drive_mock(&mut app, vec![w_22], &mut |req| match req {
        Request::VersionInfo { package, version } => Ok(Response::VersionInfo(mock_version_info(
            package,
            version,
            Some("0.1.5-rc.1"),
        ))),
        _ => unreachable!(),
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
        _ => unreachable!(),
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

    let mut app = App::new(None);
    let init = app.request_initial_refresh().into_iter().collect();
    drive_mock(&mut app, init, &mut |req| match req {
        Request::Status => Ok(Response::Inventory(inv.clone())),
        _ => unreachable!(),
    });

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
        Request::Status => Ok(Response::Inventory(inv.clone())),
        _ => unreachable!(),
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
        Request::Status => Ok(Response::Inventory(inv.clone())),
        _ => unreachable!(),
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
fn renders_all_tabs_and_overlays_at_small_and_wide_sizes() {
    let mut app = App::new(None);
    let mut inv = base_inventory();
    inv.log_tail = (0..60)
        .map(|i| format!("12:00:{i:02} · sample log line"))
        .collect::<Vec<_>>()
        .join("\n");
    let init = app.request_initial_refresh().into_iter().collect();
    drive_mock(&mut app, init, &mut |req| match req {
        Request::Status => Ok(Response::Inventory(inv.clone())),
        _ => unreachable!(),
    });

    for (w, h) in [(80u16, 24u16), (140, 42)] {
        for tab in Tab::ALL {
            app.switch_tab(tab);
            let out = render_to_string(&mut app, w, h);
            assert!(!out.trim().is_empty());
        }
        app.switch_tab(Tab::Kernel);
        app.input_mode = InputMode::ConfirmUninstallCore {
            version: "0.1.5-rc.1".into(),
            entry: "/managed/old/lib/bin.js".into(),
            uninstall_path: "/managed/old".into(),
        };
        let _ = render_to_string(&mut app, w, h);
        app.switch_tab(Tab::Plugins);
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
    let mut refreshes = 0;

    click_text(&mut app, 130, 38, "2 内核版本", &mut |_| unreachable!());
    assert_eq!(app.tab, Tab::Kernel);

    click_text(&mut app, 130, 38, "3 插件管理", &mut |_| unreachable!());
    assert_eq!(app.tab, Tab::Plugins);

    click_text(&mut app, 130, 38, "4 操作日志", &mut |_| unreachable!());
    assert_eq!(app.tab, Tab::Logs);

    click_text(&mut app, 130, 38, "[R 刷新]", &mut |req| match req {
        Request::Status => {
            refreshes += 1;
            Ok(Response::Inventory(inv.clone()))
        }
        _ => unreachable!(),
    });
    assert_eq!(refreshes, 1);

    click_text(&mut app, 130, 38, "[q 退出]", &mut |_| unreachable!());
    assert!(app.should_quit);
}

#[test]
fn mouse_clicks_launch_buttons_respect_kernel_state() {
    let mut app = App::new(None);
    let mut inv = base_inventory();
    let init = app.request_initial_refresh().into_iter().collect();
    drive_mock(&mut app, init, &mut |req| match req {
        Request::Status => Ok(Response::Inventory(inv.clone())),
        _ => unreachable!(),
    });

    // Without kernel, clicking open normal / safe does nothing.
    let mut fired = Vec::new();
    click_text(&mut app, 130, 38, "[o] 打开普通模式", &mut |req| {
        fired.push(req.clone());
        Ok(Response::Inventory(inv.clone()))
    });
    click_text(&mut app, 130, 38, "[s] 打开安全模式", &mut |req| {
        fired.push(req.clone());
        Ok(Response::Inventory(inv.clone()))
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
    let ref_work = app.request_refresh(false).into_iter().collect();
    drive_mock(&mut app, ref_work, &mut |req| match req {
        Request::Status => Ok(Response::Inventory(inv.clone())),
        _ => unreachable!(),
    });

    for label in [
        "[o] 打开普通模式",
        "[x] 停止后端",
        "[s] 打开安全模式",
        "[k] 停止安全模式",
    ] {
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
            Request::Status => Ok(Response::Inventory(inv.clone())),
            _ => unreachable!(),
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
fn mouse_clicks_kernel_versions_compat_expand_and_uninstall_modal() {
    let active = "/managed/current/lib/bin.js";
    let old = "/managed/old/lib/bin.js";
    let mut inv = base_inventory();
    inv.core = Some(CoreMeta {
        version: "0.1.5-rc.1".into(),
        entry: active.into(),
        root: "/managed/current".into(),
    });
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

    let mut app = App::new(None);
    let init = app.request_initial_refresh().into_iter().collect();
    drive_mock(&mut app, init, &mut |req| match req {
        Request::Status => Ok(Response::Inventory(inv.clone())),
        _ => unreachable!(),
    });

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
        _ => unreachable!(),
    });

    // Click version row 0.1.7-rc.2 directly
    click_text(&mut app, 135, 40, "0.1.7-rc.2 · latest", &mut |req| match req {
        Request::VersionInfo { package, version } => Ok(Response::VersionInfo(mock_version_info(
            package,
            version,
            Some("0.1.5-rc.1"),
        ))),
        _ => unreachable!(),
    });
    assert_eq!(app.core_query.version_input, "0.1.7-rc.2");

    // Click ▶ agent-teams in Compat pane to expand peer declarations
    click_text(&mut app, 135, 40, "▶ agent-teams", &mut |_| unreachable!());
    let expanded = render_to_string(&mut app, 135, 40);
    assert!(expanded.contains("▼ agent-teams"));
    assert!(expanded.contains("@deepseek-ai/dsh: 0.1.5-rc.1"));

    // Click old core row -> click uninstall -> verify modal blocks background tab click -> cancel -> uninstall -> confirm
    click_text(&mut app, 135, 40, old, &mut |_| unreachable!());
    assert_eq!(app.core_index, 1);

    click_text(&mut app, 135, 40, "[d] 卸载选中版本", &mut |_| unreachable!());
    assert!(matches!(app.input_mode, InputMode::ConfirmUninstallCore { .. }));

    // Background tab click while modal open is ignored
    click_text(&mut app, 135, 40, "1 启动与恢复", &mut |_| unreachable!());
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
        Request::Status => Ok(Response::Inventory(inv.clone())),
        _ => unreachable!(),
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
    let init = app.request_initial_refresh().into_iter().collect();
    drive_mock(&mut app, init, &mut |req| match req {
        Request::Status => Ok(Response::Inventory(inv.clone())),
        _ => unreachable!(),
    });

    click_text(&mut app, 135, 40, "3 插件管理", &mut |_| unreachable!());
    assert_eq!(app.tab, Tab::Plugins);

    // Click package input -> enter editing -> type package -> directly click [f] 获取可用版本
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
        _ => unreachable!(),
    });
    assert_eq!(app.input_mode, InputMode::Normal);
    assert_eq!(fetched_pkg.as_deref(), Some("dsh-better-sidebar"));

    // Click second plugin row -> click [t] 停用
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
        Request::Status => Ok(Response::Inventory(inv.clone())),
        _ => unreachable!(),
    });
    assert_eq!(toggled, Some(("dsh-kernel-launcher".into(), false)));

    // Hover-scroll on Logs tab without needing keyboard focus
    click_text(&mut app, 135, 40, "4 操作日志", &mut |_| unreachable!());
    let (screen, hits) = render_with_hits(&mut app, 135, 40);
    let (log_col, log_row) = find_pos(&screen, "line 79");
    let before_scroll = app.log_scroll;
    assert!(before_scroll > 0);
    app.handle_mouse_scroll(log_col, log_row, -1, &hits);
    assert!(app.log_scroll < before_scroll);
    assert!(!app.log_follow_tail);
}
