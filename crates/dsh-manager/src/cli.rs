//! dshm 命令行参数解析。
//!
//! 启动模式（互斥）：`--manage`（默认）、`--web` / `--normal`、`--tui`、
//! `--safe`、`--safe-tui`。打开策略 `--open-mode browser|webview|auto`
//! 与启动模式正交，默认 `browser`（无需 Tauri / WebView 即可使用）。

use crate::frontend::OpenMode;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliArgs {
    /// manage / normal / safe / tui / safe-tui
    pub startup_mode: Option<String>,
    pub open_mode: OpenMode,
    /// True only when `--open-mode` was given explicitly, so backend.json
    /// `web_open_mode` can fill in when the CLI is silent.
    pub open_mode_explicit: bool,
    pub config_path: Option<PathBuf>,
    pub webview_exe: Option<PathBuf>,
    pub show_help: bool,
    pub show_version: bool,
}

impl Default for CliArgs {
    fn default() -> Self {
        Self {
            startup_mode: None,
            open_mode: OpenMode::Browser,
            open_mode_explicit: false,
            config_path: None,
            webview_exe: None,
            show_help: false,
            show_version: false,
        }
    }
}

/// Resolve the effective open mode: explicit CLI `--open-mode` wins,
/// then backend.json `web_open_mode`, then the `browser` default.
pub fn resolve_open_mode(cli: &CliArgs, config_web_open_mode: Option<&str>) -> Result<OpenMode, String> {
    if cli.open_mode_explicit {
        return Ok(cli.open_mode);
    }
    match config_web_open_mode.map(str::trim).filter(|s| !s.is_empty()) {
        Some(value) => OpenMode::parse(value)
            .map_err(|e| format!("backend.json 的 web_open_mode 无效：{e}")),
        None => Ok(OpenMode::Browser),
    }
}

pub fn parse_args_from<I: IntoIterator<Item = String>>(args: I) -> Result<CliArgs, String> {
    let mut args = args.into_iter();
    let mut cli = CliArgs::default();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => cli.show_help = true,
            "-V" | "--version" => cli.show_version = true,
            "--manage" => set_mode(&mut cli, "manage")?,
            "--web" | "--normal" => set_mode(&mut cli, "normal")?,
            "--safe" => set_mode(&mut cli, "safe")?,
            "--tui" => set_mode(&mut cli, "tui")?,
            "--safe-tui" => set_mode(&mut cli, "safe-tui")?,
            "--open-mode" => {
                let value = args.next().ok_or("缺少 --open-mode 取值（browser|webview|auto）。")?;
                cli.open_mode = OpenMode::parse(&value)?;
                cli.open_mode_explicit = true;
            }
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

fn set_mode(cli: &mut CliArgs, mode: &str) -> Result<(), String> {
    if let Some(prev) = &cli.startup_mode {
        if prev != mode {
            return Err(format!(
                "启动模式只能选择一种：已指定 --{prev}，不能再指定 --{mode}。"
            ));
        }
    }
    cli.startup_mode = Some(mode.to_string());
    Ok(())
}

pub fn parse_args() -> Result<CliArgs, String> {
    parse_args_from(std::env::args().skip(1))
}

pub fn help_text() -> String {
    format!(
        "dshm {} - DeepSeek Harness 纯 Rust 终端管理界面（Web + TUI 组合前端）\n\n\
用法:\n  dshm [选项]\n\n\
启动模式（互斥，默认 --manage）:\n  --manage               仅打开管理界面\n  --web, --normal        打开管理界面并连接普通模式 WebUI\n  --safe                 打开管理界面并启动安全模式 WebUI\n  --tui                  打开管理界面并前台交接启动 dsh-tui\n  --safe-tui             打开管理界面并前台交接启动 dsh-tui 安全模式\n\n\
前端打开策略:\n  --open-mode <模式>     browser（默认，系统浏览器）| webview（dsh-webview 窗口）| auto（有窗口程序用窗口，否则回退浏览器）\n\n\
其他选项:\n  --config <路径>        指定 backend.json 配置文件\n  --webview-exe <路径>   指定 dsh-webview(.exe) 窗口程序路径\n  -h, --help             显示此帮助信息\n  -V, --version          显示版本号\n\n\
安全模式 Web 使用隔离 DSH_HOME；browser 打开安全模式时自动把 127.0.0.1 改写为 localhost 以隔离浏览器 Cookie。",
        env!("CARGO_PKG_VERSION")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<CliArgs, String> {
        parse_args_from(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn defaults_to_manage_and_browser() {
        let cli = parse(&[]).unwrap();
        assert_eq!(cli.startup_mode, None);
        assert_eq!(cli.open_mode, OpenMode::Browser);
    }

    #[test]
    fn web_is_alias_of_normal_and_modes_are_exclusive() {
        assert_eq!(parse(&["--web"]).unwrap().startup_mode.as_deref(), Some("normal"));
        assert_eq!(parse(&["--normal"]).unwrap().startup_mode.as_deref(), Some("normal"));
        assert_eq!(parse(&["--tui"]).unwrap().startup_mode.as_deref(), Some("tui"));
        assert_eq!(parse(&["--safe-tui"]).unwrap().startup_mode.as_deref(), Some("safe-tui"));
        assert_eq!(parse(&["--manage"]).unwrap().startup_mode.as_deref(), Some("manage"));
        // 重复同一模式允许，冲突模式拒绝。
        assert!(parse(&["--web", "--normal"]).is_ok());
        assert!(parse(&["--safe", "--tui"]).is_err());
        assert!(parse(&["--manage", "--safe-tui"]).is_err());
    }

    #[test]
    fn open_mode_is_orthogonal_and_validated() {
        let cli = parse(&["--safe", "--open-mode", "auto"]).unwrap();
        assert_eq!(cli.startup_mode.as_deref(), Some("safe"));
        assert_eq!(cli.open_mode, OpenMode::Auto);
        assert_eq!(parse(&["--open-mode", "webview"]).unwrap().open_mode, OpenMode::WebView);
        assert!(parse(&["--open-mode", "tauri"]).is_err());
        assert!(parse(&["--open-mode"]).is_err());
    }

    #[test]
    fn open_mode_resolution_cli_over_config_over_default() {
        // Neither CLI nor config: browser default.
        let cli = parse(&[]).unwrap();
        assert!(!cli.open_mode_explicit);
        assert_eq!(resolve_open_mode(&cli, None).unwrap(), OpenMode::Browser);
        assert_eq!(resolve_open_mode(&cli, Some("")).unwrap(), OpenMode::Browser);
        assert_eq!(resolve_open_mode(&cli, Some("  ")).unwrap(), OpenMode::Browser);
        // Config fills in when CLI is silent.
        assert_eq!(
            resolve_open_mode(&cli, Some("webview")).unwrap(),
            OpenMode::WebView
        );
        assert_eq!(
            resolve_open_mode(&cli, Some("AUTO")).unwrap(),
            OpenMode::Auto
        );
        // Explicit CLI wins over config.
        let cli = parse(&["--open-mode", "webview"]).unwrap();
        assert!(cli.open_mode_explicit);
        assert_eq!(
            resolve_open_mode(&cli, Some("browser")).unwrap(),
            OpenMode::WebView
        );
        // Invalid config value is an error, not a silent default.
        let cli = parse(&[]).unwrap();
        assert!(resolve_open_mode(&cli, Some("tauri")).is_err());
    }

    #[test]
    fn config_and_webview_exe_take_values() {
        let cli = parse(&["--config", "/tmp/backend.json", "--webview-exe", "/tmp/wv.exe"]).unwrap();
        assert_eq!(cli.config_path, Some(PathBuf::from("/tmp/backend.json")));
        assert_eq!(cli.webview_exe, Some(PathBuf::from("/tmp/wv.exe")));
        assert!(parse(&["--config"]).is_err());
        assert!(parse(&["--webview-exe"]).is_err());
    }

    #[test]
    fn unknown_args_and_help_version() {
        assert!(parse(&["--bogus"]).is_err());
        assert!(parse(&["-h"]).unwrap().show_help);
        assert!(parse(&["-V"]).unwrap().show_version);
        assert!(help_text().contains("--safe-tui"));
        assert!(help_text().contains("--open-mode"));
    }
}
