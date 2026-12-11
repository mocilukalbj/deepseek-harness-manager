use crate::app::{
    status_label, App, ClickAction, CompatView, EditField, HitMap, InputMode, KernelFocus,
    NoticeKind, PluginFocus, QueryKind, ScrollTarget, Tab,
};
use dsh_core::{RangeKind, RangeRow, RangeStatus};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph, Wrap};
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
            if kind == QueryKind::Plugin {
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
        Tab::Plugins => draw_plugins(frame, app, outer[2], &mut hit_map),
        Tab::Logs => draw_logs(frame, app, outer[2], &mut hit_map),
    }
    draw_footer(frame, app, outer[3]);
    hit_map
}

fn draw_header(frame: &mut Frame, app: &App, area: Rect, hit_map: &mut HitMap) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" DeepSeek Harness · dshm [LOCAL DESKTOP] ");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width == 0 {
        return;
    }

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
        segments.push((format!(" {} ", tab.title()), style, Some(ClickAction::SwitchTab(*tab))));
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
            Constraint::Length(3),
            Constraint::Min(8),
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

    let overview = Paragraph::new(Line::from(vec![
        Span::styled("当前内核: ", Style::default().fg(Color::DarkGray)),
        Span::styled(core_ver, Style::default().add_modifier(Modifier::BOLD)),
        Span::raw("   "),
        Span::styled(
            if normal_running {
                "[普通后端运行中]"
            } else {
                "[普通后端未运行]"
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
    ]))
    .block(Block::default().borders(Borders::ALL).title(" 启动与恢复 "));
    frame.render_widget(overview, sections[0]);

    let cards = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(sections[1]);

    // Normal mode card
    let normal_block = Block::default().borders(Borders::ALL).title(" 普通模式 ");
    let normal_inner = normal_block.inner(cards[0]);
    frame.render_widget(normal_block, cards[0]);
    let normal_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(2), Constraint::Length(1)])
        .split(normal_inner);
    frame.render_widget(
        Paragraph::new("加载日常插件、会话和配置，继续原来的工作。").wrap(Wrap { trim: true }),
        normal_rows[0],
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
    let normal_btn_line = build_span_row(
        hit_map,
        normal_rows[1],
        vec![
            (
                "[o] 打开普通模式".into(),
                open_norm_style,
                Some(ClickAction::OpenNormal),
            ),
            ("   ".into(), Style::default(), None),
            (
                "[x] 停止后端".into(),
                stop_norm_style,
                Some(ClickAction::StopNormal),
            ),
        ],
    );
    frame.render_widget(Paragraph::new(normal_btn_line), normal_rows[1]);

    // Safe mode card
    let safe_block = Block::default().borders(Borders::ALL).title(" 安全模式 ");
    let safe_inner = safe_block.inner(cards[1]);
    frame.render_widget(safe_block, cards[1]);
    let safe_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(2), Constraint::Length(1)])
        .split(safe_inner);
    frame.render_widget(
        Paragraph::new("仅加载官方基础组件和 WebUI，跳过所有第三方插件与自定义覆盖配置。")
            .wrap(Wrap { trim: true }),
        safe_rows[0],
    );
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
    let safe_btn_line = build_span_row(
        hit_map,
        safe_rows[1],
        vec![
            (
                "[s] 打开安全模式".into(),
                open_safe_style,
                Some(ClickAction::OpenSafe),
            ),
            ("   ".into(), Style::default(), None),
            (
                "[k] 停止安全模式".into(),
                stop_safe_style,
                Some(ClickAction::StopSafe),
            ),
        ],
    );
    frame.render_widget(Paragraph::new(safe_btn_line), safe_rows[1]);

    // Recovery note
    let note_block = Block::default().borders(Borders::ALL);
    let note_inner = note_block.inner(sections[2]);
    frame.render_widget(note_block, sections[2]);
    let note_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(note_inner);
    frame.render_widget(
        Paragraph::new("安全模式使用独立环境：每次启动创建干净的数据目录，使用单独端口。日常会话不会出现在这里，也不会被修改。")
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

    // Local cores list + bottom action toolbar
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

    // Uninstall confirmation panel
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

    // Exact version bar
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

fn draw_plugins(frame: &mut Frame, app: &mut App, area: Rect, hit_map: &mut HitMap) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(8)])
        .split(area);

    let prof_label = if app.selected_profile.is_empty() {
        "无".to_string()
    } else {
        app.selected_profile.clone()
    };
    let prof_block = Block::default().borders(Borders::ALL).title(" 插件管理 ");
    let prof_inner = prof_block.inner(rows[0]);
    frame.render_widget(prof_block, rows[0]);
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
        .split(rows[1]);

    // Left: Installed plugins + toolbar + confirm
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
            }
            let mut item_heights: Vec<u16> = Vec::with_capacity(profile.plugins.len());
            let items: Vec<ListItem> = profile
                .plugins
                .iter()
                .map(|pl| {
                    let badge = if pl.enabled { "[已启用]" } else { "[已停用]" };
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

    let toggle_label = if plugin_enabled {
        "[t] 停用"
    } else {
        "[t] 启用"
    };
    let can_act = !app.busy && has_selected_plugin;
    let plugin_toolbar = build_span_row(
        hit_map,
        installed_layout[1],
        vec![
            (
                "[c] 切换版本".into(),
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
                "[Space] 详情".into(),
                if has_selected_plugin {
                    Style::default().fg(Color::Gray)
                } else {
                    Style::default().fg(Color::DarkGray)
                },
                Some(ClickAction::ToggleSelectedPluginPeers),
            ),
        ],
    );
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

    // Right: Form + Version list + Compat
    let right_parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(4),
            Constraint::Length(7),
            Constraint::Min(6),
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
        InputMode::Normal => match app.tab {
            Tab::Launch => "[1-4] 切换页面  [o] 打开普通  [x] 停普通  [s] 打开安全  [k] 停安全  [g] 版本管理  [R] 刷新  [q] 退出  (左键点击/滚轮可用)",
            Tab::Kernel => "[1-4] 页签  [Tab] 切焦点  [↑↓/滚轮] 选择  [e] 输版本  [f] 获取版本  [v] 查声明  [i] 安装  [d] 卸载  [q] 退出",
            Tab::Plugins => "[1-4] 页签  [Tab] 切焦点  [p] 切环境  [n] 包名  [e] 版本  [f] 获取  [v] 声明  [i] 安装  [t] 启停  [r] 移除  [q] 退出",
            Tab::Logs => "[1-4] 切换页面  [↑↓/j/k/滚轮] 滚动  [PgUp/PgDn] 翻页  [g/G] 顶部/尾部  [R] 刷新  [q] 退出",
        },
    };
    let p = Paragraph::new(text)
        .style(Style::default().fg(Color::DarkGray))
        .wrap(Wrap { trim: true });
    frame.render_widget(p, area);
}
