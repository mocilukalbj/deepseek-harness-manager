//! Reproducible SVG terminal screenshot generator for `dshm`.
//!
//! Renders the real `dsh_manager::ui::draw` frame through `ratatui::TestBackend`
//! for each supported locale (`zh-CN`, `zh-TW`, `en`) and exports crisp,
//! self-contained vector SVGs under `docs/screenshots/`.
//!
//! Run:
//!   cargo run -p dsh-manager --example render_screenshots --locked

use dsh_core::{
    ActionMessage, CoreEntry, CoreMeta, Inventory, Locale, PluginEntry, ProfileEntry, RangeKind,
    RangeRow, RangeStatus, Response, SharedConfigEntryInfo, SharedConfigStatus,
    SharedConfigStatusReport, TuiAlignment, TuiCompatInfo, TuiEntry, TuiInventory, TuiMeta,
    TUI_PACKAGE,
};
use dsh_manager::app::{App, Tab, WorkEvent, WorkKind};
use dsh_manager::frontend::OpenMode;
use dsh_manager::ui::draw;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};
use ratatui::Terminal;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use unicode_width::UnicodeWidthStr;

const TERM_COLS: u16 = 158;
const TERM_ROWS: u16 = 24;

const CELL_W: f64 = 7.2;
const CELL_H: f64 = 19.6;
const FONT_SIZE: f64 = 12.0;

const OUTER_PAD_X: f64 = 34.0;
const OUTER_PAD_Y: f64 = 30.0;
const CHROME_H: f64 = 38.0;
const INNER_PAD_X: f64 = 18.0;
const INNER_PAD_Y: f64 = 14.0;

fn showcase_inventory() -> Inventory {
    let mut peers = BTreeMap::new();
    peers.insert("@deepseek-ai/dsh-llm".into(), "^0.3.0-rc.1".into());
    Inventory {
        core: Some(CoreMeta {
            version: "0.3.0-rc.1".into(),
            entry: "/home/alice/.local/share/dsh-tauri/kernels/0.3.0-rc.1/node_modules/@deepseek-ai/dsh/lib/bin.js".into(),
            root: "/home/alice/.local/share/dsh-tauri/kernels/0.3.0-rc.1/node_modules/@deepseek-ai/dsh".into(),
        }),
        core_error: None,
        cores: vec![CoreEntry {
            version: "0.3.0-rc.1".into(),
            entry: "/home/alice/.local/share/dsh-tauri/kernels/0.3.0-rc.1/node_modules/@deepseek-ai/dsh/lib/bin.js".into(),
            root: "/home/alice/.local/share/dsh-tauri/kernels/0.3.0-rc.1/node_modules/@deepseek-ai/dsh".into(),
            current: true,
            uninstall_kind: Some("managed".into()),
            uninstall_path: Some("/home/alice/.local/share/dsh-tauri/kernels/0.3.0-rc.1".into()),
            can_uninstall: false,
            uninstall_reason: String::new(),
        }],
        profiles: vec![
            ProfileEntry {
                name: "web".into(),
                error: None,
                plugins: vec![PluginEntry {
                    name: "dsh-better-sidebar".into(),
                    version: Some("0.19.1".into()),
                    spec: "0.19.1".into(),
                    enabled: true,
                    peers,
                    local: false,
                }],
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
        normal_running: true,
        safe_running: false,
        safe_port: 3081,
        dsh_home: "/home/alice/.dsh".into(),
        log_tail: String::new(),
    }
}

fn showcase_tui_inventory() -> TuiInventory {
    TuiInventory {
        package: TUI_PACKAGE.into(),
        current_launcher: Some("/home/alice/.npm-global/bin/dsh-tui".into()),
        dst_launcher: Some("/home/alice/.npm-global/bin/dst".into()),
        launcher_error: None,
        core_version: Some("0.3.0-rc.1".into()),
        current: Some(TuiMeta {
            version: "0.21.1".into(),
            entry: "/home/alice/.local/share/dsh-tauri/dsh-tui/versions/0.21.1/bin/dsh-tui.js".into(),
            root: "/home/alice/.local/share/dsh-tauri/dsh-tui/versions/0.21.1".into(),
        }),
        managed_version: Some("0.21.1".into()),
        managed_entry: Some("/home/alice/.local/share/dsh-tauri/dsh-tui/versions/0.21.1/bin/dsh-tui.js".into()),
        original_global_version: None,
        original_entry: None,
        profile_spec: Some("0.21.1".into()),
        profile_version: Some("0.21.1".into()),
        profile_bundle_enabled: true,
        profile_error: None,
        versions: vec![TuiEntry {
            version: "0.21.1".into(),
            entry: "/home/alice/.local/share/dsh-tauri/dsh-tui/versions/0.21.1/bin/dsh-tui.js".into(),
            root: "/home/alice/.local/share/dsh-tauri/dsh-tui/versions/0.21.1".into(),
            current: true,
            uninstall_kind: Some("managed".into()),
            uninstall_path: Some("/home/alice/.local/share/dsh-tauri/dsh-tui/versions/0.21.1".into()),
            can_uninstall: false,
            uninstall_reason: String::new(),
        }],
        alignment: TuiAlignment::Aligned,
        compat: Some(TuiCompatInfo {
            package: TUI_PACKAGE.into(),
            version: Some("0.21.1".into()),
            entry: Some("/home/alice/.local/share/dsh-tauri/dsh-tui/versions/0.21.1/bin/dsh-tui.js".into()),
            checks: vec![RangeRow {
                name: "@deepseek-ai/dsh".into(),
                range: ">=0.2.0".into(),
                version: Some("0.3.0-rc.1".into()),
                kind: RangeKind::Dsh,
                optional: false,
                status: RangeStatus::Match,
                reason: None,
            }],
            status: RangeStatus::Match,
        }),
    }
}

fn showcase_shared_config() -> SharedConfigStatusReport {
    SharedConfigStatusReport {
        status: SharedConfigStatus::Unified,
        shared_exists: true,
        web_exists: true,
        tui_exists: true,
        shared_count: 4,
        web_count: 0,
        tui_count: 0,
        drift_ids: vec![],
        only_in_web: vec![],
        only_in_tui: vec![],
        only_in_shared: vec![],
        entries: vec![SharedConfigEntryInfo {
            source: "shared".into(),
            id: Some("llm-deepseek".into()),
            name: Some("deepseek".into()),
            is_insert: false,
            insert_ids: vec![],
        }],
    }
}

fn build_app(locale: Locale) -> App {
    let mut app = App::new_with_locale(None, locale);
    app.open_mode = OpenMode::Auto;
    app.handle_work_event(WorkEvent::Completed {
        kind: WorkKind::Refresh { silent: false },
        result: Ok(Response::Inventory(showcase_inventory())),
    });
    app.handle_work_event(WorkEvent::Completed {
        kind: WorkKind::TuiRefresh { silent: false },
        result: Ok(Response::TuiInventory(showcase_tui_inventory())),
    });
    app.handle_work_event(WorkEvent::Completed {
        kind: WorkKind::SharedRefresh,
        result: Ok(Response::SharedConfig(showcase_shared_config())),
    });
    let ready_msg = match locale {
        Locale::ZhCn => "已在 WebView 窗口打开普通模式 · 0.3.0-rc.1（http://127.0.0.1:3080/?token=[REDACTED]）。",
        Locale::ZhTw => "已在 WebView 視窗開啟一般模式 · 0.3.0-rc.1（http://127.0.0.1:3080/?token=[REDACTED]）。",
        Locale::En => "Opened Normal mode in WebView window · 0.3.0-rc.1 (http://127.0.0.1:3080/?token=[REDACTED]).",
    };
    app.handle_work_event(WorkEvent::Completed {
        kind: WorkKind::Mutation(dsh_core::Request::OpenNormal),
        result: Ok(Response::Message(ActionMessage {
            message: ready_msg.into(),
        })),
    });
    app.switch_tab(Tab::Launch);
    app
}

fn fg_hex(color: Color) -> &'static str {
    match color {
        Color::Cyan | Color::LightCyan => "#7dcfff",
        Color::Green | Color::LightGreen => "#9ece6a",
        Color::Yellow | Color::LightYellow => "#e0af68",
        Color::Red | Color::LightRed => "#f7768e",
        Color::Magenta | Color::LightMagenta => "#bb9af7",
        Color::Blue | Color::LightBlue => "#7aa2f7",
        Color::White => "#e2e8f0",
        Color::Gray => "#a9b1d6",
        Color::DarkGray => "#6c76a8",
        Color::Black => "#161822",
        _ => "#c8d3f5",
    }
}

fn bg_hex(color: Color) -> Option<&'static str> {
    match color {
        Color::Reset => None,
        other => Some(fg_hex(other)),
    }
}

fn is_box_drawing(sym: &str) -> bool {
    matches!(
        sym,
        "─" | "│" | "┌" | "┐" | "└" | "┘" | "├" | "┤" | "┬" | "┴" | "┼"
    )
}

fn is_centered_symbol(sym: &str) -> bool {
    matches!(
        sym,
        "·" | "→" | "←" | "↑" | "↓" | "★" | "✓" | "✗" | "▶" | "▼" | "—" | "…" | "×" | "↔"
    )
}

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn font_stack(locale: Locale) -> &'static str {
    match locale {
        Locale::ZhCn => {
            "'JetBrains Mono', 'Cascadia Mono', 'SF Mono', 'Fira Code', 'Sarasa Mono SC', 'Noto Sans Mono CJK SC', 'PingFang SC', 'Microsoft YaHei', 'DejaVu Sans Mono', monospace"
        }
        Locale::ZhTw => {
            "'JetBrains Mono', 'Cascadia Mono', 'SF Mono', 'Fira Code', 'Sarasa Mono TC', 'Noto Sans Mono CJK TC', 'PingFang TC', 'Microsoft JhengHei', 'DejaVu Sans Mono', monospace"
        }
        Locale::En => {
            "'JetBrains Mono', 'Cascadia Mono', 'SF Mono', 'Fira Code', 'DejaVu Sans Mono', 'Ubuntu Mono', monospace"
        }
    }
}

fn render_buffer_to_svg(buf: &Buffer, locale: Locale) -> String {
    let cols = buf.area.width;
    // Trim trailing completely blank row (e.g. second footer line when footer fits on one row).
    let mut rows = buf.area.height;
    while rows > 1
        && (0..cols).all(|x| {
            let c = &buf[(x, rows - 1)];
            (c.symbol() == " " || c.symbol().is_empty()) && c.bg == Color::Reset
        })
    {
        rows -= 1;
    }

    let grid_w = cols as f64 * CELL_W;
    let grid_h = rows as f64 * CELL_H;
    let win_w = grid_w + INNER_PAD_X * 2.0;
    let win_h = CHROME_H + grid_h + INNER_PAD_Y * 2.0;
    let total_w = (win_w + OUTER_PAD_X * 2.0).ceil();
    let total_h = (win_h + OUTER_PAD_Y * 2.0).ceil();

    let win_x = OUTER_PAD_X;
    let win_y = OUTER_PAD_Y;
    let origin_x = win_x + INNER_PAD_X;
    let origin_y = win_y + CHROME_H + INNER_PAD_Y;

    let cmd_title = format!("dshm --lang {}", locale.code());
    let lang_badge = locale.native_name();
    let badge_w = match locale {
        Locale::En => 72.0,
        _ => 84.0,
    };
    let badge_x = win_x + win_w - badge_w - 14.0;
    let badge_y = win_y + 9.0;

    let mut svg = String::with_capacity(32 * 1024);
    let _ = writeln!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{total_w:.0}" height="{total_h:.0}" viewBox="0 0 {total_w:.0} {total_h:.0}" role="img" aria-label="DeepSeek Harness Manager ({lang_badge})">"#
    );
    let _ = writeln!(svg, "  <defs>");
    let _ = writeln!(
        svg,
        r##"    <linearGradient id="bg-grad" x1="0%" y1="0%" x2="100%" y2="100%">
      <stop offset="0%" stop-color="#0b1020"/>
      <stop offset="50%" stop-color="#131c36"/>
      <stop offset="100%" stop-color="#1b1636"/>
    </linearGradient>
    <radialGradient id="glow-a" cx="18%" cy="15%" r="55%">
      <stop offset="0%" stop-color="#38bdf8" stop-opacity="0.16"/>
      <stop offset="100%" stop-color="#38bdf8" stop-opacity="0"/>
    </radialGradient>
    <radialGradient id="glow-b" cx="85%" cy="85%" r="55%">
      <stop offset="0%" stop-color="#a855f7" stop-opacity="0.16"/>
      <stop offset="100%" stop-color="#a855f7" stop-opacity="0"/>
    </radialGradient>
    <filter id="win-shadow" x="-8%" y="-8%" width="116%" height="120%">
      <feDropShadow dx="0" dy="14" stdDeviation="16" flood-color="#04060d" flood-opacity="0.62"/>
    </filter>
    <clipPath id="win-clip">
      <rect x="{win_x:.1}" y="{win_y:.1}" width="{win_w:.1}" height="{win_h:.1}" rx="12" ry="12"/>
    </clipPath>"##
    );
    let _ = writeln!(svg, "  </defs>");

    let _ = writeln!(
        svg,
        "  <style>\n    .t {{ font-family: {}; font-size: {FONT_SIZE:.1}px; }}\n    .b {{ font-weight: 700; }}\n    .c {{ font-family: {}; font-size: 12.5px; }}\n  </style>",
        font_stack(locale),
        font_stack(locale)
    );

    // Outer showcase backdrop
    let _ = writeln!(
        svg,
        r##"  <rect width="{total_w:.0}" height="{total_h:.0}" rx="16" ry="16" fill="url(#bg-grad)"/>
  <rect width="{total_w:.0}" height="{total_h:.0}" rx="16" ry="16" fill="url(#glow-a)"/>
  <rect width="{total_w:.0}" height="{total_h:.0}" rx="16" ry="16" fill="url(#glow-b)"/>"##
    );

    // Terminal window shadow & container
    let _ = writeln!(
        svg,
        r##"  <rect x="{win_x:.1}" y="{win_y:.1}" width="{win_w:.1}" height="{win_h:.1}" rx="12" ry="12" fill="#161822" filter="url(#win-shadow)"/>
  <g clip-path="url(#win-clip)">
    <rect x="{win_x:.1}" y="{win_y:.1}" width="{win_w:.1}" height="{win_h:.1}" fill="#161822"/>
    <rect x="{win_x:.1}" y="{win_y:.1}" width="{win_w:.1}" height="{CHROME_H:.1}" fill="#1e2130"/>
    <line x1="{win_x:.1}" y1="{:.1}" x2="{:.1}" y2="{:.1}" stroke="#2d324a" stroke-width="1"/>
    <circle cx="{:.1}" cy="{:.1}" r="6" fill="#ff5f56"/>
    <circle cx="{:.1}" cy="{:.1}" r="6" fill="#ffbd2e"/>
    <circle cx="{:.1}" cy="{:.1}" r="6" fill="#27c93f"/>
    <text class="c b" x="{:.1}" y="{:.1}" fill="#a9b1d6" text-anchor="middle">{}</text>
    <rect x="{badge_x:.1}" y="{badge_y:.1}" width="{badge_w:.1}" height="20" rx="10" fill="#292e42" stroke="#414868" stroke-width="1"/>
    <text class="c" x="{:.1}" y="{:.1}" fill="#bb9af7" text-anchor="middle">{}</text>
  </g>
  <rect x="{win_x:.1}" y="{win_y:.1}" width="{win_w:.1}" height="{win_h:.1}" rx="12" ry="12" fill="none" stroke="#343b58" stroke-width="1.2"/>"##,
        win_y + CHROME_H,
        win_x + win_w,
        win_y + CHROME_H,
        win_x + 22.0,
        win_y + CHROME_H / 2.0,
        win_x + 42.0,
        win_y + CHROME_H / 2.0,
        win_x + 62.0,
        win_y + CHROME_H / 2.0,
        win_x + win_w / 2.0,
        win_y + 23.5,
        escape_xml(&cmd_title),
        badge_x + badge_w / 2.0,
        badge_y + 14.0,
        escape_xml(lang_badge),
    );

    // 1. Optional cell backgrounds
    let mut bg_layer = String::new();
    for y in 0..rows {
        for x in 0..cols {
            let cell = &buf[(x, y)];
            if let Some(bg) = bg_hex(cell.bg) {
                let rx = origin_x + x as f64 * CELL_W;
                let ry = origin_y + y as f64 * CELL_H;
                let _ = writeln!(
                    bg_layer,
                    r#"    <rect x="{rx:.2}" y="{ry:.2}" width="{CELL_W:.2}" height="{CELL_H:.2}" fill="{bg}"/>"#
                );
            }
        }
    }
    if !bg_layer.is_empty() {
        let _ = writeln!(svg, "  <g>\n{bg_layer}  </g>");
    }

    // 2. Crisp vector box-drawing lines (merged horizontally & vertically where possible)
    let mut lines_layer = String::new();
    let r = 3.0_f64;

    // Merge consecutive horizontal ─ segments
    for y in 0..rows {
        let mut x = 0u16;
        while x < cols {
            let cell = &buf[(x, y)];
            if cell.symbol() == "─" {
                let color = fg_hex(cell.fg);
                let start = x;
                while x < cols && buf[(x, y)].symbol() == "─" && fg_hex(buf[(x, y)].fg) == color {
                    x += 1;
                }
                let x1 = origin_x + start as f64 * CELL_W;
                let x2 = origin_x + x as f64 * CELL_W;
                let cy = origin_y + y as f64 * CELL_H + CELL_H / 2.0;
                let _ = writeln!(
                    lines_layer,
                    r#"    <line x1="{x1:.2}" y1="{cy:.2}" x2="{x2:.2}" y2="{cy:.2}" stroke="{color}" stroke-width="1.25"/>"#
                );
            } else {
                x += 1;
            }
        }
    }

    // Merge consecutive vertical │ segments
    for x in 0..cols {
        let mut y = 0u16;
        while y < rows {
            let cell = &buf[(x, y)];
            if cell.symbol() == "│" {
                let color = fg_hex(cell.fg);
                let start = y;
                while y < rows && buf[(x, y)].symbol() == "│" && fg_hex(buf[(x, y)].fg) == color {
                    y += 1;
                }
                let cx = origin_x + x as f64 * CELL_W + CELL_W / 2.0;
                let y1 = origin_y + start as f64 * CELL_H;
                let y2 = origin_y + y as f64 * CELL_H;
                let _ = writeln!(
                    lines_layer,
                    r#"    <line x1="{cx:.2}" y1="{y1:.2}" x2="{cx:.2}" y2="{y2:.2}" stroke="{color}" stroke-width="1.25"/>"#
                );
            } else {
                y += 1;
            }
        }
    }

    // Corners & tees
    for y in 0..rows {
        for x in 0..cols {
            let cell = &buf[(x, y)];
            let sym = cell.symbol();
            if sym == "─" || sym == "│" || !is_box_drawing(sym) {
                continue;
            }
            let color = fg_hex(cell.fg);
            let x0 = origin_x + x as f64 * CELL_W;
            let x1 = x0 + CELL_W;
            let cx = x0 + CELL_W / 2.0;
            let y0 = origin_y + y as f64 * CELL_H;
            let y1 = y0 + CELL_H;
            let cy = y0 + CELL_H / 2.0;
            let d = match sym {
                "┌" => format!(
                    "M {x1:.2} {cy:.2} L {:.2} {cy:.2} Q {cx:.2} {cy:.2} {cx:.2} {:.2} L {cx:.2} {y1:.2}",
                    cx + r,
                    cy + r
                ),
                "┐" => format!(
                    "M {x0:.2} {cy:.2} L {:.2} {cy:.2} Q {cx:.2} {cy:.2} {cx:.2} {:.2} L {cx:.2} {y1:.2}",
                    cx - r,
                    cy + r
                ),
                "└" => format!(
                    "M {cx:.2} {y0:.2} L {cx:.2} {:.2} Q {cx:.2} {cy:.2} {:.2} {cy:.2} L {x1:.2} {cy:.2}",
                    cy - r,
                    cx + r
                ),
                "┘" => format!(
                    "M {cx:.2} {y0:.2} L {cx:.2} {:.2} Q {cx:.2} {cy:.2} {:.2} {cy:.2} L {x0:.2} {cy:.2}",
                    cy - r,
                    cx - r
                ),
                "├" => format!("M {cx:.2} {y0:.2} L {cx:.2} {y1:.2} M {cx:.2} {cy:.2} L {x1:.2} {cy:.2}"),
                "┤" => format!("M {cx:.2} {y0:.2} L {cx:.2} {y1:.2} M {x0:.2} {cy:.2} L {cx:.2} {cy:.2}"),
                "┬" => format!("M {x0:.2} {cy:.2} L {x1:.2} {cy:.2} M {cx:.2} {cy:.2} L {cx:.2} {y1:.2}"),
                "┴" => format!("M {x0:.2} {cy:.2} L {x1:.2} {cy:.2} M {cx:.2} {y0:.2} L {cx:.2} {cy:.2}"),
                "┼" => format!("M {x0:.2} {cy:.2} L {x1:.2} {cy:.2} M {cx:.2} {y0:.2} L {cx:.2} {y1:.2}"),
                _ => continue,
            };
            let _ = writeln!(
                lines_layer,
                r#"    <path d="{d}" fill="none" stroke="{color}" stroke-width="1.25" stroke-linecap="round"/>"#
            );
        }
    }
    let _ = writeln!(svg, "  <g>\n{lines_layer}  </g>");

    // 3. Underlines (explicit crisp strokes matching ratatui Modifier::UNDERLINED)
    let mut underline_layer = String::new();
    for y in 0..rows {
        let mut x = 0u16;
        while x < cols {
            let cell = &buf[(x, y)];
            if cell.modifier.contains(Modifier::UNDERLINED) && cell.symbol() != " " {
                let color = fg_hex(cell.fg);
                let start = x;
                while x < cols && buf[(x, y)].modifier.contains(Modifier::UNDERLINED) {
                    let w = buf[(x, y)].symbol().width().max(1) as u16;
                    x = x.saturating_add(w);
                }
                // Trim trailing space inside underlined span
                let mut end = x;
                while end > start && buf[(end - 1, y)].symbol() == " " {
                    end -= 1;
                }
                if end > start {
                    let ux1 = origin_x + start as f64 * CELL_W;
                    let ux2 = origin_x + end as f64 * CELL_W;
                    let uy = origin_y + y as f64 * CELL_H + 17.6;
                    let _ = writeln!(
                        underline_layer,
                        r#"    <line x1="{ux1:.2}" y1="{uy:.2}" x2="{ux2:.2}" y2="{uy:.2}" stroke="{color}" stroke-width="1.6" stroke-linecap="round"/>"#
                    );
                }
            } else {
                let w = cell.symbol().width().max(1) as u16;
                x = x.saturating_add(w);
            }
        }
    }
    if !underline_layer.is_empty() {
        let _ = writeln!(svg, "  <g>\n{underline_layer}  </g>");
    }

    // 4. Grid-locked text layer
    let mut text_layer = String::new();
    for y in 0..rows {
        let baseline = origin_y + y as f64 * CELL_H + 14.5;
        let mut x = 0u16;
        while x < cols {
            let cell = &buf[(x, y)];
            let sym = cell.symbol();
            let w = sym.width().max(1) as u16;
            if sym == " " || sym.is_empty() || is_box_drawing(sym) {
                x = x.saturating_add(w);
                continue;
            }
            let color = fg_hex(cell.fg);
            let bold = cell.modifier.contains(Modifier::BOLD);
            let cls = if bold { "t b" } else { "t" };

            // Double-width (CJK / full-width punctuation): center strictly inside its 2-cell slot.
            if w == 2 {
                let cx = origin_x + (x as f64 + 1.0) * CELL_W;
                let _ = writeln!(
                    text_layer,
                    r#"    <text class="{cls}" x="{cx:.2}" y="{baseline:.2}" fill="{color}" text-anchor="middle">{}</text>"#,
                    escape_xml(sym)
                );
                x = x.saturating_add(2);
                continue;
            }

            // Single-width special symbols: center strictly inside their 1-cell slot.
            if is_centered_symbol(sym) || !sym.is_ascii() {
                let cx = origin_x + (x as f64 + 0.5) * CELL_W;
                let _ = writeln!(
                    text_layer,
                    r#"    <text class="{cls}" x="{cx:.2}" y="{baseline:.2}" fill="{color}" text-anchor="middle">{}</text>"#,
                    escape_xml(sym)
                );
                x = x.saturating_add(1);
                continue;
            }

            // Contiguous ASCII run (breaks on 2+ spaces, style change, or non-ASCII)
            let start_x = x;
            let mut run = String::new();
            while x < cols {
                let c = &buf[(x, y)];
                let s = c.symbol();
                if s.is_empty() || is_box_drawing(s) || s.width() != 1 || !s.is_ascii() {
                    break;
                }
                if fg_hex(c.fg) != color || c.modifier.contains(Modifier::BOLD) != bold {
                    break;
                }
                if s == " " {
                    // Break run before 2+ spaces or before end-of-line / non-ASCII / style change
                    let next_ok = x + 1 < cols && {
                        let nc = &buf[(x + 1, y)];
                        let ns = nc.symbol();
                        ns != " "
                            && !ns.is_empty()
                            && !is_box_drawing(ns)
                            && ns.width() == 1
                            && ns.is_ascii()
                            && fg_hex(nc.fg) == color
                            && nc.modifier.contains(Modifier::BOLD) == bold
                    };
                    if !next_ok {
                        break;
                    }
                }
                run.push_str(s);
                x += 1;
            }
            if !run.is_empty() {
                let tx = origin_x + start_x as f64 * CELL_W;
                let _ = writeln!(
                    text_layer,
                    r#"    <text class="{cls}" x="{tx:.2}" y="{baseline:.2}" fill="{color}" xml:space="preserve">{}</text>"#,
                    escape_xml(&run)
                );
            }
        }
    }
    let _ = writeln!(svg, "  <g>\n{text_layer}  </g>");
    let _ = writeln!(svg, "</svg>");
    svg
}

fn buffer_plain_text(buf: &Buffer) -> String {
    let mut out = String::new();
    for y in 0..buf.area.height {
        let mut x = 0;
        while x < buf.area.width {
            let sym = buf[(x, y)].symbol();
            out.push_str(sym);
            x += sym.width().max(1) as u16;
        }
        out.push('\n');
    }
    out
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn main() {
    let out_dir = repo_root().join("docs/screenshots");
    fs::create_dir_all(&out_dir).expect("create docs/screenshots");

    for locale in [Locale::ZhCn, Locale::ZhTw, Locale::En] {
        let mut app = build_app(locale);
        let backend = TestBackend::new(TERM_COLS, TERM_ROWS);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| {
                let _ = draw(frame, &mut app);
            })
            .expect("draw frame");

        let buf = terminal.backend().buffer();
        let svg = render_buffer_to_svg(buf, locale);
        let path = out_dir.join(format!("dshm-{}.svg", locale.code()));
        fs::write(&path, &svg).expect("write svg");

        println!("=== {} ({} bytes) ===", path.display(), svg.len());
        println!("{}", buffer_plain_text(buf));
    }
}
