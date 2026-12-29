//! Zero-dependency compile-time checked internationalization (`zh-CN`, `zh-TW`, `en`).
//!
//! Runtime locale resolution order:
//! 1. CLI `--lang <locale>`
//! 2. `DSHM_LANG` environment variable
//! 3. `backend.json` `"lang"` field
//! 4. POSIX environment (`LC_ALL`, `LC_MESSAGES`, `LANG`, `LANGUAGE`)
//! 5. `DSHM_HOST_LANG` (optional Windows host culture hint from `Start-DSH.ps1`
//!    when WSL only exposes unset or `C.UTF-8` `LANG`)
//! 6. Fallback to `Locale::En`.
//!
//! Tests remain deterministic and parallel-safe: `GLOBAL_LOCALE` starts at
//! `Locale::ZhCn` (only binary entry points call `set_global_locale`), and
//! tests exercising other locales use `ScopedLocale` (thread-local override).

use std::cell::Cell;
use std::sync::atomic::{AtomicU8, Ordering};

/// Format a translated string for an explicit locale with compile-time format validation.
#[macro_export]
macro_rules! trf {
    ($locale:expr, $zh_cn:expr, $zh_tw:expr, $en:expr $(, $($args:tt)*)?) => {
        match $locale {
            $crate::i18n::Locale::ZhCn => format!($zh_cn $(, $($args)*)?),
            $crate::i18n::Locale::ZhTw => format!($zh_tw $(, $($args)*)?),
            $crate::i18n::Locale::En => format!($en $(, $($args)*)?),
        }
    };
}

/// Format a translated string for the active locale with compile-time format validation.
#[macro_export]
macro_rules! tf {
    ($zh_cn:expr, $zh_tw:expr, $en:expr $(, $($args:tt)*)?) => {
        $crate::trf!($crate::i18n::current_locale(), $zh_cn, $zh_tw, $en $(, $($args)*)?)
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum Locale {
    #[default]
    ZhCn = 0,
    ZhTw = 1,
    En = 2,
}

impl Locale {
    pub const ALL: [Locale; 3] = [Locale::ZhCn, Locale::ZhTw, Locale::En];

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Locale::ZhTw,
            2 => Locale::En,
            _ => Locale::ZhCn,
        }
    }

    /// Canonical BCP-47 tag.
    pub const fn code(self) -> &'static str {
        match self {
            Locale::ZhCn => "zh-CN",
            Locale::ZhTw => "zh-TW",
            Locale::En => "en",
        }
    }

    /// Compact 2-column badge for the TUI header `[L ...]`.
    pub const fn badge(self) -> &'static str {
        match self {
            Locale::ZhCn => "简",
            Locale::ZhTw => "繁",
            Locale::En => "EN",
        }
    }

    /// Native display name.
    pub const fn native_name(self) -> &'static str {
        match self {
            Locale::ZhCn => "简体中文",
            Locale::ZhTw => "繁體中文",
            Locale::En => "English",
        }
    }

    /// Cycle through supported locales: `zh-CN` -> `zh-TW` -> `en` -> `zh-CN`.
    pub const fn next(self) -> Self {
        match self {
            Locale::ZhCn => Locale::ZhTw,
            Locale::ZhTw => Locale::En,
            Locale::En => Locale::ZhCn,
        }
    }

    /// Strict parser for explicit configuration (`--lang`, `DSHM_LANG`, `backend.json`).
    /// Returns `Ok(None)` for `"auto"`, `Ok(Some(locale))` for a supported tag,
    /// or `Err` for an unrecognized value.
    pub fn parse_setting(raw: &str) -> Result<Option<Self>, String> {
        let norm = normalize_tag(raw);
        match norm.as_str() {
            "auto" => Ok(None),
            "zh" | "zh-cn" | "zh-sg" | "zh-hans" | "zh-hans-cn" | "zh-hans-sg" | "cn" | "chs"
            | "sc" => Ok(Some(Locale::ZhCn)),
            "zh-tw" | "zh-hk" | "zh-mo" | "zh-hant" | "zh-hant-tw" | "zh-hant-hk"
            | "zh-hant-mo" | "tw" | "hk" | "cht" | "tc" => Ok(Some(Locale::ZhTw)),
            "en" | "c" | "posix" => Ok(Some(Locale::En)),
            s if s.starts_with("en-") => Ok(Some(Locale::En)),
            _ => Err(trf!(
                current_locale(),
                "无效的语言设置：{raw}（可选 zh-CN|zh-TW|en|auto）。",
                "無效的語言設定：{raw}（可選 zh-CN|zh-TW|en|auto）。",
                "Invalid language setting: {raw} (expected zh-CN|zh-TW|en|auto)."
            )),
        }
    }

    /// Lenient parser for OS locale variables (`LANG`, `LC_ALL`, etc.).
    pub fn detect_tag(raw: &str) -> Option<Self> {
        let first = raw.split(':').find(|part| !part.trim().is_empty())?;
        let norm = normalize_tag(first);
        if norm.is_empty() {
            return None;
        }
        if norm == "zh-tw"
            || norm == "zh-hk"
            || norm == "zh-mo"
            || norm.starts_with("zh-tw-")
            || norm.starts_with("zh-hk-")
            || norm.starts_with("zh-mo-")
            || norm.starts_with("zh-hant")
        {
            return Some(Locale::ZhTw);
        }
        if norm == "zh" || norm.starts_with("zh-") {
            return Some(Locale::ZhCn);
        }
        Some(Locale::En)
    }
}

fn normalize_tag(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_mod = trimmed.split('@').next().unwrap_or(trimmed);
    let without_enc = without_mod.split('.').next().unwrap_or(without_mod);
    without_enc.trim().to_ascii_lowercase().replace('_', "-")
}

fn is_c_utf8_default(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    matches!(lower.as_str(), "c.utf-8" | "c.utf8")
}

/// Snapshot of environment variables used for locale resolution (pure / testable).
#[derive(Debug, Clone, Default)]
pub struct LocaleEnv {
    pub dshm_lang: Option<String>,
    pub lc_all: Option<String>,
    pub lc_messages: Option<String>,
    pub lang: Option<String>,
    pub language: Option<String>,
    pub dshm_host_lang: Option<String>,
}

impl LocaleEnv {
    pub fn from_process() -> Self {
        let get = |key: &str| {
            std::env::var(key)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        Self {
            dshm_lang: get("DSHM_LANG"),
            lc_all: get("LC_ALL"),
            lc_messages: get("LC_MESSAGES"),
            lang: get("LANG"),
            language: get("LANGUAGE"),
            dshm_host_lang: get("DSHM_HOST_LANG"),
        }
    }
}

/// Resolve the effective locale according to priority:
/// `--lang` > `DSHM_LANG` > `backend.json` `lang` > POSIX env > `DSHM_HOST_LANG` > `Locale::En`.
pub fn resolve_locale(
    cli_lang: Option<&str>,
    config_lang: Option<&str>,
    env: &LocaleEnv,
) -> Result<Locale, String> {
    if let Some(raw) = cli_lang.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(loc) = Locale::parse_setting(raw)? {
            return Ok(loc);
        }
        // Explicit `--lang auto`: skip `DSHM_LANG` and `backend.json`, detect from system.
        return Ok(detect_system_locale(env));
    }
    if let Some(raw) = env.dshm_lang.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(loc) = Locale::parse_setting(raw)? {
            return Ok(loc);
        }
        return Ok(detect_system_locale(env));
    }
    if let Some(raw) = config_lang.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(loc) = Locale::parse_setting(raw).map_err(|e| {
            trf!(
                current_locale(),
                "backend.json 的 lang 无效：{e}",
                "backend.json 的 lang 無效：{e}",
                "Invalid lang in backend.json: {e}"
            )
        })? {
            return Ok(loc);
        }
        return Ok(detect_system_locale(env));
    }
    Ok(detect_system_locale(env))
}

pub fn detect_system_locale(env: &LocaleEnv) -> Locale {
    if let Some(raw) = env.lc_all.as_deref() {
        if let Some(loc) = Locale::detect_tag(raw) {
            return loc;
        }
    }
    if let Some(raw) = env.lc_messages.as_deref() {
        if let Some(loc) = Locale::detect_tag(raw) {
            return loc;
        }
    }
    if let Some(raw) = env.language.as_deref() {
        if let Some(loc) = Locale::detect_tag(raw) {
            return loc;
        }
    }
    if let Some(raw) = env.lang.as_deref() {
        // Under WSL, Ubuntu defaults LANG to C.UTF-8 even on a Chinese/Taiwan Windows host.
        // Prefer the Windows host UI culture hint when LANG is just C.UTF-8.
        if is_c_utf8_default(raw) {
            if let Some(host) = env.dshm_host_lang.as_deref() {
                if let Some(loc) = Locale::detect_tag(host) {
                    return loc;
                }
            }
            return Locale::En;
        }
        if let Some(loc) = Locale::detect_tag(raw) {
            return loc;
        }
    }
    if let Some(host) = env.dshm_host_lang.as_deref() {
        if let Some(loc) = Locale::detect_tag(host) {
            return loc;
        }
    }
    Locale::En
}

static GLOBAL_LOCALE: AtomicU8 = AtomicU8::new(Locale::ZhCn as u8);

thread_local! {
    static THREAD_LOCALE: Cell<Option<Locale>> = const { Cell::new(None) };
}

pub fn current_locale() -> Locale {
    THREAD_LOCALE.with(|cell| {
        cell.get()
            .unwrap_or_else(|| Locale::from_u8(GLOBAL_LOCALE.load(Ordering::Relaxed)))
    })
}

pub fn set_global_locale(locale: Locale) {
    GLOBAL_LOCALE.store(locale as u8, Ordering::Relaxed);
}

/// Thread-local RAII locale override, safe for parallel unit and integration tests.
pub struct ScopedLocale {
    prev: Option<Locale>,
}

impl ScopedLocale {
    pub fn set(locale: Locale) -> Self {
        let prev = THREAD_LOCALE.with(|cell| cell.replace(Some(locale)));
        Self { prev }
    }
}

impl Drop for ScopedLocale {
    fn drop(&mut self) {
        THREAD_LOCALE.with(|cell| cell.set(self.prev));
    }
}

/// Select a static translated string for an explicit locale.
#[inline]
pub const fn tr(
    locale: Locale,
    zh_cn: &'static str,
    zh_tw: &'static str,
    en: &'static str,
) -> &'static str {
    match locale {
        Locale::ZhCn => zh_cn,
        Locale::ZhTw => zh_tw,
        Locale::En => en,
    }
}

/// Select a static translated string for the active locale.
#[inline]
pub fn t(zh_cn: &'static str, zh_tw: &'static str, en: &'static str) -> &'static str {
    tr(current_locale(), zh_cn, zh_tw, en)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_canonical_and_alias_locale_tags() {
        assert_eq!(Locale::parse_setting("zh-CN").unwrap(), Some(Locale::ZhCn));
        assert_eq!(Locale::parse_setting("zh_CN.UTF-8").unwrap(), Some(Locale::ZhCn));
        assert_eq!(Locale::parse_setting("zh-Hans").unwrap(), Some(Locale::ZhCn));
        assert_eq!(Locale::parse_setting("zh").unwrap(), Some(Locale::ZhCn));
        assert_eq!(Locale::parse_setting("zh-TW").unwrap(), Some(Locale::ZhTw));
        assert_eq!(Locale::parse_setting("zh_HK.UTF-8").unwrap(), Some(Locale::ZhTw));
        assert_eq!(Locale::parse_setting("zh-Hant").unwrap(), Some(Locale::ZhTw));
        assert_eq!(Locale::parse_setting("en").unwrap(), Some(Locale::En));
        assert_eq!(Locale::parse_setting("en_US.UTF-8").unwrap(), Some(Locale::En));
        assert_eq!(Locale::parse_setting("auto").unwrap(), None);
        assert!(Locale::parse_setting("fr-FR").is_err());
    }

    #[test]
    fn resolution_priority_and_wsl_host_fallback() {
        let env = LocaleEnv {
            dshm_lang: Some("zh-TW".into()),
            lang: Some("zh_CN.UTF-8".into()),
            ..Default::default()
        };
        assert_eq!(resolve_locale(Some("en"), Some("zh-CN"), &env).unwrap(), Locale::En);
        assert_eq!(resolve_locale(None, Some("zh-CN"), &env).unwrap(), Locale::ZhTw);
        assert_eq!(resolve_locale(Some("auto"), Some("zh-CN"), &env).unwrap(), Locale::ZhCn);

        let no_override = LocaleEnv {
            lang: Some("en_US.UTF-8".into()),
            ..Default::default()
        };
        assert_eq!(
            resolve_locale(None, Some("zh-TW"), &no_override).unwrap(),
            Locale::ZhTw
        );
        assert_eq!(
            resolve_locale(None, Some("auto"), &no_override).unwrap(),
            Locale::En
        );

        // WSL default C.UTF-8 defers to Windows host hint unless LC_ALL=C is forced.
        let wsl_env = LocaleEnv {
            lang: Some("C.UTF-8".into()),
            dshm_host_lang: Some("zh-TW".into()),
            ..Default::default()
        };
        assert_eq!(resolve_locale(None, None, &wsl_env).unwrap(), Locale::ZhTw);

        let forced_c = LocaleEnv {
            lc_all: Some("C".into()),
            lang: Some("C.UTF-8".into()),
            dshm_host_lang: Some("zh-CN".into()),
            ..Default::default()
        };
        assert_eq!(resolve_locale(None, None, &forced_c).unwrap(), Locale::En);

        // Empty env defaults to English.
        assert_eq!(
            resolve_locale(None, None, &LocaleEnv::default()).unwrap(),
            Locale::En
        );
    }

    #[test]
    fn scoped_locale_is_isolated_and_restores_on_drop() {
        let before = current_locale();
        {
            let _g1 = ScopedLocale::set(Locale::En);
            assert_eq!(current_locale(), Locale::En);
            assert_eq!(t("简", "繁", "EN"), "EN");
            let val = 42;
            assert_eq!(tf!("值={val}", "值={val}", "val={val}"), "val=42");
            {
                let _g2 = ScopedLocale::set(Locale::ZhTw);
                assert_eq!(current_locale(), Locale::ZhTw);
                assert_eq!(t("简", "繁", "EN"), "繁");
            }
            assert_eq!(current_locale(), Locale::En);
        }
        assert_eq!(current_locale(), before);
    }
}
