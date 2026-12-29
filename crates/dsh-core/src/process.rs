use crate::i18n::t;
use crate::tf;
use crate::validation::redact;
use chrono::Local;
use serde::{de::DeserializeOwned, Serialize};
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub enum RunError {
    Timeout(String),
    Failed(String),
}

impl RunError {
    pub fn into_message(self) -> String {
        match self {
            RunError::Timeout(m) | RunError::Failed(m) => m,
        }
    }
}

pub fn expand_tilde(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if raw == "~" {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home);
        }
    } else if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    path.to_path_buf()
}

/// Mirror Python `Path(path).expanduser().resolve(strict=False)` so symlinks
/// are resolved along existing prefixes and dangling targets still normalize cleanly.
pub fn resolve_path(path: &Path) -> PathBuf {
    let expanded = expand_tilde(path);
    let abs = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(expanded)
    };

    let mut queue: VecDeque<PathBuf> = abs
        .components()
        .map(|c| PathBuf::from(c.as_os_str()))
        .collect();
    let mut resolved = PathBuf::new();
    let mut hops = 0usize;

    while let Some(part) = queue.pop_front() {
        let comp = part.components().next();
        match comp {
            Some(Component::RootDir) => {
                resolved = PathBuf::from("/");
            }
            Some(Component::CurDir) => {}
            Some(Component::ParentDir) => {
                resolved.pop();
            }
            Some(Component::Normal(seg)) => {
                let candidate = resolved.join(seg);
                if hops < 40 {
                    if let Ok(meta) = fs::symlink_metadata(&candidate) {
                        if meta.file_type().is_symlink() {
                            if let Ok(target) = fs::read_link(&candidate) {
                                hops += 1;
                                let mut replacement: VecDeque<PathBuf> = target
                                    .components()
                                    .map(|c| PathBuf::from(c.as_os_str()))
                                    .collect();
                                if target.is_absolute() {
                                    resolved = PathBuf::from("/");
                                    if matches!(
                                        replacement.front().and_then(|p| p.components().next()),
                                        Some(Component::RootDir)
                                    ) {
                                        replacement.pop_front();
                                    }
                                }
                                while let Some(r) = replacement.pop_back() {
                                    queue.push_front(r);
                                }
                                continue;
                            }
                        }
                    }
                }
                resolved = candidate;
            }
            _ => {}
        }
    }
    resolved
}

pub fn ensure_private_dir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|e| {
        tf!(
            "无法创建目录 {}：{e}",
            "無法建立目錄 {}：{e}",
            "Failed to create directory {}: {e}",
            path.display()
        )
    })?;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    Ok(())
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, String> {
    let raw = fs::read_to_string(path).map_err(|e| {
        tf!(
            "无法读取 {}：{e}",
            "無法讀取 {}：{e}",
            "Failed to read {}: {e}",
            path.display()
        )
    })?;
    serde_json::from_str(&raw).map_err(|e| {
        tf!(
            "JSON 格式错误 {}：{e}",
            "JSON 格式錯誤 {}：{e}",
            "Invalid JSON in {}: {e}",
            path.display()
        )
    })
}

pub fn read_json_or_default<T: DeserializeOwned + Default>(path: &Path) -> Result<T, String> {
    match fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).map_err(|e| {
            tf!(
                "JSON 格式错误 {}：{e}",
                "JSON 格式錯誤 {}：{e}",
                "Invalid JSON in {}: {e}",
                path.display()
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(tf!(
            "无法读取 {}：{e}",
            "無法讀取 {}：{e}",
            "Failed to read {}: {e}",
            path.display()
        )),
    }
}

pub fn atomic_json<T: Serialize>(path: &Path, data: &T) -> Result<(), String> {
    let parent = path.parent().ok_or_else(|| {
        tf!(
            "路径缺少父目录：{}",
            "路徑缺少父目錄：{}",
            "Path has no parent directory: {}",
            path.display()
        )
    })?;
    fs::create_dir_all(parent).map_err(|e| {
        tf!(
            "无法创建目录 {}：{e}",
            "無法建立目錄 {}：{e}",
            "Failed to create directory {}: {e}",
            parent.display()
        )
    })?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("tmp.json");
    let temp = parent.join(format!(".{name}.{}", uuid::Uuid::new_v4().simple()));
    let write_res = (|| -> Result<(), String> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|e| {
                tf!(
                    "无法创建临时文件 {}：{e}",
                    "無法建立暫存檔 {}：{e}",
                    "Failed to create temporary file {}: {e}",
                    temp.display()
                )
            })?;
        let mut payload = serde_json::to_string_pretty(data).map_err(|e| {
            tf!(
                "JSON 序列化失败：{e}",
                "JSON 序列化失敗：{e}",
                "Failed to serialize JSON: {e}"
            )
        })?;
        payload.push('\n');
        file.write_all(payload.as_bytes()).map_err(|e| {
            tf!(
                "写入失败 {}：{e}",
                "寫入失敗 {}：{e}",
                "Failed to write {}: {e}",
                temp.display()
            )
        })?;
        file.flush().map_err(|e| {
            tf!(
                "刷新失败 {}：{e}",
                "重新整理緩衝區失敗 {}：{e}",
                "Failed to flush {}: {e}",
                temp.display()
            )
        })?;
        drop(file);
        fs::rename(&temp, path).map_err(|e| {
            tf!(
                "原子替换失败 {}：{e}",
                "原子替換失敗 {}：{e}",
                "Failed to atomically replace {}: {e}",
                path.display()
            )
        })?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&temp);
    }
    write_res
}

pub struct FileLock {
    file: File,
}

impl FileLock {
    pub fn acquire(state_dir: &Path) -> Result<Self, String> {
        ensure_private_dir(state_dir)?;
        let lock_path = state_dir.join("maintenance.lock");
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .append(true)
            .open(&lock_path)
            .map_err(|e| {
                tf!(
                    "无法打开锁文件 {}：{e}",
                    "無法開啟鎖定檔 {}：{e}",
                    "Failed to open lock file {}: {e}",
                    lock_path.display()
                )
            })?;
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            let raw = err.raw_os_error();
            if raw == Some(libc::EWOULDBLOCK) || raw == Some(libc::EAGAIN) {
                return Err(t(
                    "另一个管理操作正在进行，请等待它完成。",
                    "另一個管理操作正在進行，請等待其完成。",
                    "Another management operation is already in progress; please wait for it to finish.",
                )
                .into());
            }
            return Err(tf!(
                "无法获取管理操作锁：{err}",
                "無法取得管理操作鎖定：{err}",
                "Failed to acquire management lock: {err}"
            ));
        }
        Ok(Self { file })
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

pub fn process_identity(pid: u32) -> Option<String> {
    let stat_path = PathBuf::from(format!("/proc/{pid}/stat"));
    if let Ok(text) = fs::read_to_string(&stat_path) {
        if let Some((_, rest)) = text.rsplit_once(')') {
            if let Some(ticks) = rest.split_whitespace().nth(19) {
                return Some(ticks.to_string());
            }
        }
    }
    let output = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "lstart="])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let trimmed = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

pub fn stop_process_group(pid: u32, is_alive: &dyn Fn() -> bool) -> Result<(), String> {
    let pid_t = pid as libc::pid_t;
    let pgid = unsafe { libc::getpgid(pid_t) };
    if pgid == -1 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            return Ok(());
        }
        return Err(tf!(
            "查询安全模式进程组失败：{err}",
            "查詢安全模式處理程序群組失敗：{err}",
            "Failed to query safe-mode process group: {err}"
        ));
    }
    if pgid != pid_t {
        return Err(t(
            "安全模式进程组已变化，拒绝停止未知进程。",
            "安全模式處理程序群組已變更，拒絕停止未知處理程序。",
            "Safe-mode process group changed; refusing to stop an unknown process.",
        )
        .into());
    }
    unsafe {
        libc::killpg(pid_t, libc::SIGTERM);
    }
    for _ in 0..50 {
        if !is_alive() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    if is_alive() {
        unsafe {
            libc::killpg(pid_t, libc::SIGKILL);
        }
    }
    Ok(())
}

pub trait CommandRunner: Send + Sync {
    fn run_capture(
        &self,
        cmd: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &HashMap<String, String>,
        timeout: Duration,
    ) -> Result<String, RunError>;

    fn run_streaming(
        &self,
        cmd: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &HashMap<String, String>,
        timeout: Duration,
        log_path: &Path,
    ) -> Result<(), RunError>;
}

pub struct RealCommandRunner;

fn last_chars(s: &str, max_chars: usize) -> String {
    let total = s.chars().count();
    if total <= max_chars {
        s.to_string()
    } else {
        s.chars().skip(total - max_chars).collect()
    }
}

fn configure_command(
    cmd: &str,
    args: &[String],
    cwd: Option<&Path>,
    env: &HashMap<String, String>,
) -> Command {
    let mut command = Command::new(cmd);
    command.args(args);
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    command.env_clear();
    command.envs(env);
    command.stdin(Stdio::null());
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command
}

fn make_cloexec_pipe() -> Result<(OwnedFd, OwnedFd), String> {
    let mut fds = [0 as libc::c_int; 2];
    let rc = unsafe { libc::pipe(fds.as_mut_ptr()) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        return Err(tf!(
            "创建管道失败：{err}",
            "建立管線失敗：{err}",
            "Failed to create pipe: {err}"
        ));
    }
    unsafe {
        libc::fcntl(fds[0], libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(fds[1], libc::F_SETFD, libc::FD_CLOEXEC);
        Ok((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])))
    }
}

fn wait_with_timeout(child: &mut Child, timeout: Duration) -> Result<Option<i32>, String> {
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.code()),
            Ok(None) => {
                if start.elapsed() >= timeout {
                    unsafe {
                        libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
                    }
                    let _ = child.wait();
                    return Err("timeout".into());
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                return Err(tf!(
                    "等待子进程失败：{e}",
                    "等待子處理程序失敗：{e}",
                    "Failed while waiting for child process: {e}"
                ));
            }
        }
    }
}

fn format_command_failed(code: Option<i32>) -> String {
    match code {
        Some(c) => tf!(
            "命令执行失败（退出码 {c}）",
            "命令執行失敗（結束代碼 {c}）",
            "Command failed (exit code {c})"
        ),
        None => t("命令执行失败", "命令執行失敗", "Command failed").into(),
    }
}

impl CommandRunner for RealCommandRunner {
    fn run_capture(
        &self,
        cmd: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &HashMap<String, String>,
        timeout: Duration,
    ) -> Result<String, RunError> {
        let mut command = configure_command(cmd, args, cwd, env);
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|e| {
            RunError::Failed(tf!(
                "无法启动 {cmd}：{e}",
                "無法啟動 {cmd}：{e}",
                "Failed to spawn {cmd}: {e}"
            ))
        })?;

        let mut stdout = child.stdout.take().expect("piped stdout");
        let mut stderr = child.stderr.take().expect("piped stderr");

        let out_thread = thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.read_to_end(&mut buf);
            buf
        });
        let err_thread = thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf);
            buf
        });

        let wait_res = wait_with_timeout(&mut child, timeout);
        let out_bytes = out_thread.join().unwrap_or_default();
        let err_bytes = err_thread.join().unwrap_or_default();

        match wait_res {
            Err(e) if e == "timeout" => Err(RunError::Timeout(
                t("命令执行超时。", "命令執行逾時。", "Command timed out.").into(),
            )),
            Err(e) => Err(RunError::Failed(e)),
            Ok(Some(0)) => Ok(String::from_utf8_lossy(&out_bytes).into_owned()),
            Ok(code) => {
                let err_str = String::from_utf8_lossy(&err_bytes);
                let out_str = String::from_utf8_lossy(&out_bytes);
                let detail = if !err_str.is_empty() {
                    last_chars(&err_str, 2000)
                } else if !out_str.is_empty() {
                    last_chars(&out_str, 2000)
                } else {
                    format_command_failed(code)
                };
                Err(RunError::Failed(redact(&detail)))
            }
        }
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
        if let Some(parent) = log_path.parent() {
            ensure_private_dir(parent).map_err(RunError::Failed)?;
        }
        let mut log_file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path)
            .map_err(|e| {
                RunError::Failed(tf!(
                    "无法写入日志 {}：{e}",
                    "無法寫入日誌 {}：{e}",
                    "Failed to open log file {}: {e}",
                    log_path.display()
                ))
            })?;
        let _ = fs::set_permissions(log_path, fs::Permissions::from_mode(0o600));

        let header = format!(
            "\n{} · {} {}\n",
            Local::now().format("%H:%M:%S"),
            cmd,
            args.join(" ")
        );
        log_file
            .write_all(header.as_bytes())
            .and_then(|_| log_file.flush())
            .map_err(|e| {
                RunError::Failed(tf!(
                    "写入日志失败：{e}",
                    "寫入日誌失敗：{e}",
                    "Failed to write log: {e}"
                ))
            })?;
        let start_offset = log_file.metadata().map(|m| m.len()).unwrap_or(0);

        let (read_fd, write_fd) = make_cloexec_pipe().map_err(RunError::Failed)?;
        let write_err = write_fd.try_clone().map_err(|e| {
            RunError::Failed(tf!(
                "复制输出管道失败：{e}",
                "複製輸出管線失敗：{e}",
                "Failed to duplicate output pipe: {e}"
            ))
        })?;

        let mut command = configure_command(cmd, args, cwd, env);
        command
            .stdout(Stdio::from(write_fd))
            .stderr(Stdio::from(write_err));

        let mut child = command.spawn().map_err(|e| {
            RunError::Failed(tf!(
                "无法启动 {cmd}：{e}",
                "無法啟動 {cmd}：{e}",
                "Failed to spawn {cmd}: {e}"
            ))
        })?;
        drop(command);

        let mut pipe_reader = File::from(read_fd);
        let reader = thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            loop {
                match pipe_reader.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let _ = log_file.write_all(&chunk[..n]);
                        let _ = log_file.flush();
                    }
                }
            }
        });

        let wait_res = wait_with_timeout(&mut child, timeout);
        let _ = reader.join();

        match wait_res {
            Err(e) if e == "timeout" => Err(RunError::Timeout(
                t(
                    "管理操作超时，已停止此次操作的子进程；可查看日志后重试。",
                    "管理操作逾時，已停止本次操作的子處理程序；可檢視日誌後重試。",
                    "Management operation timed out and its child process was stopped; check the logs and retry.",
                )
                .into(),
            )),
            Err(e) => Err(RunError::Failed(e)),
            Ok(Some(0)) => Ok(()),
            Ok(code) => {
                let mut reader = File::open(log_path).map_err(|e| {
                    RunError::Failed(tf!(
                        "读取失败日志出错：{e}",
                        "讀取失敗日誌發生錯誤：{e}",
                        "Failed to read failure log: {e}"
                    ))
                })?;
                let file_len = reader.metadata().map(|m| m.len()).unwrap_or(0);
                let tail_start = start_offset.max(file_len.saturating_sub(12000));
                let _ = reader.seek(SeekFrom::Start(tail_start));
                let mut buf = Vec::new();
                let _ = reader.read_to_end(&mut buf);
                let decoded = String::from_utf8_lossy(&buf);
                let tail = last_chars(&decoded, 3000);
                let trimmed = tail.trim();
                let msg = if trimmed.is_empty() {
                    format_command_failed(code)
                } else {
                    redact(trimmed)
                };
                Err(RunError::Failed(msg))
            }
        }
    }
}

pub fn spawn_detached(
    cmd: &str,
    args: &[String],
    cwd: Option<&Path>,
    env: &HashMap<String, String>,
    log_path: &Path,
) -> Result<Child, String> {
    if let Some(parent) = log_path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            tf!(
                "无法创建日志目录：{e}",
                "無法建立日誌目錄：{e}",
                "Failed to create log directory: {e}"
            )
        })?;
    }
    let out = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(log_path)
        .map_err(|e| {
            tf!(
                "无法创建日志文件 {}：{e}",
                "無法建立日誌檔 {}：{e}",
                "Failed to create log file {}: {e}",
                log_path.display()
            )
        })?;
    let _ = fs::set_permissions(log_path, fs::Permissions::from_mode(0o600));
    let err = out.try_clone().map_err(|e| {
        tf!(
            "复制日志文件描述符失败：{e}",
            "複製日誌檔案描述元失敗：{e}",
            "Failed to duplicate log file descriptor: {e}"
        )
    })?;

    let mut command = configure_command(cmd, args, cwd, env);
    command.stdout(Stdio::from(out)).stderr(Stdio::from(err));
    command.spawn().map_err(|e| {
        tf!(
            "无法启动进程 {cmd}：{e}",
            "無法啟動處理程序 {cmd}：{e}",
            "Failed to start process {cmd}: {e}"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_path_handles_missing_and_symlinks() {
        let dir = std::env::temp_dir().join(format!("dsh-resolve-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(dir.join("real/sub")).unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
        let resolved = resolve_path(&dir.join("link/sub/../future/file.json"));
        let canonical_real = fs::canonicalize(dir.join("real")).unwrap();
        assert_eq!(resolved, canonical_real.join("future/file.json"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn command_failure_does_not_include_previous_log_errors() {
        let dir = std::env::temp_dir().join(format!("dsh-runner-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let log = dir.join("maintenance.log");
        fs::write(&log, "Old command: npm error ETARGET\n").unwrap();
        let runner = RealCommandRunner;
        let env: HashMap<String, String> = std::env::vars().collect();

        let err = runner
            .run_streaming(
                "sh",
                &["-c".into(), "echo 'new failure token=secret'; exit 1".into()],
                None,
                &env,
                Duration::from_secs(10),
                &log,
            )
            .unwrap_err()
            .into_message();
        assert!(err.contains("new failure token=[REDACTED]"), "got: {err}");
        assert!(!err.contains("ETARGET"));
        assert!(!err.contains("secret"));

        let err2 = runner
            .run_streaming(
                "sh",
                &["-c".into(), "exit 7".into()],
                None,
                &env,
                Duration::from_secs(10),
                &log,
            )
            .unwrap_err()
            .into_message();
        assert!(err2.contains("退出码 7"), "got: {err2}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_times_out_when_child_is_hung() {
        let dir = std::env::temp_dir().join(format!("dsh-timeout-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let log = dir.join("maintenance.log");
        let runner = RealCommandRunner;
        let env: HashMap<String, String> = std::env::vars().collect();
        let start = Instant::now();
        let err = runner
            .run_streaming(
                "sh",
                &["-c".into(), "sleep 10".into()],
                None,
                &env,
                Duration::from_secs(1),
                &log,
            )
            .unwrap_err()
            .into_message();
        assert!(err.contains("管理操作超时"), "got: {err}");
        assert!(start.elapsed() < Duration::from_secs(5));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn capture_passes_devnull_stdin() {
        let runner = RealCommandRunner;
        let env: HashMap<String, String> = std::env::vars().collect();
        let out = runner
            .run_capture(
                "sh",
                &["-c".into(), "printf 'in=%s' \"$(cat)\"".into()],
                None,
                &env,
                Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(out, "in=");
    }

    #[test]
    fn file_lock_blocks_concurrent_acquisition() {
        let dir = std::env::temp_dir().join(format!("dsh-lock-test-{}", uuid::Uuid::new_v4()));
        let _lock = FileLock::acquire(&dir).unwrap();
        let err = FileLock::acquire(&dir).err().unwrap();
        assert!(err.contains("另一个"), "got: {err}");
        drop(_lock);
        assert!(FileLock::acquire(&dir).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }
}
