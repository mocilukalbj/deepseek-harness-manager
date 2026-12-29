pub mod backend;
pub mod dsh_tui;
pub mod i18n;
pub mod maintenance;
pub mod process;
pub mod profile_config;
pub mod semver_npm;
pub mod validation;

pub use i18n::{
    current_locale, detect_system_locale, resolve_locale, set_global_locale, t, tr, Locale,
    LocaleEnv, ScopedLocale,
};

pub use dsh_tui::{
    TuiAlignment, TuiCompatInfo, TuiDoctorCheck, TuiDoctorReport, TuiEntry, TuiInventory,
    TuiLaunchPlan, TuiMeta, TUI_LAUNCHERS, TUI_PACKAGE,
};
pub use maintenance::{
    find_project_root, load_config, ActionMessage, Config, CoreEntry, CoreMeta, HostOps,
    InstalledPluginCheck, Inventory, Maintenance, OpenResult, PluginEntry, ProfileEntry,
    ProfileError, RealHostOps, RealMaintenance, Request, Response, SpawnedChild, VersionInfo,
    VersionsResult,
};
pub use profile_config::{
    parse_patch, parse_top_level_sequence, ParsedPatch, ProfileConfigPriority, SharedConfigEntryInfo,
    SharedConfigStatus, SharedConfigStatusReport, YamlBlock, WEB_PROFILE as PROFILE_WEB,
    TUI_PROFILE as PROFILE_TUI,
};
pub use semver_npm::{RangeKind, RangeRow, RangeStatus};
