use crate::i18n::t;
use regex::Regex;
use std::sync::OnceLock;
use url::Url;

pub const CORE: &str = "@deepseek-ai/dsh";
pub const OFFICIAL: [&str; 2] = ["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"];

fn version_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\A\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?\z")
            .expect("valid version regex")
    })
}

fn package_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\A(?:@[a-z0-9][a-z0-9._-]*/)?[a-z0-9][a-z0-9._-]*\z")
            .expect("valid package regex")
    })
}

fn profile_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\A[A-Za-z0-9][A-Za-z0-9_-]{0,63}\z").expect("valid profile regex")
    })
}

fn unit_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\A[A-Za-z0-9][A-Za-z0-9@_.-]*\.service\z").expect("valid unit regex")
    })
}

fn redact_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(token=|_authToken[=:]\s*)[^\s&]+").expect("valid redact regex")
    })
}

pub fn exact_version(value: &str) -> Result<String, String> {
    if !version_regex().is_match(value) {
        return Err(t(
            "请选择精确版本号，例如 0.1.5-rc.1；不接受 latest 或版本范围。",
            "請選擇精確版本號，例如 0.1.5-rc.1；不接受 latest 或版本範圍。",
            "Select an exact version such as 0.1.5-rc.1; 'latest' and version ranges are not accepted.",
        )
        .into());
    }
    Ok(value.to_string())
}

pub fn package_name(value: &str) -> Result<String, String> {
    if value.len() > 214 || !package_regex().is_match(value) {
        return Err(t(
            "请输入有效的 npm 包名。",
            "請輸入有效的 npm 套件名稱。",
            "Enter a valid npm package name.",
        )
        .into());
    }
    Ok(value.to_string())
}

pub fn profile_name(value: &str) -> Result<String, String> {
    if value == "desktop" || !profile_regex().is_match(value) {
        return Err(t(
            "无效或保留的 profile 名称。",
            "無效或保留的 profile 名稱。",
            "Invalid or reserved profile name.",
        )
        .into());
    }
    Ok(value.to_string())
}

pub fn systemd_unit_name(value: &str) -> Result<(), String> {
    if !unit_regex().is_match(value) {
        return Err(t(
            "无效的 systemd 用户服务名。",
            "無效的 systemd 使用者服務名稱。",
            "Invalid systemd user service unit name.",
        )
        .into());
    }
    Ok(())
}

pub fn redact(text: &str) -> String {
    redact_regex()
        .replace_all(text, "${1}[REDACTED]")
        .into_owned()
}

pub fn validate_backend_url(url_str: &str, expected_port: u16) -> Result<Url, String> {
    let url = Url::parse(url_str).map_err(|_| {
        t("无效的后端地址", "無效的後端位址", "Invalid backend URL").to_string()
    })?;
    let has_token = url
        .query_pairs()
        .any(|(key, value)| key == "token" && !value.is_empty());
    if url.scheme() != "http"
        || !matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
        || url.port() != Some(expected_port)
        || url.path() != "/"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || !has_token
    {
        return Err(t(
            "拒绝非预期的本机后端地址。",
            "拒絕非預期的本機後端位址。",
            "Rejected unexpected local backend URL.",
        )
        .into());
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_version_validation() {
        assert_eq!(exact_version("0.1.5-rc.1").unwrap(), "0.1.5-rc.1");
        assert_eq!(exact_version("1.2.3+build.4").unwrap(), "1.2.3+build.4");
        for bad in [
            "",
            "latest",
            "^0.1.5",
            "../0.1.5",
            "0.1.5;echo x",
            "0.1.5\n",
        ] {
            assert!(exact_version(bad).is_err(), "expected err for {bad:?}");
        }
    }

    #[test]
    fn package_name_validation() {
        assert_eq!(package_name("@deepseek-ai/dsh").unwrap(), "@deepseek-ai/dsh");
        assert_eq!(package_name("dsh-better-sidebar").unwrap(), "dsh-better-sidebar");
        for bad in [
            "",
            "--registry=evil",
            "plugin;touch /tmp/x",
            "../plugin",
            "file:/tmp/x",
            "name@latest",
        ] {
            assert!(package_name(bad).is_err(), "expected err for {bad:?}");
        }
        let too_long = "a".repeat(215);
        assert!(package_name(&too_long).is_err());
    }

    #[test]
    fn profile_and_unit_validation() {
        assert_eq!(profile_name("web").unwrap(), "web");
        for bad in ["../web", "/tmp/web", "a/b", "--help", "desktop", ""] {
            assert!(profile_name(bad).is_err(), "expected err for {bad:?}");
        }
        assert!(systemd_unit_name("dsh-web.service").is_ok());
        assert!(systemd_unit_name("bad unit").is_err());
        assert!(systemd_unit_name("../dsh.service").is_err());
    }

    #[test]
    fn redact_hides_tokens() {
        assert_eq!(
            redact("http://localhost/?token=secret&x=1"),
            "http://localhost/?token=[REDACTED]&x=1"
        );
        assert_eq!(
            redact("//registry/:_authToken=abc123\n"),
            "//registry/:_authToken=[REDACTED]\n"
        );
    }

    #[test]
    fn backend_url_validation() {
        assert!(validate_backend_url("http://127.0.0.1:3081/?token=x", 3081).is_ok());
        for bad in [
            "http://127.0.0.1:3080/?token=x",
            "http://user@localhost:3081/?token=x",
            "http://evil.test:3081/?token=x",
            "http://localhost:3081/",
            "http://localhost:3081/?token=",
            "http://localhost:3081/?token=x#bad",
            "http://localhost:3081/api?token=x",
        ] {
            assert!(validate_backend_url(bad, 3081).is_err(), "expected err for {bad:?}");
        }
    }
}
