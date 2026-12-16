//! dshm 五页签渲染：ratatui + SGR 命中区域（左键点击 / 悬停滚轮，Herdr 兼容）。

use crate::app::{
    alignment_label, shared_status_label, status_label, App, ClickAction, CompatView, DoctorView,
    EditField, HitMap, InputMode, KernelFocus, NoticeKind, PluginFocus, QueryKind, ScrollTarget,
    Tab, TuiFocus,
};
use dsh_core::{RangeKind, RangeRow, RangeStatus, SharedConfigStatus, TuiAlignment, TUI_PACKAGE};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, Paragraph, Wrap};
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

fn status_style(status: RangeStatus) -> Style {
    match status {
        RangeStatus::Match => Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
        RangeStatus::Mismatch | RangeStatus::Invalid => {
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
        }
        RangeStatus::Unknown | RangeStatus::Undeclared => {
            Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
        }
    }
}

fn focus_border(active: bool) -> Style {
    if active {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    }
}

fn build_span_row<'a>(
    hit_map: &mut HitMap,
    row_rect: Rect,
    segments: Vec<(String, Style, Option<ClickAction>)>,
) -> Line<'a> {
    let mut x = row_rect.x;
    let right_edge = row_rect.x.saturating_add(row_rect.width);
    let mut spans = Vec::with_capacity(segments.len());

    for (text, style, action) in segments {
        let w = text.width() as u16;
        if let Some(act) = action {
            if row_rect.height > 0 && x < right_edge && w > 0 {
                let clipped = w.min(right_edge.saturating_sub(x));
                hit_map.add_click(Rect::new(x, row_rect.y, clipped, 1), act);
            }
        }
        x = x.saturating_add(w);
        spans.push(Span::styled(text, style));
    }

    Line::from(spans)
}

fn format_range_line(row: &RangeRow, indent: &str) -> Line<'static> {
    let opt = if row.optional { "（可选）" } else { "" };
    let ver = row.version.as_deref().unwrap_or("—");
    let mut spans = vec![
        Span::raw(format!("{indent}{}{opt}: ", row.name)),
        Span::styled(row.range.clone(), Style::default().fg(Color::White)),
        Span::styled(
            format!("  (比较: {ver})  "),
            Style::default().fg(Color::DarkGray),
        ),
        Span::styled(
            format!("[{}]", status_label(row.status)),
            status_style(row.status),
        ),
    ];
    if let Some(ref reason) = row.reason {
        spans.push(Span::styled(
            format!(" {reason}"),
            Style::default().fg(Color::Red),
        ));
    }
    Line::from(spans)
}

/// 页签 2 置顶高亮：dsh-tui 与候选内核的兼容声明（info.tui_compat）。
fn tui_compat_banner(app: &App) -> Option<Line<'static>> {
    let CompatView::Loaded(info) = &app.core_query.compat else {
        return None;
    };
    let target = info.target_core.as_deref().unwrap_or("—");
    match &info.tui_compat {
        Some(tc) => {
            let ver = tc.version.as_deref().unwrap_or("未知版本");
            Some(Line::from(vec![
                Span::styled(
                    "★ dsh-tui 兼容声明：",
                    Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{ver} × 候选内核 {target}  "),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("[{}]", status_label(tc.status)),
                    status_style(tc.status),
                ),
            ]))
        }
        None => Some(Line::styled(
            format!("★ dsh-tui 兼容声明：本机没有可核验的 dsh-tui（候选内核 {target}）。"),
            Style::default().fg(Color::DarkGray),
        )),
    }
}

fn build_compat_lines(
    app: &App,
    kind: QueryKind,
) -> (Vec<Line<'static>>, Vec<(usize, ClickAction)>) {
    let q = app.query(kind);
    let mut lines = Vec::new();
    let mut interactive_rows = Vec::new();

    match &q.compat {
        CompatView::Message { text, is_error } => {
            let style = if *is_error {
                Style::default().fg(Color::Red)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            lines.push(Line::styled(text.clone(), style));
        }
        CompatView::Loading(text) => {
            lines.push(Line::styled(text.clone(), Style::default().fg(Color::Cyan)));
        }
        CompatView::Loaded(info) => {
            if kind == QueryKind::Core {
                if let Some(banner) = tui_compat_banner(app) {
                    lines.push(banner);
                }
            }
            lines.push(Line::styled(
                format!("{} @ {}", info.package, info.version),
                Style::default().add_modifier(Modifier::BOLD),
            ));
            if let Some(ref dep) = info.deprecated {
                lines.push(Line::styled(
                    format!("发布者已标记弃用：{dep}"),
                    Style::default().fg(Color::Red),
                ));
            }
            if kind != QueryKind::Core {
                let current_label = info.current_core.as_deref().unwrap_or("未安装 / 不可用");
                lines.push(Line::from(vec![
                    Span::raw(format!("当前内核：{current_label}  ")),
                    Span::styled(
                        format!("[{}]", status_label(info.core_status)),
                        status_style(info.core_status),
                    ),
                ]));
                if !info.is_bundle {
                    lines.push(Line::styled(
                        "此版本没有声明 dsh.bundle，不能作为 Harness 插件安装。",
                        Style::default().fg(Color::Red),
                    ));
                }
                let dsh_rows: Vec<&RangeRow> = info
                    .checks
                    .iter()
                    .filter(|r| r.kind == RangeKind::Dsh)
                    .collect();
                if dsh_rows.is_empty() {
                    lines.push(Line::styled(
                        "发布者未声明 DSH peerDependencies，无法据此判断兼容性。",
                        Style::default().fg(Color::DarkGray),
                    ));
                } else {
                    for r in &dsh_rows {
                        let opt = if r.optional { "（可选）" } else { "" };
                        let ver = r.version.as_deref().unwrap_or("—");
                        lines.push(Line::from(vec![
                            Span::raw(format!(
                                "  {}{opt}: {}  (比较: {ver})  ",
                                r.name, r.range
                            )),
                            Span::styled(
                                format!("[{}]", status_label(r.status)),
                                status_style(r.status),
                            ),
                        ]));
                    }
                    if info.current_core.is_none() {
                        lines.push(Line::styled(
                            "仍可查看作者声明；安装内核后可重新核验。",
                            Style::default().fg(Color::DarkGray),
                        ));
                    }
                }
            } else {
                let target = info.target_core.as_deref().unwrap_or("—");
                lines.push(Line::styled(
                    format!("已装插件与候选内核 {target} 的声明检查"),
                    Style::default().fg(Color::Gray),
                ));
                if info.installed_plugins.is_empty() {
                    lines.push(Line::styled(
                        "未检测到第三方插件。",
                        Style::default().fg(Color::DarkGray),
                    ));
                }
                for (idx, p) in info.installed_plugins.iter().enumerate() {
                    let key = format!("{}:{}", p.profile, p.name);
                    let expanded = q.expanded_plugins.contains(&key);
                    let arrow = if expanded { "▼" } else { "▶" };
                    let focused =
                        app.kernel_focus == KernelFocus::Compat && q.compat_cursor == idx;
                    let prefix = if focused { "> " } else { "  " };
                    let ver = p.version.as_deref().unwrap_or("未安装");
                    let en = if p.enabled { "已启用" } else { "已停用" };
                    interactive_rows.push((lines.len(), ClickAction::ToggleCoreCompatPlugin(idx)));
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("{prefix}{arrow} {} @ {ver} · {} · {en}  ", p.name, p.profile),
                            if focused {
                                Style::default()
                                    .fg(Color::Cyan)
                                    .add_modifier(Modifier::BOLD)
                            } else {
                                Style::default()
                            },
                        ),
                        Span::styled(
                            format!("[{}]", status_label(p.core_status)),
                            status_style(p.core_status),
                        ),
                    ]));
                    if expanded {
                        if p.checks.is_empty() {
                            lines.push(Line::styled(
                                "    没有可读取的内核兼容声明，不能据此确认兼容。",
                                Style::default().fg(Color::DarkGray),
                            ));
                        } else {
                            for r in &p.checks {
                                lines.push(format_range_line(r, "    "));
                            }
                        }
                    }
                }
                for pe in &info.profile_errors {
                    lines.push(Line::styled(
                        format!("{} 无法检查：{}", pe.profile, pe.error),
                        Style::default().fg(Color::Red),
                    ));
                }
            }

            lines.push(Line::styled(
                "运行环境声明（engines）",
                Style::default().add_modifier(Modifier::BOLD),
            ));
            if info.engines.is_empty() {
                let node_v = info.node_version.as_deref().unwrap_or("未检测到");
                lines.push(Line::styled(
                    format!("此版本未声明 engines。当前 Node.js：{node_v}"),
                    Style::default().fg(Color::DarkGray),
                ));
            } else {
                for r in &info.engines {
                    let ver = r.version.as_deref().unwrap_or("—");
                    lines.push(Line::from(vec![
                        Span::raw(format!("  {}: {}  (比较: {ver})  ", r.name, r.range)),
                        Span::styled(
                            format!("[{}]", status_label(r.status)),
                            status_style(r.status),
                        ),
                    ]));
                }
            }

            let other: Vec<&RangeRow> = info
                .checks
                .iter()
                .filter(|r| r.kind != RangeKind::Dsh)
                .collect();
            if !other.is_empty() {
                let marker = if q.show_other_peers { "▼" } else { "▶" };
                interactive_rows.push((lines.len(), ClickAction::ToggleOtherPeers(kind)));
                lines.push(Line::styled(
                    format!("{marker} 其他依赖声明（{} 项，未核验本机安装）", other.len()),
                    Style::default().fg(Color::Gray),
                ));
                if q.show_other_peers {
                    for r in other {
                        let opt = if r.optional { "（可选）" } else { "" };
                        lines.push(Line::raw(format!("    {}{opt}: {}", r.name, r.range)));
                    }
                }
            }

            lines.push(Line::styled(
                "来源：所选精确版本的 npm 包元数据。内核范围包含预发布版本；声明匹配不代表实际启动已通过。",
                Style::default().fg(Color::DarkGray),
            ));
        }
    }
    (lines, interactive_rows)
}

pub fn draw(frame: &mut Frame, app: &mut App) -> HitMap {
    let mut hit_map = HitMap::default();
    let area = frame.area();
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Min(6),
            Constraint::Length(2),
        ])
        .split(area);

    draw_header(frame, app, outer[0], &mut hit_map);
    draw_notice(frame, app, outer[1]);
    match app.tab {
        Tab::Launch => draw_launch(frame, app, outer[2], &mut hit_map),
        Tab::Kernel => draw_kernel(frame, app, outer[2], &mut hit_map),
        Tab::Tui => draw_tui(frame, app, outer[2], &mut hit_map),
        Tab::Plugins => draw_plugins(frame, app, outer[2], &mut hit_map),
        Tab::Logs => draw_logs(frame, app, outer[2], &mut hit_map),
    }
    draw_footer(frame, app, outer[3]);

    // 模态遮罩最后渲染，覆盖背景内容。
    match &app.input_mode {
        InputMode::ConfirmUninstallTui {
            version,
            uninstall_path,
            ..
        } => {
            let version = version.clone();
            let uninstall_path = uninstall_path.clone();
            draw_modal(
                frame,
                area,
                " 卸载 dsh-tui 确认 ",
                vec![
                    Line::styled(
                        format!("卸载托管的 dsh-tui {version}？"),
                        Style::default().fg(Color::Yellow),
                    ),
                    Line::styled(
                        uninstall_path,
                        Style::default().fg(Color::White),
                    ),
                    Line::styled(
                        "只删除该托管安装目录；会话、配置与插件数据保留。当前使用中的版本不可卸载。",
                        Style::default().fg(Color::DarkGray),
                    ),
                ],
                "[y] 确认卸载",
                ClickAction::ConfirmUninstallTui,
                &mut hit_map,
            );
        }
        InputMode::ConfirmShared { action } => {
            let action = *action;
            draw_modal(
                frame,
                area,
                &format!(" {} ", action.title()),
                vec![
                    Line::styled(action.detail(), Style::default().fg(Color::Yellow)),
                    Line::styled(
                        "已自动备份，且 dshm 内置安全模式使用隔离 DSH_HOME 不受影响。",
                        Style::default().fg(Color::DarkGray),
                    ),
                ],
                "[y] 确认执行",
                ClickAction::ConfirmShared,
                &mut hit_map,
            );
        }
        _ => {}
    }
    hit_map
}

fn draw_header(frame: &mut Frame, app: &App, area: Rect, hit_map: &mut HitMap) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" DeepSeek Harness · dshm [RUST TUI + WEB/TUI] ");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let compact = inner.width < 100;
    let mut segments: Vec<(String, Style, Option<ClickAction>)> = Vec::new();
    for (idx, tab) in Tab::ALL.iter().enumerate() {
        if idx > 0 {
            segments.push((" | ".into(), Style::default().fg(Color::DarkGray), None));
        }
        let active = *tab == app.tab;
        let style = if active {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::default().fg(Color::Gray)
        };
        let title = if compact { tab.short_title() } else { tab.title() };
        segments.push((format!(" {title} "), style, Some(ClickAction::SwitchTab(*tab))));
    }

    let used_width: usize = segments.iter().map(|(s, _, _)| s.width()).sum();
    let right_refresh = "[R 刷新]";
    let right_quit = "[q 退出]";
    let right_len = right_refresh.width() + 2 + right_quit.width();
    if (inner.width as usize) > used_width + right_len + 1 {
        let pad = (inner.width as usize) - used_width - right_len;
        segments.push((" ".repeat(pad), Style::default(), None));
    } else {
        segments.push(("  ".into(), Style::default(), None));
    }
    segments.push((
        right_refresh.into(),
        if app.busy {
            Style::default().fg(Color::DarkGray)
        } else {
            Style::default().fg(Color::Cyan)
        },
        Some(ClickAction::Refresh),
    ));
    segments.push(("  ".into(), Style::default(), None));
    segments.push((
        right_quit.into(),
        Style::default().fg(Color::Gray),
        Some(ClickAction::Quit),
    ));

    let line = build_span_row(hit_map, inner, segments);
    frame.render_widget(Paragraph::new(line), inner);
}

fn draw_notice(frame: &mut Frame, app: &App, area: Rect) {
    let (prefix, style) = match app.notice_kind {
        NoticeKind::Info => ("信息", Style::default().fg(Color::Gray)),
        NoticeKind::Busy => ("执行中", Style::default().fg(Color::Cyan)),
        NoticeKind::Success => ("完成", Style::default().fg(Color::Green)),
        NoticeKind::Error => ("错误", Style::default().fg(Color::Red)),
    };
    let text = if app.busy {
        format!("[处理中] {}", app.notice)
    } else {
        app.notice.clone()
    };
    let p = Paragraph::new(text)
        .style(style)
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!(" 状态通知 · {prefix} "))
                .border_style(style),
        );
    frame.render_widget(p, area);
}

fn draw_launch(frame: &mut Frame, app: &App, area: Rect, hit_map: &mut HitMap) {
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(4),
            Constraint::Min(7),
            Constraint::Length(4),
        ])
        .split(area);

    let (core_ver, normal_running, safe_running, safe_port) = match &app.state {
        Some(s) => (
            s.core
                .as_ref()
                .map(|c| c.version.as_str())
                .unwrap_or("未安装 / 不可用"),
            s.normal_running,
            s.safe_running,
            s.safe_port,
        ),
        None => ("读取中", false, false, 3081),
    };

    let mut overview_lines = vec![Line::from(vec![
        Span::styled("内核: ", Style::default().fg(Color::DarkGray)),
        Span::styled(core_ver, Style::default().add_modifier(Modifier::BOLD)),
        Span::raw("  "),
        Span::styled(
            if normal_running {
                "[Web 后端运行中]"
            } else {
                "[Web 后端未运行]"
            },
            if normal_running {
                Style::default().fg(Color::Green)
            } else {
                Style::default().fg(Color::DarkGray)
            },
        ),
        Span::raw("  "),
        Span::styled(
            if safe_running {
                format!("[安全模式运行中 :{safe_port}]")
            } else {
                "[安全模式未运行]".into()
            },
            if safe_running {
                Style::default().fg(Color::Green)
            } else {
                Style::default().fg(Color::DarkGray)
            },
        ),
    ])];

    let (tui_ver, align_badge, align_style, compat_badge, compat_style) = match &app.tui {
        Some(t) => {
            let ver = t
                .current
                .as_ref()
                .map(|c| c.version.clone())
                .or_else(|| t.profile_version.clone())
                .unwrap_or_else(|| "未安装".into());
            let (align, a_style) = match t.alignment {
                TuiAlignment::Aligned => (
                    format!("[{}]", alignment_label(t.alignment)),
                    Style::default().fg(Color::Green),
                ),
                TuiAlignment::Misaligned => (
                    format!("[{}]", alignment_label(t.alignment)),
                    Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                ),
                other => (
                    format!("[{}]", alignment_label(other)),
                    Style::default().fg(Color::DarkGray),
                ),
            };
            let (compat, c_style) = match &t.compat {
                Some(c) => (
                    format!("[兼容:{}]", status_label(c.status)),
                    status_style(c.status),
                ),
                None => ("[兼容:未核验]".into(), Style::default().fg(Color::DarkGray)),
            };
            (ver, align, a_style, compat, c_style)
        }
        None => (
            "读取中".into(),
            "[对齐:读取中]".into(),
            Style::default().fg(Color::DarkGray),
            "[兼容:读取中]".into(),
            Style::default().fg(Color::DarkGray),
        ),
    };
    let shared_label = app
        .shared
        .as_ref()
        .map(|r| shared_status_label(r.status))
        .unwrap_or("读取中");
    let shared_style = match app.shared.as_ref().map(|r| r.status) {
        Some(SharedConfigStatus::Unified) => Style::default().fg(Color::Green),
        Some(SharedConfigStatus::UnifiedWithDrift) => {
            Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
        }
        _ => Style::default().fg(Color::DarkGray),
    };
    overview_lines.push(Line::from(vec![
        Span::styled("dsh-tui: ", Style::default().fg(Color::DarkGray)),
        Span::styled(tui_ver, Style::default().add_modifier(Modifier::BOLD)),
        Span::raw(" "),
        Span::styled(align_badge, align_style),
        Span::raw(" "),
        Span::styled(compat_badge, compat_style),
        Span::raw("   "),
        Span::styled("共享配置: ", Style::default().fg(Color::DarkGray)),
        Span::styled(shared_label, shared_style),
    ]));
    let overview = Paragraph::new(overview_lines)
        .block(Block::default().borders(Borders::ALL).title(" 启动与前端 · 概览 "));
    frame.render_widget(overview, sections[0]);

    let cards = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(sections[1]);

    // Web 前端卡片
    let web_block = Block::default().borders(Borders::ALL).title(" Web 前端 ");
    let web_inner = web_block.inner(cards[0]);
    frame.render_widget(web_block, cards[0]);
    let web_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(2),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(web_inner);
    frame.render_widget(
        Paragraph::new("普通模式加载日常插件、会话和配置；安全模式跳过第三方插件，使用隔离 DSH_HOME。")
            .wrap(Wrap { trim: true }),
        web_rows[0],
    );
    let open_norm_style = if app.can_open_normal() {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let stop_norm_style = if app.can_stop_normal() {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let open_safe_style = if app.can_open_safe() {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let stop_safe_style = if app.can_stop_safe() {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let row1 = build_span_row(
        hit_map,
        web_rows[1],
        vec![
            ("[o] 普通 Web".into(), open_norm_style, Some(ClickAction::OpenNormal)),
            ("   ".into(), Style::default(), None),
            ("[x] 停后端".into(), stop_norm_style, Some(ClickAction::StopNormal)),
        ],
    );
    frame.render_widget(Paragraph::new(row1), web_rows[1]);
    let row2 = build_span_row(
        hit_map,
        web_rows[2],
        vec![
            ("[s] 安全 Web".into(), open_safe_style, Some(ClickAction::OpenSafe)),
            ("   ".into(), Style::default(), None),
            ("[k] 停安全".into(), stop_safe_style, Some(ClickAction::StopSafe)),
        ],
    );
    frame.render_widget(Paragraph::new(row2), web_rows[2]);
    let row3 = build_span_row(
        hit_map,
        web_rows[3],
        vec![(
            format!("[m] 打开方式: {}", app.open_mode.label()),
            Style::default().fg(Color::Magenta),
            Some(ClickAction::ToggleOpenMode),
        )],
    );
    frame.render_widget(Paragraph::new(row3), web_rows[3]);

    // TUI 前端卡片
    let tui_block = Block::default()
        .borders(Borders::ALL)
        .title(" TUI 前端 (dsh-tui) ");
    let tui_inner = tui_block.inner(cards[1]);
    frame.render_widget(tui_block, cards[1]);
    let tui_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(2),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(tui_inner);
    frame.render_widget(
        Paragraph::new("前台交接：完整恢复终端后运行 dsh-tui，退出自动返回管理界面并反馈退出码。")
            .wrap(Wrap { trim: true }),
        tui_rows[0],
    );
    let launch_style = if app.can_launch_tui() {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let doctor_style = if app.can_run_doctor() {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let trow1 = build_span_row(
        hit_map,
        tui_rows[1],
        vec![
            ("[t] 启动 dsh-tui".into(), launch_style, Some(ClickAction::LaunchTui)),
            ("   ".into(), Style::default(), None),
            ("[u] TUI 安全模式".into(), launch_style, Some(ClickAction::LaunchTuiSafe)),
        ],
    );
    frame.render_widget(Paragraph::new(trow1), tui_rows[1]);
    let trow2 = build_span_row(
        hit_map,
        tui_rows[2],
        vec![
            ("[D] 运行诊断".into(), doctor_style, Some(ClickAction::RunDoctor)),
            ("   ".into(), Style::default(), None),
            (
                "[j] 管理 dsh-tui →".into(),
                Style::default().fg(Color::Cyan),
                Some(ClickAction::GoTui),
            ),
        ],
    );
    frame.render_widget(Paragraph::new(trow2), tui_rows[2]);

    // 恢复提示
    let note_block = Block::default().borders(Borders::ALL);
    let note_inner = note_block.inner(sections[2]);
    frame.render_widget(note_block, sections[2]);
    let note_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(note_inner);
    frame.render_widget(
        Paragraph::new("安全模式使用独立环境：干净数据目录、单独端口、浏览器 Cookie 按 localhost 隔离。日常会话不会出现在这里，也不会被修改。")
            .style(Style::default().fg(Color::DarkGray))
            .wrap(Wrap { trim: true }),
        note_rows[0],
    );
    let go_line = build_span_row(
        hit_map,
        note_rows[1],
        vec![
            (
                "内核也启动不了？无需先打开 Harness：".into(),
                Style::default(),
                None,
            ),
            (
                "[g] 进入版本管理 →".into(),
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
                Some(ClickAction::GoKernel),
            ),
        ],
    );
    frame.render_widget(Paragraph::new(go_line), note_rows[1]);
}

fn draw_kernel(frame: &mut Frame, app: &mut App, area: Rect, hit_map: &mut HitMap) {
    let confirm_height = if matches!(app.input_mode, InputMode::ConfirmUninstallCore { .. }) {
        6
    } else {
        0
    };
    let cores_height = if confirm_height > 0 && area.height < 20 {
        5
    } else {
        7
    };
    let main_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(cores_height),
            Constraint::Length(confirm_height),
            Constraint::Length(3),
            Constraint::Min(8),
        ])
        .split(area);

    let cores_block = Block::default()
        .borders(Borders::ALL)
        .border_style(focus_border(app.kernel_focus == KernelFocus::Cores))
        .title(" 本机版本 ([Tab] 切换焦点) ");
    let cores_inner = cores_block.inner(main_rows[0]);
    frame.render_widget(cores_block, main_rows[0]);

    let cores_parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(cores_inner);
    hit_map.add_scroll(cores_parts[0], ScrollTarget::Cores);

    if let Some(ref s) = app.state {
        if s.cores.is_empty() {
            let msg = match &s.core_error {
                Some(err) => format!("未检测到可用内核，可以在下方安装。\n{err}"),
                None => "未检测到可用内核，可以在下方安装。".into(),
            };
            frame.render_widget(
                Paragraph::new(msg)
                    .style(Style::default().fg(Color::DarkGray))
                    .wrap(Wrap { trim: true }),
                cores_parts[0],
            );
        } else {
            let items: Vec<ListItem> = s
                .cores
                .iter()
                .map(|c| {
                    let kind = match c.uninstall_kind.as_deref() {
                        Some("managed") => "管理器安装",
                        Some(_) => "npm 全局安装",
                        None => "外部安装",
                    };
                    let tag = if c.current { "[当前使用]" } else { "[可切换]" };
                    let extra = if !c.uninstall_reason.is_empty() && !c.current {
                        format!(" · {}", c.uninstall_reason)
                    } else {
                        String::new()
                    };
                    ListItem::new(format!(
                        "{}  {tag} · {kind} · {}{extra}",
                        c.version, c.entry
                    ))
                })
                .collect();
            let count = items.len();
            app.core_list_state.select(Some(app.core_index));
            let list = List::new(items)
                .highlight_style(
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )
                .highlight_symbol("> ");
            frame.render_stateful_widget(list, cores_parts[0], &mut app.core_list_state);
            let offset = app.core_list_state.offset();
            for row_rel in 0..cores_parts[0].height {
                let idx = offset + row_rel as usize;
                if idx < count {
                    hit_map.add_click(
                        Rect::new(
                            cores_parts[0].x,
                            cores_parts[0].y + row_rel,
                            cores_parts[0].width,
                            1,
                        ),
                        ClickAction::SelectCore(idx),
                    );
                }
            }
        }
    } else {
        frame.render_widget(Paragraph::new("读取中…"), cores_parts[0]);
    }

    let switch_style = if app.can_switch_selected_core() {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let uninstall_style = if app.can_uninstall_selected_core() {
        Style::default().fg(Color::Red)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let core_toolbar = build_span_row(
        hit_map,
        cores_parts[1],
        vec![
            (
                "[Enter] 切换到选中版本".into(),
                switch_style,
                Some(ClickAction::SwitchSelectedCore),
            ),
            ("   ".into(), Style::default(), None),
            (
                "[d] 卸载选中版本".into(),
                uninstall_style,
                Some(ClickAction::PromptUninstallSelectedCore),
            ),
        ],
    );
    frame.render_widget(Paragraph::new(core_toolbar), cores_parts[1]);

    if let InputMode::ConfirmUninstallCore {
        version,
        uninstall_path,
        ..
    } = &app.input_mode
    {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Red))
            .title(" 卸载确认 ");
        let inner = block.inner(main_rows[1]);
        frame.render_widget(block, main_rows[1]);
        let parts = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Min(1),
                Constraint::Length(1),
            ])
            .split(inner);
        frame.render_widget(
            Paragraph::new(format!(
                "卸载内核 {version}？将先停止普通和安全后端，再删除此安装目录。会话、配置和插件数据会保留。"
            ))
            .style(Style::default().fg(Color::Yellow)),
            parts[0],
        );
        frame.render_widget(
            Paragraph::new(uninstall_path.as_str()).style(Style::default().fg(Color::White)),
            parts[1],
        );
        let confirm_btns = build_span_row(
            hit_map,
            parts[2],
            vec![
                (
                    "[y] 确认卸载".into(),
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                    Some(ClickAction::ConfirmUninstall),
                ),
                ("    ".into(), Style::default(), None),
                (
                    "[n / Esc] 取消".into(),
                    Style::default().fg(Color::Gray),
                    Some(ClickAction::CancelModal),
                ),
            ],
        );
        frame.render_widget(Paragraph::new(confirm_btns), parts[2]);
    }

    let editing_ver = app.input_mode == InputMode::Editing(EditField::CoreVersion);
    let form_block = Block::default()
        .borders(Borders::ALL)
        .border_style(focus_border(editing_ver))
        .title(" 安装其他版本 ");
    let form_inner = form_block.inner(main_rows[2]);
    frame.render_widget(form_block, main_rows[2]);

    let ver_display = if app.core_query.version_input.is_empty() {
        "<例如 0.1.5-rc.1>".to_string()
    } else {
        app.core_query.version_input.clone()
    };
    let ver_style = if editing_ver {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::White)
    };
    let form_line = build_span_row(
        hit_map,
        form_inner,
        vec![
            (
                format!("精确版本 [e]: {ver_display}"),
                ver_style,
                Some(ClickAction::EditField(EditField::CoreVersion)),
            ),
            (
                if editing_ver {
                    " [输入中]".into()
                } else {
                    String::new()
                },
                Style::default().fg(Color::Yellow),
                None,
            ),
            (
                "   |   ".into(),
                Style::default().fg(Color::DarkGray),
                None,
            ),
            (
                "[f] 获取可用版本".into(),
                if app.busy || app.core_query.loading_list {
                    Style::default().fg(Color::DarkGray)
                } else {
                    Style::default().fg(Color::Cyan)
                },
                Some(ClickAction::FetchVersions(QueryKind::Core)),
            ),
            ("   ".into(), Style::default(), None),
            (
                "[v] 查看兼容声明".into(),
                if app.busy || app.core_query.loading_detail || app.core_query.loading_list {
                    Style::default().fg(Color::DarkGray)
                } else {
                    Style::default().fg(Color::Cyan)
                },
                Some(ClickAction::LoadDetails(QueryKind::Core)),
            ),
            ("   ".into(), Style::default(), None),
            (
                "[i] 安装并切换".into(),
                if app.busy {
                    Style::default().fg(Color::DarkGray)
                } else {
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD)
                },
                Some(ClickAction::InstallCore),
            ),
        ],
    );
    frame.render_widget(Paragraph::new(form_line), form_inner);

    let bottom = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(42), Constraint::Percentage(58)])
        .split(main_rows[3]);

    let core_ver_focused = app.kernel_focus == KernelFocus::Versions;
    let core_compat_focused = app.kernel_focus == KernelFocus::Compat;
    draw_version_list(
        frame,
        &mut app.core_query,
        QueryKind::Core,
        core_ver_focused,
        bottom[0],
        hit_map,
    );
    draw_compat_panel(
        frame,
        app,
        QueryKind::Core,
        core_compat_focused,
        bottom[1],
        hit_map,
    );
}

fn draw_tui(frame: &mut Frame, app: &mut App, area: Rect, hit_map: &mut HitMap) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(4), Constraint::Min(8)])
        .split(area);

    // 状态栏 + 对齐 / 诊断工具条
    let status_block = Block::default()
        .borders(Borders::ALL)
        .title(" dsh-tui 状态 ");
    let status_inner = status_block.inner(rows[0]);
    frame.render_widget(status_block, rows[0]);
    let status_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(status_inner);

    let (profile_ver, launcher_ver, dst_ver, align_label, align_style, compat_label, compat_style) =
        match &app.tui {
            Some(t) => {
                let pv = t.profile_version.as_deref().unwrap_or("未安装");
                let lv = t
                    .current
                    .as_ref()
                    .map(|c| c.version.as_str())
                    .unwrap_or("未找到");
                let dv = t
                    .dst_launcher
                    .as_ref()
                    .map(|_| lv)
                    .unwrap_or("未找到");
                let (al, as_) = match t.alignment {
                    TuiAlignment::Aligned => (
                        alignment_label(t.alignment),
                        Style::default().fg(Color::Green),
                    ),
                    TuiAlignment::Misaligned => (
                        alignment_label(t.alignment),
                        Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                    ),
                    other => (alignment_label(other), Style::default().fg(Color::DarkGray)),
                };
                let (cl, cs) = match &t.compat {
                    Some(c) => (status_label(c.status), status_style(c.status)),
                    None => ("未核验", Style::default().fg(Color::DarkGray)),
                };
                (pv, lv, dv, al, as_, cl, cs)
            }
            None => (
                "读取中",
                "读取中",
                "读取中",
                "读取中",
                Style::default().fg(Color::DarkGray),
                "读取中",
                Style::default().fg(Color::DarkGray),
            ),
        };
    let status_line = build_span_row(
        hit_map,
        status_rows[0],
        vec![
            (
                format!("Profile: {profile_ver}"),
                Style::default().add_modifier(Modifier::BOLD),
                None,
            ),
            ("  |  ".into(), Style::default().fg(Color::DarkGray), None),
            (format!("启动器: {launcher_ver}"), Style::default(), None),
            ("  |  ".into(), Style::default().fg(Color::DarkGray), None),
            (format!("dst: {dst_ver}"), Style::default(), None),
            ("  ".into(), Style::default(), None),
            (format!("[{align_label}]"), align_style, None),
            (" ".into(), Style::default(), None),
            (format!("[兼容:{compat_label}]"), compat_style, None),
        ],
    );
    frame.render_widget(Paragraph::new(status_line), status_rows[0]);

    let align_p_style = if app.can_align_tui_to_profile() {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let align_l_style = if app.can_align_tui_to_launcher() {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let doctor_style = if app.can_run_doctor() {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let toolbar = build_span_row(
        hit_map,
        status_rows[1],
        vec![
            (
                "[a] 对齐到 Profile".into(),
                align_p_style,
                Some(ClickAction::AlignTuiToProfile),
            ),
            ("   ".into(), Style::default(), None),
            (
                "[A] 对齐到启动器".into(),
                align_l_style,
                Some(ClickAction::AlignTuiToLauncher),
            ),
            ("   ".into(), Style::default(), None),
            ("[D] 运行诊断".into(), doctor_style, Some(ClickAction::RunDoctor)),
        ],
    );
    frame.render_widget(Paragraph::new(toolbar), status_rows[1]);

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(46), Constraint::Percentage(54)])
        .split(rows[1]);

    // 左：本机托管版本
    let managed_focused = app.tui_focus == TuiFocus::Managed;
    let managed_block = Block::default()
        .borders(Borders::ALL)
        .border_style(focus_border(managed_focused))
        .title(" 本机托管版本 ([Tab] 切焦点) ");
    let managed_inner = managed_block.inner(cols[0]);
    frame.render_widget(managed_block, cols[0]);
    let managed_parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(managed_inner);
    hit_map.add_scroll(managed_parts[0], ScrollTarget::TuiManaged);

    if let Some(ref t) = app.tui {
        if t.versions.is_empty() {
            let msg = match (&t.launcher_error, &t.profile_error) {
                (Some(err), _) => format!("未检测到本机 dsh-tui 安装。\n{err}"),
                (_, Some(err)) => format!("未检测到本机 dsh-tui 安装。\n{err}"),
                _ => "未检测到本机 dsh-tui 安装，可在右侧获取 npm 版本后安装。".into(),
            };
            frame.render_widget(
                Paragraph::new(msg)
                    .style(Style::default().fg(Color::DarkGray))
                    .wrap(Wrap { trim: true }),
                managed_parts[0],
            );
        } else {
            let items: Vec<ListItem> = t
                .versions
                .iter()
                .map(|v| {
                    let kind = match v.uninstall_kind.as_deref() {
                        Some("managed") => "管理器安装",
                        Some(_) => "npm 全局安装",
                        None => "外部安装",
                    };
                    let tag = if v.current { "[当前使用]" } else { "[可切换]" };
                    let extra = if !v.uninstall_reason.is_empty() && !v.current {
                        format!(" · {}", v.uninstall_reason)
                    } else {
                        String::new()
                    };
                    ListItem::new(format!(
                        "{}  {tag} · {kind} · {}{extra}",
                        v.version, v.entry
                    ))
                })
                .collect();
            let count = items.len();
            app.managed_list_state.select(Some(app.managed_index));
            let list = List::new(items)
                .highlight_style(
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )
                .highlight_symbol("> ");
            frame.render_stateful_widget(list, managed_parts[0], &mut app.managed_list_state);
            let offset = app.managed_list_state.offset();
            for row_rel in 0..managed_parts[0].height {
                let idx = offset + row_rel as usize;
                if idx < count {
                    hit_map.add_click(
                        Rect::new(
                            managed_parts[0].x,
                            managed_parts[0].y + row_rel,
                            managed_parts[0].width,
                            1,
                        ),
                        ClickAction::SelectManagedTui(idx),
                    );
                }
            }
        }
    } else {
        frame.render_widget(Paragraph::new("读取中…"), managed_parts[0]);
    }

    let switch_style = if app.can_switch_selected_tui() {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let uninstall_style = if app.can_uninstall_selected_tui() {
        Style::default().fg(Color::Red)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let managed_toolbar = build_span_row(
        hit_map,
        managed_parts[1],
        vec![
            (
                "[Enter] 切换".into(),
                switch_style,
                Some(ClickAction::SwitchSelectedTui),
            ),
            ("   ".into(), Style::default(), None),
            (
                "[d] 卸载".into(),
                uninstall_style,
                Some(ClickAction::PromptUninstallSelectedTui),
            ),
        ],
    );
    frame.render_widget(Paragraph::new(managed_toolbar), managed_parts[1]);

    // 右：npm 查询表单 + 版本列表 + 诊断/兼容报告
    let compact = rows[1].height < 14;
    let right_parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(4),
            Constraint::Length(if compact { 4 } else { 7 }),
            Constraint::Min(if compact { 2 } else { 5 }),
        ])
        .split(cols[1]);

    let editing_ver = app.input_mode == InputMode::Editing(EditField::TuiVersion);
    let form_block = Block::default()
        .borders(Borders::ALL)
        .border_style(focus_border(editing_ver))
        .title(" npm 发布版本 · @deepseek-harness-tui/dsh-tui ");
    let form_inner = form_block.inner(right_parts[0]);
    frame.render_widget(form_block, right_parts[0]);
    let form_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(form_inner);
    let ver_display = if app.tui_query.version_input.is_empty() {
        "<例如 0.21.1>".to_string()
    } else {
        app.tui_query.version_input.clone()
    };
    let ver_line = build_span_row(
        hit_map,
        form_rows[0],
        vec![
            (
                format!("精确版本 [e]: {ver_display}"),
                if editing_ver {
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::White)
                },
                Some(ClickAction::EditField(EditField::TuiVersion)),
            ),
            (
                if editing_ver { " [输入中]" } else { "" }.into(),
                Style::default().fg(Color::Yellow),
                None,
            ),
        ],
    );
    frame.render_widget(Paragraph::new(ver_line), form_rows[0]);
    let btn_line = build_span_row(
        hit_map,
        form_rows[1],
        vec![
            (
                "[f] 获取版本".into(),
                if app.busy || app.tui_query.loading_list {
                    Style::default().fg(Color::DarkGray)
                } else {
                    Style::default().fg(Color::Cyan)
                },
                Some(ClickAction::FetchVersions(QueryKind::Tui)),
            ),
            ("  ".into(), Style::default(), None),
            (
                "[v] 查声明".into(),
                if app.busy || app.tui_query.loading_detail || app.tui_query.loading_list {
                    Style::default().fg(Color::DarkGray)
                } else {
                    Style::default().fg(Color::Cyan)
                },
                Some(ClickAction::LoadDetails(QueryKind::Tui)),
            ),
            ("  ".into(), Style::default(), None),
            (
                "[i] 安装(启动器+profile)".into(),
                if app.can_install_tui() {
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::DarkGray)
                },
                Some(ClickAction::InstallTui),
            ),
        ],
    );
    frame.render_widget(Paragraph::new(btn_line), form_rows[1]);

    let ver_focused = app.tui_focus == TuiFocus::Versions;
    draw_version_list(
        frame,
        &mut app.tui_query,
        QueryKind::Tui,
        ver_focused,
        right_parts[1],
        hit_map,
    );

    let report_focused = app.tui_focus == TuiFocus::Report;
    let show_doctor = app.doctor_show
        && !matches!(app.doctor, DoctorView::Idle);
    if show_doctor {
        draw_doctor_panel(frame, app, report_focused, right_parts[2], hit_map);
    } else {
        draw_compat_panel(
            frame,
            app,
            QueryKind::Tui,
            report_focused,
            right_parts[2],
            hit_map,
        );
    }
}

fn draw_doctor_panel(
    frame: &mut Frame,
    app: &mut App,
    focused: bool,
    area: Rect,
    hit_map: &mut HitMap,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(focus_border(focused))
        .title(" 诊断报告 ([Enter] 切换诊断/兼容声明) ");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    hit_map.add_scroll(inner, ScrollTarget::TuiReport);

    let mut lines: Vec<Line<'static>> = Vec::new();
    match &app.doctor {
        DoctorView::Idle => {
            lines.push(Line::styled(
                "按 [D] 运行 dsh-tui 诊断：node/dsh/pnpm、版本对齐、内核兼容与密钥配置状态。",
                Style::default().fg(Color::DarkGray),
            ));
        }
        DoctorView::Loading => {
            lines.push(Line::styled(
                "正在运行诊断…",
                Style::default().fg(Color::Cyan),
            ));
        }
        DoctorView::Error(err) => {
            lines.push(Line::styled(
                format!("诊断失败：{err}"),
                Style::default().fg(Color::Red),
            ));
        }
        DoctorView::Loaded(report) => {
            let ok_count = report.checks.iter().filter(|c| c.ok).count();
            let fail_count = report.checks.len() - ok_count;
            lines.push(Line::from(vec![
                Span::styled(
                    format!("✓ {ok_count} 项通过"),
                    Style::default().fg(Color::Green),
                ),
                Span::raw("  "),
                Span::styled(
                    format!("✗ {fail_count} 项待处理"),
                    if fail_count > 0 {
                        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(Color::DarkGray)
                    },
                ),
                Span::styled(
                    format!(
                        "  · 对齐: {} · 密钥: {}",
                        alignment_label(report.alignment),
                        if report.ui_key_configured { "已配置" } else { "未配置" }
                    ),
                    Style::default().fg(Color::DarkGray),
                ),
            ]));
            for check in &report.checks {
                let mark = if check.ok { "✓" } else { "✗" };
                let style = if check.ok {
                    Style::default().fg(Color::Green)
                } else {
                    Style::default().fg(Color::Red)
                };
                lines.push(Line::from(vec![
                    Span::styled(format!("{mark} {}: ", check.name), style),
                    Span::raw(check.detail.clone()),
                ]));
            }
            lines.push(Line::styled(
                "诊断只报告密钥是否配置，不读取其值。",
                Style::default().fg(Color::DarkGray),
            ));
        }
    }

    let inner_w = inner.width.max(1) as usize;
    let total_visual: usize = lines
        .iter()
        .map(|l| l.width().max(1).div_ceil(inner_w))
        .sum();
    let max_scroll = total_visual.saturating_sub(inner.height as usize) as u16;
    app.report_max_scroll = max_scroll;
    app.report_scroll = app.report_scroll.min(max_scroll);
    let p = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((app.report_scroll, 0));
    frame.render_widget(p, inner);
}

fn draw_plugins(frame: &mut Frame, app: &mut App, area: Rect, hit_map: &mut HitMap) {
    // 共享配置面板高度：基础 5 行 + 展开的差异行（有界）。
    let diff_lines = shared_diff_lines(app);
    let expanded_extra = if app.shared_expanded {
        (diff_lines.len() as u16).min(4)
    } else {
        0
    };
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(5 + expanded_extra),
            Constraint::Length(3),
            Constraint::Min(6),
        ])
        .split(area);

    draw_shared_panel(frame, app, rows[0], &diff_lines, hit_map);

    let prof_label = if app.selected_profile.is_empty() {
        "无".to_string()
    } else {
        app.selected_profile.clone()
    };
    let prof_block = Block::default().borders(Borders::ALL).title(" 插件管理 ");
    let prof_inner = prof_block.inner(rows[1]);
    frame.render_widget(prof_block, rows[1]);
    let prof_line = build_span_row(
        hit_map,
        prof_inner,
        vec![
            (
                format!("环境 [p 切换]: {prof_label}"),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
                Some(ClickAction::CycleProfile),
            ),
            (
                "   修改前会停止普通后端，完成后手动启动。".into(),
                Style::default().fg(Color::DarkGray),
                None,
            ),
        ],
    );
    frame.render_widget(Paragraph::new(prof_line), prof_inner);

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(44), Constraint::Percentage(56)])
        .split(rows[2]);

    let confirm_remove = matches!(app.input_mode, InputMode::ConfirmRemovePlugin { .. });
    let left_parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(6),
            Constraint::Length(if confirm_remove { 4 } else { 0 }),
        ])
        .split(cols[0]);

    let installed_block = Block::default()
        .borders(Borders::ALL)
        .border_style(focus_border(app.plugin_focus == PluginFocus::Installed))
        .title(" 已装插件 ");
    let installed_inner = installed_block.inner(left_parts[0]);
    frame.render_widget(installed_block, left_parts[0]);

    let installed_layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(installed_inner);
    hit_map.add_scroll(installed_layout[0], ScrollTarget::InstalledPlugins);

    let mut has_selected_plugin = false;
    let mut selected_is_local = false;
    let mut plugin_enabled = false;
    let mut protected = false;
    if let Some(profile) = app.current_profile().cloned() {
        if let Some(ref err) = profile.error {
            frame.render_widget(
                Paragraph::new(err.as_str())
                    .style(Style::default().fg(Color::Red))
                    .wrap(Wrap { trim: true }),
                installed_layout[0],
            );
        } else if profile.plugins.is_empty() {
            frame.render_widget(
                Paragraph::new("此环境没有第三方插件。")
                    .style(Style::default().fg(Color::DarkGray)),
                installed_layout[0],
            );
        } else {
            has_selected_plugin = app.plugin_index < profile.plugins.len();
            if let Some(sel) = profile.plugins.get(app.plugin_index) {
                selected_is_local = sel.local;
                plugin_enabled = sel.enabled;
                protected = sel.name == TUI_PACKAGE;
            }
            let mut item_heights: Vec<u16> = Vec::with_capacity(profile.plugins.len());
            let items: Vec<ListItem> = profile
                .plugins
                .iter()
                .map(|pl| {
                    let badge = if pl.name == TUI_PACKAGE {
                        "[受保护]".to_string()
                    } else if pl.enabled {
                        "[已启用]".into()
                    } else {
                        "[已停用]".into()
                    };
                    let ver = pl.version.as_deref().unwrap_or("未安装 / 链接失效");
                    let src = if pl.local {
                        "本地源码".to_string()
                    } else {
                        format!(
                            "版本声明 {}",
                            if pl.spec.is_empty() {
                                "未声明"
                            } else {
                                &pl.spec
                            }
                        )
                    };
                    let mut lines =
                        vec![Line::from(format!("{} {badge} · {ver} · {src}", pl.name))];
                    let key = format!("{}:{}", profile.name, pl.name);
                    if app.expanded_installed_plugins.contains(&key) {
                        if pl.peers.is_empty() {
                            lines.push(Line::styled(
                                "  未声明内核兼容范围",
                                Style::default().fg(Color::DarkGray),
                            ));
                        } else {
                            for (pk, pr) in &pl.peers {
                                lines.push(Line::styled(
                                    format!("  {pk}: {pr}"),
                                    Style::default().fg(Color::DarkGray),
                                ));
                            }
                        }
                    }
                    item_heights.push(lines.len() as u16);
                    ListItem::new(lines)
                })
                .collect();
            app.plugin_list_state.select(Some(app.plugin_index));
            let list = List::new(items)
                .highlight_style(
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )
                .highlight_symbol("> ");
            frame.render_stateful_widget(list, installed_layout[0], &mut app.plugin_list_state);

            let offset = app.plugin_list_state.offset();
            let mut y_cursor = installed_layout[0].y;
            let bottom_y = installed_layout[0]
                .y
                .saturating_add(installed_layout[0].height);
            for (idx, h) in item_heights.iter().enumerate().skip(offset) {
                if y_cursor >= bottom_y {
                    break;
                }
                let avail = bottom_y.saturating_sub(y_cursor);
                let visible_h = (*h).min(avail);
                hit_map.add_click(
                    Rect::new(
                        installed_layout[0].x,
                        y_cursor,
                        installed_layout[0].width,
                        visible_h,
                    ),
                    ClickAction::SelectPlugin(idx),
                );
                y_cursor = y_cursor.saturating_add(*h);
            }
        }
    } else {
        frame.render_widget(
            Paragraph::new("还没有可管理的 profile。首次普通启动后可在这里管理插件。")
                .style(Style::default().fg(Color::DarkGray))
                .wrap(Wrap { trim: true }),
            installed_layout[0],
        );
    }

    let toggle_label = if plugin_enabled { "[t] 停用" } else { "[t] 启用" };
    let can_act = !app.busy && has_selected_plugin && !protected;
    let narrow = cols[0].width < 42;
    let sync_target = app.sync_target_profile();
    let sync_label = match sync_target {
        Some(_) if narrow => "[S] 同步".to_string(),
        Some(to) => format!("[S] 同步到 {to}"),
        None => "[S] 同步".into(),
    };
    let can_sync = can_act && sync_target.is_some();
    let mut toolbar_segments = vec![
        (
            if narrow { "[c] 版本" } else { "[c] 切换版本" }.into(),
            if can_act && !selected_is_local {
                Style::default().fg(Color::Cyan)
            } else {
                Style::default().fg(Color::DarkGray)
            },
            Some(ClickAction::ViewSwitchSelectedPlugin),
        ),
        ("  ".into(), Style::default(), None),
        (
            toggle_label.into(),
            if can_act {
                Style::default().fg(Color::Cyan)
            } else {
                Style::default().fg(Color::DarkGray)
            },
            Some(ClickAction::ToggleSelectedPlugin),
        ),
        ("  ".into(), Style::default(), None),
        (
            "[r] 移除".into(),
            if can_act {
                Style::default().fg(Color::Red)
            } else {
                Style::default().fg(Color::DarkGray)
            },
            Some(ClickAction::PromptRemoveSelectedPlugin),
        ),
        ("  ".into(), Style::default(), None),
        (
            sync_label,
            if can_sync {
                Style::default().fg(Color::Magenta)
            } else {
                Style::default().fg(Color::DarkGray)
            },
            Some(ClickAction::SyncSelectedPlugin),
        ),
    ];
    if !narrow {
        toolbar_segments.push(("  ".into(), Style::default(), None));
        toolbar_segments.push((
            "[Space] 详情".into(),
            if has_selected_plugin {
                Style::default().fg(Color::Gray)
            } else {
                Style::default().fg(Color::DarkGray)
            },
            Some(ClickAction::ToggleSelectedPluginPeers),
        ));
    }
    let plugin_toolbar = build_span_row(hit_map, installed_layout[1], toolbar_segments);
    frame.render_widget(Paragraph::new(plugin_toolbar), installed_layout[1]);

    if let InputMode::ConfirmRemovePlugin { profile, package } = &app.input_mode {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Red))
            .title(" 移除确认 ");
        let inner = block.inner(left_parts[1]);
        frame.render_widget(block, left_parts[1]);
        let parts = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(1), Constraint::Length(1)])
            .split(inner);
        frame.render_widget(
            Paragraph::new(format!(
                "确认从 {profile} 移除插件 {package}？（不删除会话或本地源码）"
            ))
            .style(Style::default().fg(Color::Yellow)),
            parts[0],
        );
        let btns = build_span_row(
            hit_map,
            parts[1],
            vec![
                (
                    "[y] 确认移除".into(),
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                    Some(ClickAction::ConfirmRemovePlugin),
                ),
                ("    ".into(), Style::default(), None),
                (
                    "[n / Esc] 取消".into(),
                    Style::default().fg(Color::Gray),
                    Some(ClickAction::CancelModal),
                ),
            ],
        );
        frame.render_widget(Paragraph::new(btns), parts[1]);
    }

    // 右：表单 + 版本列表 + 兼容声明
    let compact = rows[2].height < 14;
    let right_parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(4),
            Constraint::Length(if compact { 4 } else { 7 }),
            Constraint::Min(if compact { 2 } else { 6 }),
        ])
        .split(cols[1]);

    let edit_pkg = app.input_mode == InputMode::Editing(EditField::PluginPackage);
    let edit_ver = app.input_mode == InputMode::Editing(EditField::PluginVersion);
    let form_block = Block::default()
        .borders(Borders::ALL)
        .border_style(focus_border(edit_pkg || edit_ver))
        .title(" 安装或切换插件版本 ");
    let form_inner = form_block.inner(right_parts[0]);
    frame.render_widget(form_block, right_parts[0]);
    let form_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(form_inner);

    let pkg_display = if app.plugin_name_input.is_empty() {
        "<例如 dsh-better-sidebar>".to_string()
    } else {
        app.plugin_name_input.clone()
    };
    let ver_display = if app.plugin_query.version_input.is_empty() {
        "<例如 0.19.1>".to_string()
    } else {
        app.plugin_query.version_input.clone()
    };
    let input_line = build_span_row(
        hit_map,
        form_rows[0],
        vec![
            (
                format!("npm 包名 [n]: {pkg_display}"),
                if edit_pkg {
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::White)
                },
                Some(ClickAction::EditField(EditField::PluginPackage)),
            ),
            ("   ".into(), Style::default(), None),
            (
                format!("精确版本 [e]: {ver_display}"),
                if edit_ver {
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::White)
                },
                Some(ClickAction::EditField(EditField::PluginVersion)),
            ),
        ],
    );
    frame.render_widget(Paragraph::new(input_line), form_rows[0]);

    let btn_line = build_span_row(
        hit_map,
        form_rows[1],
        vec![
            (
                "[f] 获取可用版本".into(),
                if app.busy || app.plugin_query.loading_list {
                    Style::default().fg(Color::DarkGray)
                } else {
                    Style::default().fg(Color::Cyan)
                },
                Some(ClickAction::FetchVersions(QueryKind::Plugin)),
            ),
            ("   ".into(), Style::default(), None),
            (
                "[v] 查看兼容声明".into(),
                if app.busy || app.plugin_query.loading_detail || app.plugin_query.loading_list {
                    Style::default().fg(Color::DarkGray)
                } else {
                    Style::default().fg(Color::Cyan)
                },
                Some(ClickAction::LoadDetails(QueryKind::Plugin)),
            ),
            ("   ".into(), Style::default(), None),
            (
                "[i] 安装指定版本".into(),
                if app.can_install_plugin() {
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::DarkGray)
                },
                Some(ClickAction::InstallPlugin),
            ),
        ],
    );
    frame.render_widget(Paragraph::new(btn_line), form_rows[1]);

    let ver_focused = app.plugin_focus == PluginFocus::Versions;
    let compat_focused = app.plugin_focus == PluginFocus::Compat;
    draw_version_list(
        frame,
        &mut app.plugin_query,
        QueryKind::Plugin,
        ver_focused,
        right_parts[1],
        hit_map,
    );
    draw_compat_panel(
        frame,
        app,
        QueryKind::Plugin,
        compat_focused,
        right_parts[2],
        hit_map,
    );
}

/// 共享配置差异摘要行（展开时显示，有界）。
fn shared_diff_lines(app: &App) -> Vec<Line<'static>> {
    let Some(report) = &app.shared else {
        return vec![Line::styled(
            "共享配置状态读取中…",
            Style::default().fg(Color::DarkGray),
        )];
    };
    let mut lines = Vec::new();
    let ids_of = |source: &str| -> String {
        let ids: Vec<String> = report
            .entries
            .iter()
            .filter(|e| e.source == source)
            .map(|e| {
                if e.is_insert {
                    // Cordis insert blocks: root inserts have no id;
                    // show the inserted nested ids (and the target
                    // group when the block names one) instead.
                    let nested = e.insert_ids.join(", ");
                    match (&e.id, nested.is_empty()) {
                        (Some(group), false) => format!("insert→{group}: {nested}"),
                        (Some(group), true) => format!("insert→{group}"),
                        (None, false) => format!("insert: {nested}"),
                        (None, true) => "insert".to_string(),
                    }
                } else {
                    e.id.as_deref().unwrap_or("<无 id>").to_string()
                }
            })
            .collect();
        if ids.is_empty() {
            "（无）".into()
        } else {
            let joined = ids.join(", ");
            if joined.width() > 64 {
                let mut cut: String = joined.chars().take(56).collect();
                cut.push('…');
                cut
            } else {
                joined
            }
        }
    };
    if !report.drift_ids.is_empty() {
        lines.push(Line::styled(
            format!("漂移条目: {}", report.drift_ids.join(", ")),
            Style::default().fg(Color::Yellow),
        ));
    }
    if !report.only_in_web.is_empty() {
        lines.push(Line::styled(
            format!("仅 web: {}", report.only_in_web.join(", ")),
            Style::default().fg(Color::Gray),
        ));
    }
    if !report.only_in_tui.is_empty() {
        lines.push(Line::styled(
            format!("仅 dsh-tui: {}", report.only_in_tui.join(", ")),
            Style::default().fg(Color::Gray),
        ));
    }
    if !report.only_in_shared.is_empty() {
        lines.push(Line::styled(
            format!("仅共享: {}", report.only_in_shared.join(", ")),
            Style::default().fg(Color::Gray),
        ));
    }
    if lines.is_empty() {
        lines.push(Line::styled(
            "两侧与共享正本没有可见差异。",
            Style::default().fg(Color::DarkGray),
        ));
    }
    lines.push(Line::styled(
        format!(
            "条目 id · 共享: {} · web: {} · tui: {}",
            ids_of("shared"),
            ids_of("web"),
            ids_of("dsh-tui")
        ),
        Style::default().fg(Color::Gray),
    ));
    lines
}

fn draw_shared_panel(
    frame: &mut Frame,
    app: &App,
    area: Rect,
    diff_lines: &[Line<'static>],
    hit_map: &mut HitMap,
) {
    let focused = app.plugin_focus == PluginFocus::Shared;
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(focus_border(focused))
        .title(" Web + TUI 共享配置 ([Space] 展开差异) ");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 {
        return;
    }

    let (status_label_text, status_style, counts) = match &app.shared {
        Some(r) => {
            let style = match r.status {
                SharedConfigStatus::Unified => Style::default().fg(Color::Green),
                SharedConfigStatus::UnifiedWithDrift => {
                    Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
                }
                SharedConfigStatus::Separate => Style::default().fg(Color::Gray),
                SharedConfigStatus::Empty => Style::default().fg(Color::DarkGray),
            };
            (
                shared_status_label(r.status),
                style,
                format!(
                    "共享 {} · web {} · dsh-tui {} · 漂移 {} 项",
                    r.shared_count,
                    r.web_count,
                    r.tui_count,
                    r.drift_ids.len()
                ),
            )
        }
        None => (
            "读取中",
            Style::default().fg(Color::DarkGray),
            String::new(),
        ),
    };

    let mut rows: Vec<Rect> = Vec::new();
    let mut constraints = vec![
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ];
    if app.shared_expanded {
        constraints.push(Constraint::Min(0));
    }
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(inner);
    rows.extend(parts.iter().copied());

    let status_line = build_span_row(
        hit_map,
        rows[0],
        vec![
            (format!("状态: {status_label_text}"), status_style, None),
            ("   ".into(), Style::default(), None),
            (counts, Style::default().fg(Color::DarkGray), None),
            ("   ".into(), Style::default(), None),
            (
                if app.shared_expanded {
                    "▼ 差异"
                } else {
                    "▶ 差异"
                }
                .into(),
                Style::default().fg(Color::Cyan),
                Some(ClickAction::ToggleSharedDiff),
            ),
        ],
    );
    frame.render_widget(Paragraph::new(status_line), rows[0]);

    let can_unify = !app.busy;
    let can_merge = !app.busy
        && app
            .shared
            .as_ref()
            .map(|r| r.shared_exists)
            .unwrap_or(false);
    let btn_style = |enabled: bool| {
        if enabled {
            Style::default().fg(Color::Cyan)
        } else {
            Style::default().fg(Color::DarkGray)
        }
    };
    let btn_line = build_span_row(
        hit_map,
        rows[1],
        vec![
            (
                "[W] 整合(Web 优先)".into(),
                btn_style(can_unify),
                Some(ClickAction::SharedUnifyWeb),
            ),
            ("  ".into(), Style::default(), None),
            (
                "[T] 整合(TUI 优先)".into(),
                btn_style(can_unify),
                Some(ClickAction::SharedUnifyTui),
            ),
            ("  ".into(), Style::default(), None),
            (
                "[M] 合并漂移".into(),
                btn_style(can_merge),
                Some(ClickAction::SharedMerge),
            ),
            ("  ".into(), Style::default(), None),
            (
                "[U] 拆回独立".into(),
                btn_style(can_merge),
                Some(ClickAction::SharedSplit),
            ),
        ],
    );
    frame.render_widget(Paragraph::new(btn_line), rows[1]);

    frame.render_widget(
        Paragraph::new("变更均自动备份；dshm 内置安全模式使用隔离 DSH_HOME，不受整合/拆回影响。")
            .style(Style::default().fg(Color::DarkGray)),
        rows[2],
    );

    if app.shared_expanded && rows.len() > 3 {
        // 行数超过面板容量时保留末行（条目 id 摘要），避免摘要被截断隐藏。
        let capacity = rows[3].height.max(1) as usize;
        let shown: Vec<Line> = if diff_lines.len() > capacity {
            let mut head: Vec<Line> = diff_lines
                .iter()
                .take(capacity.saturating_sub(1))
                .cloned()
                .collect();
            if let Some(last) = diff_lines.last() {
                head.push(last.clone());
            }
            head
        } else {
            diff_lines.to_vec()
        };
        frame.render_widget(
            Paragraph::new(shown).wrap(Wrap { trim: true }),
            rows[3],
        );
    }
}

fn draw_version_list(
    frame: &mut Frame,
    q: &mut crate::app::QueryState,
    kind: QueryKind,
    focused: bool,
    area: Rect,
    hit_map: &mut HitMap,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(focus_border(focused))
        .title(format!(" 已发布版本 · {} ", q.version_status));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let scroll_target = match kind {
        QueryKind::Core => ScrollTarget::CoreVersions,
        QueryKind::Plugin => ScrollTarget::PluginVersions,
        QueryKind::Tui => ScrollTarget::TuiVersions,
    };
    hit_map.add_scroll(inner, scroll_target);

    if q.versions.is_empty() {
        let placeholder = if q.loading_list {
            "正在从 npm 获取版本…"
        } else if q.version_status.contains("失败") {
            "获取失败，按 [f] 重试"
        } else {
            "尚未获取版本"
        };
        frame.render_widget(
            Paragraph::new(placeholder).style(Style::default().fg(Color::DarkGray)),
            inner,
        );
        return;
    }

    let count = q.versions.len();
    let items: Vec<ListItem> = q
        .versions
        .iter()
        .map(|v| ListItem::new(q.format_version_label(v)))
        .collect();
    q.list_state.select(Some(q.selected_idx));
    let list = List::new(items)
        .highlight_style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("> ");
    frame.render_stateful_widget(list, inner, &mut q.list_state);

    let offset = q.list_state.offset();
    for row_rel in 0..inner.height {
        let idx = offset + row_rel as usize;
        if idx < count {
            hit_map.add_click(
                Rect::new(inner.x, inner.y + row_rel, inner.width, 1),
                ClickAction::SelectPublishedVersion(kind, idx),
            );
        }
    }
}

fn draw_compat_panel(
    frame: &mut Frame,
    app: &mut App,
    kind: QueryKind,
    focused: bool,
    area: Rect,
    hit_map: &mut HitMap,
) {
    let (lines, interactive_rows) = build_compat_lines(app, kind);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(focus_border(focused))
        .title(" 兼容声明 ([Space] 或点击 ▶/▼ 展开/折叠) ");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let scroll_target = match kind {
        QueryKind::Core => ScrollTarget::CoreCompat,
        QueryKind::Plugin => ScrollTarget::PluginCompat,
        QueryKind::Tui => ScrollTarget::TuiReport,
    };
    hit_map.add_scroll(inner, scroll_target);

    let inner_w = inner.width.max(1) as usize;
    let mut visual_starts: Vec<usize> = Vec::with_capacity(lines.len());
    let mut total_visual: usize = 0;
    for line in &lines {
        visual_starts.push(total_visual);
        let h = line.width().max(1).div_ceil(inner_w);
        total_visual += h;
    }
    let max_scroll = total_visual.saturating_sub(inner.height as usize) as u16;
    let scroll = {
        let q = app.query_mut(kind);
        q.compat_max_scroll = max_scroll;
        q.compat_scroll = q.compat_scroll.min(max_scroll);
        q.compat_scroll
    };

    for (line_idx, action) in interactive_rows {
        if let Some(&vis_row) = visual_starts.get(line_idx) {
            if vis_row >= scroll as usize {
                let rel_y = (vis_row - scroll as usize) as u16;
                if rel_y < inner.height {
                    hit_map.add_click(Rect::new(inner.x, inner.y + rel_y, inner.width, 1), action);
                }
            }
        }
    }

    let p = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((scroll, 0));
    frame.render_widget(p, inner);
}

fn draw_logs(frame: &mut Frame, app: &mut App, area: Rect, hit_map: &mut HitMap) {
    let raw = app
        .state
        .as_ref()
        .map(|s| s.log_tail.as_str())
        .filter(|t| !t.trim().is_empty())
        .unwrap_or("暂无管理操作。");
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" 操作日志 (↑↓/j/k/滚轮 滚动 · g/G 顶部/尾部) ");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    hit_map.add_scroll(inner, ScrollTarget::Logs);

    let lines: Vec<Line> = raw.lines().map(Line::raw).collect();
    let inner_w = inner.width.max(1) as usize;
    let total_visual: usize = lines
        .iter()
        .map(|l| l.width().max(1).div_ceil(inner_w))
        .sum();
    let max_scroll = total_visual.saturating_sub(inner.height as usize) as u16;
    app.log_max_scroll = max_scroll;
    let scroll = if app.log_follow_tail {
        app.log_scroll = max_scroll;
        max_scroll
    } else {
        app.log_scroll = app.log_scroll.min(max_scroll);
        app.log_scroll
    };

    let p = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((scroll, 0));
    frame.render_widget(p, inner);
}

/// 居中模态遮罩：Clear 覆盖背景，仅模态按钮可点击（app 层同时做遮罩门禁）。
fn draw_modal(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    body: Vec<Line<'static>>,
    confirm_label: &str,
    confirm_action: ClickAction,
    hit_map: &mut HitMap,
) {
    let width = area.width.saturating_sub(4).min(76).max(20);
    let height = area.height.saturating_sub(2).min(11).max(6);
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    let rect = Rect::new(x, y, width, height);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Red).add_modifier(Modifier::BOLD))
        .title(title.to_string());
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(inner);
    let p = Paragraph::new(body)
        .style(Style::default())
        .wrap(Wrap { trim: true });
    frame.render_widget(p, parts[0]);
    let btns = build_span_row(
        hit_map,
        parts[1],
        vec![
            (
                confirm_label.to_string(),
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                Some(confirm_action),
            ),
            ("    ".into(), Style::default(), None),
            (
                "[n / Esc] 取消".into(),
                Style::default().fg(Color::Gray),
                Some(ClickAction::CancelModal),
            ),
        ],
    );
    frame.render_widget(Paragraph::new(btns), parts[1]);
}

fn draw_footer(frame: &mut Frame, app: &App, area: Rect) {
    let text = match &app.input_mode {
        InputMode::Editing(_) => {
            "输入中：键入字符 / Backspace 删除 / Enter 或 Esc 完成编辑（可直接点击按钮提交）"
        }
        InputMode::ConfirmUninstallCore { .. } => {
            "卸载确认：[y] 或点击确认卸载  [n / Esc] 或点击取消"
        }
        InputMode::ConfirmRemovePlugin { .. } => {
            "移除确认：[y] 或点击确认移除  [n / Esc] 或点击取消"
        }
        InputMode::ConfirmUninstallTui { .. } => {
            "卸载 dsh-tui 确认：[y] 或点击确认卸载  [n / Esc] 或点击取消"
        }
        InputMode::ConfirmShared { .. } => {
            "共享配置确认：[y] 或点击确认执行  [n / Esc] 或点击取消（自动备份，安全模式不受影响）"
        }
        InputMode::Normal => match app.tab {
            Tab::Launch => "[1-5] 页签  [o] 普通 Web  [x] 停后端  [s] 安全 Web  [k] 停安全  [m] 打开方式  [t] dsh-tui  [u] TUI 安全  [D] 诊断  [j] TUI 管理  [R] 刷新  [q] 退出",
            Tab::Kernel => "[1-5] 页签  [Tab] 切焦点  [↑↓/滚轮] 选择  [e] 输版本  [f] 获取版本  [v] 查声明  [i] 安装  [d] 卸载  [q] 退出",
            Tab::Tui => "[1-5] 页签  [Tab] 切焦点  [↑↓] 选择  [Enter] 切换  [d] 卸载  [a/A] 对齐  [D] 诊断  [e] 版本  [f] 获取  [v] 声明  [i] 安装  [q] 退出",
            Tab::Plugins => "[1-5] 页签  [Tab] 切焦点  [p] 切环境  [W/T] 整合  [M] 合并漂移  [U] 拆回  [n] 包名  [e] 版本  [f] 获取  [i] 安装  [t] 启停  [r] 移除  [S] 同步  [q] 退出",
            Tab::Logs => "[1-5] 页签  [↑↓/j/k/滚轮] 滚动  [PgUp/PgDn] 翻页  [g/G] 顶部/尾部  [R] 刷新  [q] 退出",
        },
    };
    let p = Paragraph::new(text)
        .style(Style::default().fg(Color::DarkGray))
        .wrap(Wrap { trim: true });
    frame.render_widget(p, area);
}
