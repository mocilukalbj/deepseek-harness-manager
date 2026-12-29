use crate::i18n::t;
use crate::process::{resolve_path, CommandRunner, RealCommandRunner};
use crate::tf;
use crate::validation::{systemd_unit_name, validate_backend_url};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};
use url::Url;

const MAX_LOG_TAIL_BYTES: usize = 131_072;
const MAX_AUTH_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveResult {
    pub url: String,
    pub started: bool,
}

fn url_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"http://[^\s\x1b<>]+").expect("valid url regex"))
}

pub fn read_log(path: &Path) -> String {
    let Ok(mut file) = File::open(path) else {
        return String::new();
    };
    let Ok(len) = file.seek(SeekFrom::End(0)) else {
        return String::new();
    };
    let offset = len.saturating_sub(MAX_LOG_TAIL_BYTES as u64);
    if file.seek(SeekFrom::Start(offset)).is_err() {
        return String::new();
    }
    let mut buf = Vec::new();
    if file.read_to_end(&mut buf).is_err() {
        return String::new();
    }
    String::from_utf8_lossy(&buf).into_owned()
}

pub fn candidate_urls(log: &str, port: u16) -> Vec<String> {
    let matches: Vec<&str> = url_regex().find_iter(log).map(|m| m.as_str()).collect();
    let mut result = Vec::new();
    for raw in matches.into_iter().rev() {
        let Ok(url) = Url::parse(raw) else {
            continue;
        };
        let has_token = url
            .query_pairs()
            .any(|(key, value)| key == "token" && !value.is_empty());
        if !matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
            || url.port() != Some(port)
            || !url.username().is_empty()
            || url.password().is_some()
            || url.path() != "/"
            || !has_token
        {
            continue;
        }
        if !result.iter().any(|existing| existing == raw) {
            result.push(raw.to_string());
        }
    }
    result
}

pub fn listening(port: u16) -> bool {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok()
}

pub fn port_occupied_for_resolve(port: u16) -> bool {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    TcpStream::connect_timeout(&addr, Duration::from_secs(2)).is_ok()
}

fn connect_loopback(host: &str, port: u16, timeout: Duration) -> Result<TcpStream, String> {
    let mut addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| {
            tf!(
                "无法解析后端地址：{e}",
                "無法解析後端位址：{e}",
                "Failed to resolve backend address: {e}"
            )
        })?
        .collect();
    // Prefer IPv4 loopback first when resolving localhost so IPv4-only listeners connect immediately.
    addrs.sort_by_key(|a| if a.is_ipv4() { 0 } else { 1 });
    let mut last_err = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => {
                let _ = stream.set_read_timeout(Some(timeout));
                let _ = stream.set_write_timeout(Some(timeout));
                return Ok(stream);
            }
            Err(e) => last_err = Some(e),
        }
    }
    Err(match last_err {
        Some(e) => tf!(
            "连接后端失败：{e}",
            "連線後端失敗：{e}",
            "Failed to connect to backend: {e}"
        ),
        None => t("无法连接后端。", "無法連線後端。", "Unable to connect to backend.").into(),
    })
}

fn read_chunked_body<R: BufRead>(reader: &mut R, limit: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let mut size_line = String::new();
        let n = reader.read_line(&mut size_line).map_err(|e| {
            tf!(
                "读取分块响应失败：{e}",
                "讀取分塊回應失敗：{e}",
                "Failed to read chunked response: {e}"
            )
        })?;
        if n == 0 {
            break;
        }
        let hex_part = size_line
            .trim_end_matches(['\r', '\n'])
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let chunk_len = usize::from_str_radix(hex_part, 16).map_err(|_| {
            t(
                "后端返回了无效的分块大小。",
                "後端傳回了無效的分塊大小。",
                "Backend returned an invalid chunk size.",
            )
            .to_string()
        })?;
        if chunk_len == 0 {
            break;
        }
        let allowed = chunk_len.min(limit.saturating_sub(out.len()));
        if allowed > 0 {
            let mut chunk = vec![0u8; allowed];
            reader.read_exact(&mut chunk).map_err(|e| {
                tf!(
                    "读取分块内容失败：{e}",
                    "讀取分塊內容失敗：{e}",
                    "Failed to read chunk body: {e}"
                )
            })?;
            out.extend_from_slice(&chunk);
        }
        let skip = chunk_len - allowed;
        if skip > 0 {
            let mut discard = vec![0u8; skip];
            let _ = reader.read_exact(&mut discard);
        }
        let mut crlf = String::new();
        let _ = reader.read_line(&mut crlf);
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

pub fn authenticate(url_str: &str) -> Result<(), String> {
    let initial = Url::parse(url_str).map_err(|e| {
        tf!(
            "无效的认证 URL：{e}",
            "無效的驗證 URL：{e}",
            "Invalid auth URL: {e}"
        )
    })?;
    let expected_port = initial.port_or_known_default().ok_or_else(|| {
        t("缺少认证端口。", "缺少驗證連接埠。", "Missing auth port.").to_string()
    })?;
    let mut current = validate_backend_url(url_str, expected_port)?;
    let expected_host = current
        .host_str()
        .ok_or_else(|| t("缺少主机名。", "缺少主機名稱。", "Missing hostname.").to_string())?
        .to_string();

    let mut cookies: HashMap<String, String> = HashMap::new();
    let timeout = Duration::from_secs(4);

    for _ in 0..=MAX_REDIRECTS {
        let host = current
            .host_str()
            .ok_or_else(|| t("缺少主机名。", "缺少主機名稱。", "Missing hostname.").to_string())?;
        let port = current
            .port_or_known_default()
            .ok_or_else(|| t("缺少端口。", "缺少連接埠。", "Missing port.").to_string())?;
        if host != expected_host || port != expected_port || current.scheme() != "http" {
            return Err(t(
                "后端重定向到了非预期的地址。",
                "後端重新導向至非預期的位址。",
                "Backend redirected to an unexpected address.",
            )
            .into());
        }

        let mut stream = connect_loopback(host, port, timeout)?;
        let path_and_query = match current.query() {
            Some(q) => format!("{}?{q}", current.path()),
            None => current.path().to_string(),
        };
        let mut request = format!(
            "GET {path_and_query} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\nUser-Agent: dsh-core\r\n"
        );
        if !cookies.is_empty() {
            let cookie_header = cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; ");
            request.push_str(&format!("Cookie: {cookie_header}\r\n"));
        }
        request.push_str("\r\n");
        stream.write_all(request.as_bytes()).map_err(|e| {
            tf!(
                "发送认证请求失败：{e}",
                "傳送驗證請求失敗：{e}",
                "Failed to send auth request: {e}"
            )
        })?;

        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader.read_line(&mut status_line).map_err(|e| {
            tf!(
                "读取后端响应头失败：{e}",
                "讀取後端回應標頭失敗：{e}",
                "Failed to read backend response header: {e}"
            )
        })?;
        let status_code: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| {
                t(
                    "后端未返回有效 HTTP 状态码。",
                    "後端未傳回有效的 HTTP 狀態碼。",
                    "Backend did not return a valid HTTP status code.",
                )
                .to_string()
            })?;

        let mut content_length: Option<usize> = None;
        let mut chunked = false;
        let mut location: Option<String> = None;
        loop {
            let mut line = String::new();
            let n = reader.read_line(&mut line).map_err(|e| {
                tf!(
                    "读取响应头失败：{e}",
                    "讀取回應標頭失敗：{e}",
                    "Failed to read response header: {e}"
                )
            })?;
            if n == 0 || line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((name, val)) = line.split_once(':') {
                let name_lower = name.trim().to_ascii_lowercase();
                let val_trimmed = val.trim();
                match name_lower.as_str() {
                    "set-cookie" => {
                        if let Some(pair) = val_trimmed.split(';').next() {
                            if let Some((ck, cv)) = pair.split_once('=') {
                                cookies.insert(ck.trim().to_string(), cv.trim().to_string());
                            }
                        }
                    }
                    "content-length" => {
                        content_length = val_trimmed.parse::<usize>().ok();
                    }
                    "transfer-encoding" => {
                        if val_trimmed.to_ascii_lowercase().contains("chunked") {
                            chunked = true;
                        }
                    }
                    "location" => {
                        location = Some(val_trimmed.to_string());
                    }
                    _ => {}
                }
            }
        }

        if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
            let loc = location.ok_or_else(|| {
                t(
                    "后端返回重定向但缺少 Location 头。",
                    "後端傳回重新導向但缺少 Location 標頭。",
                    "Backend returned a redirect without a Location header.",
                )
                .to_string()
            })?;
            current = current.join(&loc).map_err(|e| {
                tf!(
                    "后端返回了无效的重定向地址：{e}",
                    "後端傳回了無效的重新導向位址：{e}",
                    "Backend returned an invalid redirect URL: {e}"
                )
            })?;
            continue;
        }

        if status_code != 200 {
            return Err(tf!(
                "后端认证失败，HTTP 状态码 {status_code}。",
                "後端驗證失敗，HTTP 狀態碼 {status_code}。",
                "Backend authentication failed with HTTP status {status_code}."
            ));
        }

        let body = if chunked {
            read_chunked_body(&mut reader, MAX_AUTH_BODY_BYTES)?
        } else if let Some(len) = content_length {
            let to_read = len.min(MAX_AUTH_BODY_BYTES);
            let mut buf = Vec::with_capacity(to_read);
            (&mut reader)
                .take(to_read as u64)
                .read_to_end(&mut buf)
                .map_err(|e| {
                    tf!(
                        "读取后端响应体失败：{e}",
                        "讀取後端回應本文失敗：{e}",
                        "Failed to read backend response body: {e}"
                    )
                })?;
            buf
        } else {
            let mut buf = Vec::new();
            (&mut reader)
                .take(MAX_AUTH_BODY_BYTES as u64)
                .read_to_end(&mut buf)
                .map_err(|e| {
                    tf!(
                        "读取后端响应体失败：{e}",
                        "讀取後端回應本文失敗：{e}",
                        "Failed to read backend response body: {e}"
                    )
                })?;
            buf
        };

        let html = String::from_utf8_lossy(&body);
        if !html.contains("__DSH_BOOT__") {
            return Err(t(
                "后端未返回有效的启动清单（__DSH_BOOT__）。",
                "後端未傳回有效的啟動清單（__DSH_BOOT__）。",
                "Backend did not return a valid boot manifest (__DSH_BOOT__).",
            )
            .into());
        }
        return Ok(());
    }

    Err(t(
        "后端认证重定向次数过多。",
        "後端驗證重新導向次數過多。",
        "Too many backend authentication redirects.",
    )
    .into())
}

pub trait BackendEnv {
    fn current_uid(&self) -> u32;
    fn read_log(&self, path: &Path) -> String;
    fn authenticate(&self, url: &str) -> Result<(), String>;
    fn port_occupied(&self, port: u16) -> bool;
    fn journal_tail(&self, unit: &str) -> Result<String, String>;
    fn start_service(&self, cmd: &str, args: &[String], env: &HashMap<String, String>) -> Result<(), String>;
    fn sleep_one_sec(&self);
}

pub struct RealBackendEnv<'a> {
    pub runner: &'a dyn CommandRunner,
    pub base_env: &'a HashMap<String, String>,
}

impl<'a> BackendEnv for RealBackendEnv<'a> {
    fn current_uid(&self) -> u32 {
        unsafe { libc::geteuid() }
    }

    fn read_log(&self, path: &Path) -> String {
        read_log(path)
    }

    fn authenticate(&self, url: &str) -> Result<(), String> {
        authenticate(url)
    }

    fn port_occupied(&self, port: u16) -> bool {
        port_occupied_for_resolve(port)
    }

    fn journal_tail(&self, unit: &str) -> Result<String, String> {
        let args = [
            "--user".to_string(),
            "--unit".to_string(),
            unit.to_string(),
            "--no-pager".to_string(),
            "-o".to_string(),
            "cat".to_string(),
            "-n".to_string(),
            "500".to_string(),
        ];
        self.runner
            .run_capture("journalctl", &args, None, self.base_env, Duration::from_secs(10))
            .map_err(|e| e.into_message())
    }

    fn start_service(
        &self,
        cmd: &str,
        args: &[String],
        env: &HashMap<String, String>,
    ) -> Result<(), String> {
        self.runner
            .run_capture(cmd, args, None, env, Duration::from_secs(75))
            .map(|_| ())
            .map_err(|e| e.into_message())
    }

    fn sleep_one_sec(&self) {
        std::thread::sleep(Duration::from_secs(1));
    }
}

pub fn resolve_with_env(
    home: &Path,
    dsh_home: &Path,
    port: u16,
    log_glob: Option<&str>,
    journal_unit: Option<&str>,
    launcher: Option<&str>,
    base_env: &HashMap<String, String>,
    env: &dyn BackendEnv,
) -> Result<ResolveResult, String> {
    let from_text = |text: &str| -> Option<String> {
        for url in candidate_urls(text, port) {
            if env.authenticate(&url).is_ok() {
                return Some(url);
            }
        }
        None
    };

    let connect = || -> Result<Option<String>, String> {
        let mut logs = vec![home.join(".dsh-web.log")];
        if let Some(pattern) = log_glob {
            let uid = env.current_uid();
            let mut extra: Vec<(SystemTime, PathBuf)> = Vec::new();
            if let Ok(entries) = glob::glob(pattern) {
                for entry in entries.flatten() {
                    if let Ok(meta) = std::fs::metadata(&entry) {
                        if meta.is_file() && meta.uid() == uid {
                            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                            extra.push((mtime, entry));
                        }
                    }
                }
            }
            extra.sort_by_key(|(mtime, _)| *mtime);
            logs.extend(extra.into_iter().map(|(_, p)| p));
        }
        let combined = logs
            .iter()
            .map(|p| env.read_log(p))
            .collect::<Vec<_>>()
            .join("\n");
        if let Some(url) = from_text(&combined) {
            return Ok(Some(url));
        }
        let Some(unit) = journal_unit else {
            return Ok(None);
        };
        systemd_unit_name(unit)?;
        let journal = env.journal_tail(unit)?;
        Ok(from_text(&journal))
    };

    if let Some(url) = connect()? {
        return Ok(ResolveResult {
            url,
            started: false,
        });
    }

    if env.port_occupied(port) {
        return Err(t(
            "端口已被占用，但未找到有效的登录地址。请为当前后端配置 log_glob 或 journal_unit，不要重复启动第二个服务。",
            "連接埠已被佔用，但未找到有效的登入位址。請為目前後端設定 log_glob 或 journal_unit，勿重複啟動第二個服務。",
            "The port is occupied but no valid login URL was found. Configure log_glob or journal_unit for the current backend; do not start a second service.",
        )
        .into());
    }

    let (cmd, args): (&str, Vec<String>) = if let Some(unit) = journal_unit {
        systemd_unit_name(unit)?;
        (
            "systemctl",
            vec!["--user".into(), "start".into(), unit.to_string()],
        )
    } else {
        let launcher_path = match launcher {
            Some(raw) => {
                let expanded = resolve_path(Path::new(raw));
                if Path::new(raw).is_absolute() || raw.starts_with('~') {
                    expanded
                } else {
                    home.join(raw)
                }
            }
            None => home.join("dsh-web.sh"),
        };
        if !launcher_path.is_file() {
            return Err(t(
                "后端未运行。请先启动 dsh web，或配置 journal_unit / launcher。",
                "後端未執行。請先啟動 dsh web，或設定 journal_unit / launcher。",
                "Backend is not running. Start dsh web, or configure journal_unit / launcher.",
            )
            .into());
        }
        (
            "bash",
            vec![launcher_path.to_string_lossy().into_owned(), "start".into()],
        )
    };

    let mut start_env = base_env.clone();
    start_env.insert("HOME".into(), home.to_string_lossy().into_owned());
    start_env.insert("DSH_HOME".into(), dsh_home.to_string_lossy().into_owned());
    start_env.insert("DSH_PORT".into(), port.to_string());
    start_env.insert("DSH_HOST".into(), "127.0.0.1".into());

    env.start_service(cmd, &args, &start_env).map_err(|_| {
        t(
            "后端启动器执行失败，请检查本地日志。",
            "後端啟動器執行失敗，請檢查本機日誌。",
            "The backend launcher failed; inspect its local logs.",
        )
        .to_string()
    })?;

    for _ in 0..20 {
        if let Some(url) = connect()? {
            return Ok(ResolveResult { url, started: true });
        }
        env.sleep_one_sec();
    }

    Err(t(
        "后端未就绪或未返回有效的启动清单。",
        "後端未就緒或未傳回有效的啟動清單。",
        "Backend did not become ready with a valid boot manifest.",
    )
    .into())
}

pub fn resolve_normal(
    home: &Path,
    dsh_home: &Path,
    port: u16,
    log_glob: Option<&str>,
    journal_unit: Option<&str>,
    launcher: Option<&str>,
    base_env: &HashMap<String, String>,
) -> Result<ResolveResult, String> {
    let runner = RealCommandRunner;
    let env = RealBackendEnv {
        runner: &runner,
        base_env,
    };
    resolve_with_env(
        home,
        dsh_home,
        port,
        log_glob,
        journal_unit,
        launcher,
        base_env,
        &env,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn only_accepts_configured_loopback_login() {
        let log = [
            "http://127.0.0.1:3080/?token=old",
            "http://evil.test:3080/?token=bad",
            "http://127.0.0.1:8080/?token=bad",
            "http://user@127.0.0.1:3080/?token=bad",
            "http://127.0.0.1:3080/api?token=bad",
            "http://127.0.0.1:3080/",
            "http://127.0.0.1:3080/?token=new",
        ]
        .join("\n");
        assert_eq!(
            candidate_urls(&log, 3080),
            vec![
                "http://127.0.0.1:3080/?token=new".to_string(),
                "http://127.0.0.1:3080/?token=old".to_string(),
            ]
        );
    }

    #[test]
    fn log_read_is_bounded_and_missing_file_allowed() {
        let dir = std::env::temp_dir().join(format!("dsh-log-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("backend.log");
        assert_eq!(read_log(&log), "");
        std::fs::write(&log, vec![b'x'; 200_000]).unwrap();
        assert_eq!(read_log(&log).len(), 131_072);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn authenticate_handles_303_cookie_and_chunked_boot_manifest() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                reader.read_line(&mut req_line).unwrap();
                let mut cookie_seen = false;
                loop {
                    let mut h = String::new();
                    reader.read_line(&mut h).unwrap();
                    if h == "\r\n" || h.is_empty() {
                        break;
                    }
                    if h.to_ascii_lowercase().starts_with("cookie:") && h.contains("auth=local-test") {
                        cookie_seen = true;
                    }
                }
                if req_line.starts_with("GET /?token=local-test ") {
                    let resp = "HTTP/1.1 303 See Other\r\nSet-Cookie: auth=local-test; Max-Age=3600; Path=/; HttpOnly; SameSite=Strict\r\nLocation: /\r\nContent-Length: 0\r\n\r\n";
                    stream.write_all(resp.as_bytes()).unwrap();
                } else if cookie_seen {
                    let body = b"<script>window.__DSH_BOOT__={};</script>Ready";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/html\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
                        body.len(),
                        std::str::from_utf8(body).unwrap()
                    );
                    stream.write_all(resp.as_bytes()).unwrap();
                } else {
                    stream
                        .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 12\r\n\r\nUnauthorized")
                        .unwrap();
                }
            }
        });
        authenticate(&format!("http://127.0.0.1:{port}/?token=local-test")).unwrap();
        handle.join().unwrap();
    }

    struct MockBackendEnv {
        uid: u32,
        logs: RefCell<HashMap<PathBuf, String>>,
        occupied: bool,
        journal_outputs: RefCell<VecDeque<String>>,
        starts: RefCell<Vec<(String, Vec<String>)>>,
        auth_ok: bool,
    }

    impl BackendEnv for MockBackendEnv {
        fn current_uid(&self) -> u32 {
            self.uid
        }
        fn read_log(&self, path: &Path) -> String {
            self.logs.borrow().get(path).cloned().unwrap_or_default()
        }
        fn authenticate(&self, _url: &str) -> Result<(), String> {
            if self.auth_ok {
                Ok(())
            } else {
                Err("auth failed".into())
            }
        }
        fn port_occupied(&self, _port: u16) -> bool {
            self.occupied
        }
        fn journal_tail(&self, _unit: &str) -> Result<String, String> {
            Ok(self
                .journal_outputs
                .borrow_mut()
                .pop_front()
                .unwrap_or_default())
        }
        fn start_service(
            &self,
            cmd: &str,
            args: &[String],
            _env: &HashMap<String, String>,
        ) -> Result<(), String> {
            self.starts.borrow_mut().push((cmd.to_string(), args.to_vec()));
            Ok(())
        }
        fn sleep_one_sec(&self) {}
    }

    #[test]
    fn existing_authenticated_backend_is_never_started_again() {
        let home = PathBuf::from("/home/tester");
        let mut logs = HashMap::new();
        logs.insert(
            home.join(".dsh-web.log"),
            "dsh web: http://127.0.0.1:3080/?token=test".into(),
        );
        let mock = MockBackendEnv {
            uid: unsafe { libc::geteuid() },
            logs: RefCell::new(logs),
            occupied: false,
            journal_outputs: RefCell::new(VecDeque::new()),
            starts: RefCell::new(Vec::new()),
            auth_ok: true,
        };
        let res = resolve_with_env(
            &home,
            &home.join(".dsh"),
            3080,
            None,
            None,
            None,
            &HashMap::new(),
            &mock,
        )
        .unwrap();
        assert!(!res.started);
        assert!(mock.starts.borrow().is_empty());
    }

    #[test]
    fn occupied_port_without_login_is_not_replaced() {
        let home = PathBuf::from("/home/tester");
        let mock = MockBackendEnv {
            uid: unsafe { libc::geteuid() },
            logs: RefCell::new(HashMap::new()),
            occupied: true,
            journal_outputs: RefCell::new(VecDeque::new()),
            starts: RefCell::new(Vec::new()),
            auth_ok: true,
        };
        let err = resolve_with_env(
            &home,
            &home.join(".dsh"),
            3080,
            None,
            Some("dsh.service"),
            None,
            &HashMap::new(),
            &mock,
        )
        .unwrap_err();
        assert!(err.contains("占用") || err.contains("occupied"), "got: {err}");
        assert!(mock.starts.borrow().is_empty());
    }

    #[test]
    fn external_logs_owned_by_other_users_are_ignored() {
        let dir = std::env::temp_dir().join(format!("dsh-uid-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("launcher.out.log"), "http://127.0.0.1:3080/?token=test").unwrap();
        let mock = MockBackendEnv {
            uid: unsafe { libc::geteuid() } + 1,
            logs: RefCell::new(HashMap::from([(
                dir.join("launcher.out.log"),
                "http://127.0.0.1:3080/?token=test".into(),
            )])),
            occupied: true,
            journal_outputs: RefCell::new(VecDeque::new()),
            starts: RefCell::new(Vec::new()),
            auth_ok: true,
        };
        let pattern = dir.join("*.out.log");
        let err = resolve_with_env(
            &dir,
            &dir.join(".dsh"),
            3080,
            Some(pattern.to_str().unwrap()),
            None,
            None,
            &HashMap::new(),
            &mock,
        )
        .unwrap_err();
        assert!(err.contains("占用") || err.contains("occupied"), "got: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn systemd_starts_only_after_free_port_check() {
        let home = PathBuf::from("/home/tester");
        let mock = MockBackendEnv {
            uid: unsafe { libc::geteuid() },
            logs: RefCell::new(HashMap::new()),
            occupied: false,
            journal_outputs: RefCell::new(VecDeque::from([
                String::new(),
                "http://127.0.0.1:3080/?token=started".to_string(),
            ])),
            starts: RefCell::new(Vec::new()),
            auth_ok: true,
        };
        let res = resolve_with_env(
            &home,
            &home.join(".dsh"),
            3080,
            None,
            Some("dsh.service"),
            None,
            &HashMap::new(),
            &mock,
        )
        .unwrap();
        assert!(res.started);
        assert_eq!(res.url, "http://127.0.0.1:3080/?token=started");
        assert_eq!(
            mock.starts.borrow()[0],
            (
                "systemctl".to_string(),
                vec!["--user".into(), "start".into(), "dsh.service".into()]
            )
        );
    }
}
