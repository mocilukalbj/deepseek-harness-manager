use crossterm::event::{
    self, Event, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::{execute, Command};
use dsh_core::{find_project_root, load_config, Config, RealMaintenance, Response};
use dsh_manager::app::{App, HitMap, PendingWork, WorkEvent, WorkKind};
use dsh_manager::ui::draw;
use dsh_manager::webview::{
    apply_window_side_effects, ProcessWebViewController, WebViewController, WebViewMode,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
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

struct CliArgs {
    startup_mode: Option<String>,
    config_path: Option<PathBuf>,
    webview_exe: Option<PathBuf>,
    show_help: bool,
    show_version: bool,
}

fn parse_args() -> Result<CliArgs, String> {
    let mut args = std::env::args().skip(1);
    let mut cli = CliArgs {
        startup_mode: None,
        config_path: None,
        webview_exe: None,
        show_help: false,
        show_version: false,
    };

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => cli.show_help = true,
            "-V" | "--version" => cli.show_version = true,
            "--normal" => cli.startup_mode = Some("normal".into()),
            "--safe" => cli.startup_mode = Some("safe".into()),
            "--manage" => cli.startup_mode = Some("manage".into()),
            "--config" => {
                let path = args.next().ok_or("缺少 --config 文件路径。")?;
                cli.config_path = Some(PathBuf::from(path));
            }
            "--webview-exe" => {
                let path = args.next().ok_or("缺少 --webview-exe 文件路径。")?;
                cli.webview_exe = Some(PathBuf::from(path));
            }
            other => return Err(format!("未知参数：{other}（使用 --help 查看帮助）")),
        }
    }
    Ok(cli)
}

fn print_help() {
    println!(
        "dshm {} - DeepSeek Harness 原生终端管理界面\n\n\
用法:\n  dshm [选项]\n\n\
选项:\n  --manage               仅打开管理界面（默认）\n  --normal               打开管理界面并连接普通模式 WebUI\n  --safe                 打开管理界面并启动安全模式 WebUI\n  --config <路径>        指定 backend.json 配置文件\n  --webview-exe <路径>   指定 dsh-webview(.exe) 窗口程序路径\n  -h, --help             显示此帮助信息\n  -V, --version          显示版本号",
        env!("CARGO_PKG_VERSION")
    );
}

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        execute!(io::stdout(), EnterAlternateScreen, EnableClickScrollMouse)?;
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, DisableClickScrollMouse);
    }
}

fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, DisableClickScrollMouse);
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
    let _guard = TerminalGuard::enter().map_err(|e| format!("初始化终端界面失败：{e}"))?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend).map_err(|e| format!("创建 TUI 渲染器失败：{e}"))?;
    let mut webview =
        ProcessWebViewController::new(cli.webview_exe, config.webview_exe, project_root);

    let (tx, rx) = mpsc::channel::<WorkEvent>();
    let mut app = App::new(cli.startup_mode);
    if let Some(work) = app.request_initial_refresh() {
        spawn_work(maintenance.clone(), tx.clone(), vec![work]);
    }

    let mut last_busy_refresh = Instant::now();
    let mut last_hit_map = HitMap::default();

    while !app.should_quit {
        terminal
            .draw(|frame| {
                last_hit_map = draw(frame, &mut app);
            })
            .map_err(|e| format!("绘制界面失败：{e}"))?;

        while let Ok(mut ev) = rx.try_recv() {
            if let WorkEvent::Completed {
                kind: WorkKind::Mutation(ref req),
                ref mut result,
            } = ev
            {
                if let Ok(ref resp) = result {
                    match resp {
                        Response::Open(open) => {
                            let (mode, port) = if open.mode == "safe" {
                                (WebViewMode::Safe, maintenance.safe_port)
                            } else {
                                (WebViewMode::Normal, maintenance.port)
                            };
                            if let Err(err) = webview.open(mode, &open.url, &open.version, port) {
                                *result = Err(err);
                            }
                        }
                        _ => apply_window_side_effects(req, &mut webview),
                    }
                }
            }
            let follow_up = app.handle_work_event(ev);
            if !follow_up.is_empty() {
                spawn_work(maintenance.clone(), tx.clone(), follow_up);
            }
        }

        if app.busy && last_busy_refresh.elapsed() >= Duration::from_millis(2500) {
            last_busy_refresh = Instant::now();
            if let Some(work) = app.request_refresh(true) {
                spawn_work(maintenance.clone(), tx.clone(), vec![work]);
            }
        }

        if event::poll(Duration::from_millis(100)).map_err(|e| e.to_string())? {
            match event::read().map_err(|e| e.to_string())? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    let was_busy = app.busy;
                    let work = app.handle_key(key.code, key.modifiers);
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
    let cli = match parse_args() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    if cli.show_help {
        print_help();
        return;
    }
    if cli.show_version {
        println!("dshm {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    let project_root = find_project_root();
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
