//! dshm — DeepSeek Harness 纯 Rust 终端管理界面（Web + TUI 组合前端）。
//!
//! 运行循环负责：渲染 / 输入、维护工作线程分发、Web 前端打开策略
//! （browser / webview / auto），以及 `Response::TuiLaunch(plan)` 的
//! TTY 前台交接：完整恢复终端 → 继承 stdio 前台运行 dsh-tui → 重新进入
//! dshm 终端状态 + terminal.clear() + 一次静默刷新 + 状态栏反馈退出码。

use crossterm::event::{
    self, Event, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::{execute, Command};
use dsh_core::{
    current_locale, find_project_root, load_config, resolve_locale, set_global_locale, tf,
    ActionMessage, Config, LocaleEnv, RealMaintenance, Response,
};
use dsh_manager::app::{App, HitMap, PendingWork, WorkEvent, WorkKind};
use dsh_manager::cli::{
    help_text, parse_args_from, prescan_lang_and_config, resolve_open_mode, CliArgs,
};
use dsh_manager::frontend::{run_tui_foreground, spec_from_plan, FrontendController};
use dsh_manager::ui::draw;
use dsh_manager::webview::{apply_window_side_effects, WebViewMode};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use std::cell::Cell;
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

/// Enable only standard click/wheel tracking + SGR encoding (?1000h ?1006h),
/// leaving drag selection, motion flood (?1002h/?1003h), and right-click
/// context menus cleanly to outer multiplexers like `herdr`.
struct EnableClickScrollMouse;

impl Command for EnableClickScrollMouse {
    fn write_ansi(&self, f: &mut impl fmt::Write) -> fmt::Result {
        f.write_str("\x1b[?1000h\x1b[?1006h")
    }

    #[cfg(windows)]
    fn execute_winapi(&self) -> io::Result<()> {
        Ok(())
    }
}

struct DisableClickScrollMouse;

impl Command for DisableClickScrollMouse {
    fn write_ansi(&self, f: &mut impl fmt::Write) -> fmt::Result {
        f.write_str("\x1b[?1006l\x1b[?1000l")
    }

    #[cfg(windows)]
    fn execute_winapi(&self) -> io::Result<()> {
        Ok(())
    }
}

/// 终端状态守卫：进入 /  suspend（交接给 dsh-tui）/ resume / Drop 兜底。
/// 使用 Cell 以便交接闭包共享借用；所有恢复动作幂等。
struct TerminalGuard {
    active: Cell<bool>,
}

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        execute!(io::stdout(), EnterAlternateScreen, EnableClickScrollMouse)?;
        Ok(Self {
            active: Cell::new(true),
        })
    }

    /// 完整恢复终端：关闭鼠标上报 → 离开 alternate screen → 关闭 raw mode。
    /// 两步都尝试执行；只有都成功才标记为不活跃，否则 Drop 会重试恢复，
    /// 不会出现标记已恢复但终端仍处于 raw mode 的状态。
    fn suspend(&self) -> io::Result<()> {
        if !self.active.get() {
            return Ok(());
        }
        let screen = execute!(io::stdout(), DisableClickScrollMouse, LeaveAlternateScreen);
        let raw = disable_raw_mode();
        if screen.is_ok() && raw.is_ok() {
            self.active.set(false);
        }
        screen.and(raw)
    }

    /// 重新进入 dshm 终端状态。
    /// raw mode 一旦启用就标记为活跃，保证失败路径下 Drop 能关掉它。
    fn resume(&self) -> io::Result<()> {
        if self.active.get() {
            return Ok(());
        }
        let raw = enable_raw_mode();
        let screen = execute!(io::stdout(), EnterAlternateScreen, EnableClickScrollMouse);
        if raw.is_ok() {
            self.active.set(true);
        }
        raw.and(screen)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if self.active.get() {
            let _ = execute!(io::stdout(), DisableClickScrollMouse, LeaveAlternateScreen);
            let _ = disable_raw_mode();
        }
    }
}

fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // 幂等恢复：即使交接期间 panic 也保证终端可用。
        let _ = execute!(io::stdout(), DisableClickScrollMouse, LeaveAlternateScreen);
        let _ = disable_raw_mode();
        prev(info);
    }));
}

fn spawn_work(
    maintenance: Arc<RealMaintenance>,
    tx: mpsc::Sender<WorkEvent>,
    items: Vec<PendingWork>,
) {
    for item in items {
        let maint = maintenance.clone();
        let tx = tx.clone();
        thread::spawn(move || {
            let result = maint.dispatch(item.request);
            let _ = tx.send(WorkEvent::Completed {
                kind: item.kind,
                result,
            });
        });
    }
}

fn run_app(
    maintenance: Arc<RealMaintenance>,
    config: Config,
    project_root: PathBuf,
    cli: CliArgs,
) -> Result<(), String> {
    install_panic_hook();
    let guard = TerminalGuard::enter().map_err(|e| {
        tf!(
            "初始化终端界面失败：{e}",
            "初始化終端介面失敗：{e}",
            "Failed to initialize terminal UI: {e}"
        )
    })?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend).map_err(|e| {
        tf!(
            "创建 TUI 渲染器失败：{e}",
            "建立 TUI 轉譯器失敗：{e}",
            "Failed to create TUI renderer: {e}"
        )
    })?;
    let mut frontend = FrontendController::new(
        cli.open_mode,
        cli.webview_exe,
        config.webview_exe,
        project_root,
    );

    let (tx, rx) = mpsc::channel::<WorkEvent>();
    let mut app = App::new(cli.startup_mode);
    app.open_mode = cli.open_mode;
    let initial = app.request_initial_refresh();
    if !initial.is_empty() {
        spawn_work(maintenance.clone(), tx.clone(), initial);
    }

    let mut last_busy_refresh = Instant::now();
    let mut last_hit_map = HitMap::default();

    while !app.should_quit {
        terminal
            .draw(|frame| {
                last_hit_map = draw(frame, &mut app);
            })
            .map_err(|e| {
                tf!(
                    "绘制界面失败：{e}",
                    "繪製介面失敗：{e}",
                    "Failed to draw interface: {e}"
                )
            })?;

        while let Ok(ev) = rx.try_recv() {
            let mut replacement: Option<WorkEvent> = None;
            if let WorkEvent::Completed {
                kind: WorkKind::Mutation(ref req),
                ref result,
            } = ev
            {
                if let Ok(resp) = result {
                    match resp {
                        Response::Open(open) => {
                            let (mode, port) = if open.mode == "safe" {
                                (WebViewMode::Safe, maintenance.safe_port)
                            } else {
                                (WebViewMode::Normal, maintenance.port)
                            };
                            frontend.open_mode = app.open_mode;
                            let opened = frontend.open(
                                mode,
                                &open.url,
                                &open.version,
                                port,
                            );
                            let result = match opened {
                                Ok(message) => Ok(Response::Message(ActionMessage { message })),
                                Err(err) => Err(err),
                            };
                            replacement = Some(WorkEvent::Completed {
                                kind: WorkKind::Mutation(req.clone()),
                                result,
                            });
                        }
                        Response::TuiLaunch(plan) => {
                            // TTY 前台交接：恢复终端 → 继承 stdio 运行 → 重新进入。
                            let spec = spec_from_plan(plan);
                            let safe = plan.safe;
                            let outcome = run_tui_foreground(
                                &spec,
                                || guard.suspend(),
                                || guard.resume(),
                            );
                            let _ = terminal.clear();
                            let (code, error) = match outcome {
                                Ok(code) => (code, None),
                                Err(err) => (None, Some(err)),
                            };
                            replacement = Some(WorkEvent::TuiExited { safe, code, error });
                        }
                        _ => apply_window_side_effects(req, frontend.webview_mut()),
                    }
                }
            }
            let follow_up = app.handle_work_event(replacement.unwrap_or(ev));
            if !follow_up.is_empty() {
                spawn_work(maintenance.clone(), tx.clone(), follow_up);
            }
        }

        if app.busy && last_busy_refresh.elapsed() >= Duration::from_millis(2500) {
            last_busy_refresh = Instant::now();
            let work = app.request_refresh(true);
            if !work.is_empty() {
                spawn_work(maintenance.clone(), tx.clone(), work);
            }
        }

        if event::poll(Duration::from_millis(100)).map_err(|e| e.to_string())? {
            match event::read().map_err(|e| e.to_string())? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    let was_busy = app.busy;
                    let work = app.handle_key(key.code, key.modifiers);
                    if app.locale != current_locale() {
                        set_global_locale(app.locale);
                    }
                    if !was_busy && app.busy {
                        last_busy_refresh = Instant::now();
                    }
                    if !work.is_empty() {
                        spawn_work(maintenance.clone(), tx.clone(), work);
                    }
                }
                Event::Mouse(mouse) => {
                    // Leave Ctrl/Alt-modified clicks (e.g. Herdr Ctrl+Click links),
                    // right-click menus, and drag selection untouched.
                    if mouse.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
                        continue;
                    }
                    let was_busy = app.busy;
                    let work = match mouse.kind {
                        MouseEventKind::Down(MouseButton::Left) => {
                            app.handle_mouse_click(mouse.column, mouse.row, &last_hit_map)
                        }
                        MouseEventKind::ScrollUp => {
                            app.handle_mouse_scroll(mouse.column, mouse.row, -1, &last_hit_map)
                        }
                        MouseEventKind::ScrollDown => {
                            app.handle_mouse_scroll(mouse.column, mouse.row, 1, &last_hit_map)
                        }
                        _ => Vec::new(),
                    };
                    if app.locale != current_locale() {
                        set_global_locale(app.locale);
                    }
                    if !was_busy && app.busy {
                        last_busy_refresh = Instant::now();
                    }
                    if !work.is_empty() {
                        spawn_work(maintenance.clone(), tx.clone(), work);
                    }
                }
                _ => {}
            }
        }
    }

    Ok(())
}

fn main() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let locale_env = LocaleEnv::from_process();
    let project_root = find_project_root();

    // Pre-initialize locale from `--lang` > `DSHM_LANG` > best-effort `backend.json` > OS env
    // so `--help` and early argument/config errors are localized immediately.
    let (pre_lang, pre_config) = prescan_lang_and_config(raw_args.iter().cloned());
    let early_config_lang = pre_config
        .unwrap_or_else(|| project_root.join("backend.json"))
        .pipe_load_lang();
    if let Ok(loc) = resolve_locale(
        pre_lang.as_deref(),
        early_config_lang.as_deref(),
        &locale_env,
    ) {
        set_global_locale(loc);
    } else {
        set_global_locale(dsh_core::detect_system_locale(&locale_env));
    }

    let mut cli = match parse_args_from(raw_args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    if cli.show_help {
        println!("{}", help_text());
        return;
    }
    if cli.show_version {
        println!("dshm {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    let config_path = cli
        .config_path
        .clone()
        .unwrap_or_else(|| project_root.join("backend.json"));
    let config = match load_config(&config_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    // Finalize locale with authoritative CLI `--lang` > `DSHM_LANG` > `backend.json.lang` > OS env.
    match resolve_locale(cli.lang.as_deref(), config.lang.as_deref(), &locale_env) {
        Ok(loc) => set_global_locale(loc),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
    // CLI --open-mode > backend.json web_open_mode > browser default.
    cli.open_mode = match resolve_open_mode(&cli, config.web_open_mode.as_deref()) {
        Ok(mode) => mode,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let maintenance = match RealMaintenance::new(config.clone()) {
        Ok(m) => Arc::new(m),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    if let Err(e) = run_app(maintenance, config, project_root, cli) {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

trait BestEffortLang {
    fn pipe_load_lang(&self) -> Option<String>;
}

impl BestEffortLang for PathBuf {
    fn pipe_load_lang(&self) -> Option<String> {
        let bytes = std::fs::read(self).ok()?;
        let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        v.get("lang").and_then(|x| x.as_str()).map(str::to_string)
    }
}
