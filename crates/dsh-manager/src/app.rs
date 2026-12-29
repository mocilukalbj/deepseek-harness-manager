//! dshm 五页签状态机：启动与前端 / 内核版本 / dsh-tui / 插件与配置 / 操作日志。
//!
//! 所有维护操作经 dsh-core `Request`/`Response` 分发（含任务一新增的
//! TUI 管理、共享配置与插件同步请求）；`Response::TuiLaunch(plan)` 由运行
//! 循环（main.rs）执行 TTY 前台交接，退出后经 `WorkEvent::TuiExited` 回流。

use crate::frontend::OpenMode;
use dsh_core::i18n::{current_locale, tr, Locale};
use dsh_core::trf;
use dsh_core::validation::CORE;
use dsh_core::{
    Inventory, ProfileConfigPriority, RangeStatus, Request, Response, SharedConfigStatus,
    SharedConfigStatusReport, TuiAlignment, TuiDoctorReport, TuiInventory, VersionInfo,
    VersionsResult, TUI_PACKAGE,
};
use ratatui::layout::Rect;
use ratatui::widgets::ListState;
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Launch,
    Kernel,
    Tui,
    Plugins,
    Logs,
}

impl Tab {
    pub const ALL: [Tab; 5] = [Tab::Launch, Tab::Kernel, Tab::Tui, Tab::Plugins, Tab::Logs];

    pub fn title_for(self, locale: Locale) -> &'static str {
        match self {
            Tab::Launch => tr(locale, "1 启动与前端", "1 啟動與前端", "1 Launch"),
            Tab::Kernel => tr(locale, "2 内核版本", "2 核心版本", "2 Kernel"),
            Tab::Tui => "3 dsh-tui",
            Tab::Plugins => tr(locale, "4 插件与配置", "4 外掛與設定", "4 Plugins & Config"),
            Tab::Logs => tr(locale, "5 操作日志", "5 操作日誌", "5 Logs"),
        }
    }

    pub fn title(self) -> &'static str {
        self.title_for(current_locale())
    }

    /// 窄终端（<100 列）使用的紧凑页签名。
    pub fn short_title_for(self, locale: Locale) -> &'static str {
        match self {
            Tab::Launch => tr(locale, "1 启动", "1 啟動", "1 Run"),
            Tab::Kernel => tr(locale, "2 内核", "2 核心", "2 Core"),
            Tab::Tui => "3 TUI",
            Tab::Plugins => tr(locale, "4 插件", "4 外掛", "4 Plug"),
            Tab::Logs => tr(locale, "5 日志", "5 日誌", "5 Log"),
        }
    }

    pub fn short_title(self) -> &'static str {
        self.short_title_for(current_locale())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Busy,
    Success,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryKind {
    Core,
    Plugin,
    Tui,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KernelFocus {
    Cores,
    Versions,
    Compat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuiFocus {
    Managed,
    Versions,
    Report,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginFocus {
    Shared,
    Installed,
    Versions,
    Compat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditField {
    CoreVersion,
    PluginPackage,
    PluginVersion,
    TuiVersion,
}

/// 共享配置操作（均需二次确认）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedAction {
    Unify(ProfileConfigPriority),
    MergeDrift,
    Split,
}

impl SharedAction {
    pub fn title_for(self, locale: Locale) -> String {
        match self {
            Self::Unify(ProfileConfigPriority::WebFirst) => tr(
                locale,
                "整合为共享配置（Web 优先）",
                "整合為共用設定（Web 優先）",
                "Unify Shared Config (Web first)",
            )
            .into(),
            Self::Unify(ProfileConfigPriority::TuiFirst) => tr(
                locale,
                "整合为共享配置（TUI 优先）",
                "整合為共用設定（TUI 優先）",
                "Unify Shared Config (TUI first)",
            )
            .into(),
            Self::MergeDrift => tr(locale, "合并漂移项", "合併漂移項", "Merge Drift").into(),
            Self::Split => tr(locale, "拆回独立配置", "拆回獨立設定", "Split Configs").into(),
        }
    }

    pub fn title(self) -> String {
        self.title_for(current_locale())
    }

    pub fn detail_for(self, locale: Locale) -> String {
        match self {
            Self::Unify(p) => {
                let prio = match p {
                    ProfileConfigPriority::WebFirst => {
                        tr(locale, "Web 优先", "Web 優先", "Web-first")
                    }
                    ProfileConfigPriority::TuiFirst => {
                        tr(locale, "TUI 优先", "TUI 優先", "TUI-first")
                    }
                };
                trf!(
                    locale,
                    "将合并 web 与 dsh-tui 的 cordis.patch.yml 到 $DSH_HOME/cordis.patch.yml，冲突按{prio}解决，两侧 profile 补丁置为占位空数组。普通后端会先停止。",
                    "將合併 web 與 dsh-tui 的 cordis.patch.yml 至 $DSH_HOME/cordis.patch.yml，衝突依{prio}解決，兩側 profile 修補檔置為空陣列佔位。一般後端會先停止。",
                    "Merges web and dsh-tui cordis.patch.yml into $DSH_HOME/cordis.patch.yml ({prio} on conflicts) and resets both profile patches to []. Normal backend will be stopped first."
                )
            }
            Self::MergeDrift => tr(
                locale,
                "按上次整合的优先侧重新合并两侧与共享正本，消除漂移。普通后端会先停止。",
                "依上次整合的優先側重新合併兩側與共用正本，消除漂移。一般後端會先停止。",
                "Re-merges both profile patches with the shared config using the last priority to resolve drift. Normal backend will be stopped first.",
            )
            .into(),
            Self::Split => tr(
                locale,
                "共享内容将回写到 web 与 dsh-tui 两个 profile 的 cordis.patch.yml，并移除共享正本。",
                "共用內容將寫回 web 與 dsh-tui 兩個 profile 的 cordis.patch.yml，並移除共用正本。",
                "Writes shared entries back to both web and dsh-tui cordis.patch.yml files and removes the shared master file.",
            )
            .into(),
        }
    }

    pub fn detail(self) -> String {
        self.detail_for(current_locale())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputMode {
    Normal,
    Editing(EditField),
    ConfirmUninstallCore {
        version: String,
        entry: String,
        uninstall_path: String,
    },
    ConfirmRemovePlugin {
        profile: String,
        package: String,
    },
    ConfirmUninstallTui {
        version: String,
        entry: String,
        uninstall_path: String,
    },
    ConfirmShared {
        action: SharedAction,
    },
}

impl InputMode {
    pub fn is_modal(&self) -> bool {
        matches!(
            self,
            Self::ConfirmUninstallCore { .. }
                | Self::ConfirmRemovePlugin { .. }
                | Self::ConfirmUninstallTui { .. }
                | Self::ConfirmShared { .. }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompatView {
    Message { text: String, is_error: bool },
    Loading(String),
    Loaded(VersionInfo),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoctorView {
    Idle,
    Loading,
    Loaded(TuiDoctorReport),
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClickAction {
    SwitchTab(Tab),
    CycleLocale,
    Refresh,
    Quit,
    OpenNormal,
    StopNormal,
    OpenSafe,
    StopSafe,
    ToggleOpenMode,
    LaunchTui,
    LaunchTuiSafe,
    RunDoctor,
    GoKernel,
    GoTui,
    FocusKernel(KernelFocus),
    SelectCore(usize),
    SwitchSelectedCore,
    PromptUninstallSelectedCore,
    ConfirmUninstall,
    FocusTui(TuiFocus),
    SelectManagedTui(usize),
    SwitchSelectedTui,
    PromptUninstallSelectedTui,
    ConfirmUninstallTui,
    AlignTuiToProfile,
    AlignTuiToLauncher,
    InstallTui,
    FocusPlugin(PluginFocus),
    CycleProfile,
    SelectPlugin(usize),
    ViewSwitchSelectedPlugin,
    ToggleSelectedPlugin,
    PromptRemoveSelectedPlugin,
    ToggleSelectedPluginPeers,
    SyncSelectedPlugin,
    ConfirmRemovePlugin,
    SharedUnifyWeb,
    SharedUnifyTui,
    SharedMerge,
    SharedSplit,
    ToggleSharedDiff,
    ConfirmShared,
    CancelModal,
    EditField(EditField),
    FetchVersions(QueryKind),
    LoadDetails(QueryKind),
    InstallCore,
    InstallPlugin,
    SelectPublishedVersion(QueryKind, usize),
    ToggleCoreCompatPlugin(usize),
    ToggleOtherPeers(QueryKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollTarget {
    Cores,
    CoreVersions,
    CoreCompat,
    TuiManaged,
    TuiVersions,
    TuiReport,
    InstalledPlugins,
    PluginVersions,
    PluginCompat,
    Logs,
}

#[derive(Debug, Default, Clone)]
pub struct HitMap {
    click_regions: Vec<(Rect, ClickAction)>,
    scroll_regions: Vec<(Rect, ScrollTarget)>,
}

fn rect_contains(r: Rect, col: u16, row: u16) -> bool {
    r.width > 0
        && r.height > 0
        && col >= r.x
        && col < r.x.saturating_add(r.width)
        && row >= r.y
        && row < r.y.saturating_add(r.height)
}

impl HitMap {
    pub fn add_click(&mut self, rect: Rect, action: ClickAction) {
        if rect.width > 0 && rect.height > 0 {
            self.click_regions.push((rect, action));
        }
    }

    pub fn add_scroll(&mut self, rect: Rect, target: ScrollTarget) {
        if rect.width > 0 && rect.height > 0 {
            self.scroll_regions.push((rect, target));
        }
    }

    pub fn click_at(&self, col: u16, row: u16) -> Option<&ClickAction> {
        self.click_regions
            .iter()
            .rev()
            .find(|(r, _)| rect_contains(*r, col, row))
            .map(|(_, action)| action)
    }

    pub fn scroll_at(&self, col: u16, row: u16) -> Option<ScrollTarget> {
        self.scroll_regions
            .iter()
            .rev()
            .find(|(r, _)| rect_contains(*r, col, row))
            .map(|(_, target)| *target)
    }
}

#[derive(Debug, Clone)]
pub struct QueryState {
    pub list_gen: u64,
    pub detail_gen: u64,
    pub loading_list: bool,
    pub loading_detail: bool,
    pub package: String,
    pub versions: Vec<String>,
    pub tags: BTreeMap<String, String>,
    pub version_status: String,
    pub selected_idx: usize,
    pub list_state: ListState,
    pub version_input: String,
    pub compat: CompatView,
    pub expanded_plugins: HashSet<String>,
    pub show_other_peers: bool,
    pub compat_cursor: usize,
    pub compat_scroll: u16,
    pub compat_max_scroll: u16,
}

impl QueryState {
    fn new(locale: Locale) -> Self {
        Self {
            list_gen: 0,
            detail_gen: 0,
            loading_list: false,
            loading_detail: false,
            package: String::new(),
            versions: Vec::new(),
            tags: BTreeMap::new(),
            version_status: tr(
                locale,
                "按 f 获取可用版本",
                "按 f 取得可用版本",
                "Press f to fetch versions",
            )
            .into(),
            selected_idx: 0,
            list_state: ListState::default(),
            version_input: String::new(),
            compat: CompatView::Message {
                text: tr(
                    locale,
                    "尚未选择要查看的版本。",
                    "尚未選擇要檢視的版本。",
                    "No version selected yet.",
                )
                .into(),
                is_error: false,
            },
            expanded_plugins: HashSet::new(),
            show_other_peers: false,
            compat_cursor: 0,
            compat_scroll: 0,
            compat_max_scroll: 0,
        }
    }

    pub fn format_version_label_for(&self, version: &str, locale: Locale) -> String {
        let mut tags: Vec<&str> = self
            .tags
            .iter()
            .filter_map(|(tag, val)| (val == version).then_some(tag.as_str()))
            .collect();
        tags.sort();
        let mut out = version.to_string();
        if !tags.is_empty() {
            out.push_str(" · ");
            out.push_str(&tags.join(" / "));
        }
        if version.contains('-') {
            out.push_str(tr(locale, " · 预发布", " · 預發行", " · prerelease"));
        }
        out
    }

    pub fn format_version_label(&self, version: &str) -> String {
        self.format_version_label_for(version, current_locale())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkKind {
    Refresh { silent: bool },
    TuiRefresh { silent: bool },
    SharedRefresh,
    Mutation(Request),
    FetchVersions {
        kind: QueryKind,
        gen: u64,
        package: String,
    },
    LoadDetails {
        kind: QueryKind,
        gen: u64,
        package: String,
        version: String,
    },
    Doctor { gen: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingWork {
    pub kind: WorkKind,
    pub request: Request,
}

#[derive(Debug, Clone)]
pub enum WorkEvent {
    Completed {
        kind: WorkKind,
        result: Result<Response, String>,
    },
    /// TTY 交接完成后由运行循环注入：反馈退出码并触发静默刷新。
    TuiExited {
        safe: bool,
        code: Option<i32>,
        error: Option<String>,
    },
    WebViewError(String),
}

pub struct App {
    pub locale: Locale,
    pub tab: Tab,
    pub input_mode: InputMode,
    pub should_quit: bool,
    pub state: Option<Inventory>,
    pub busy: bool,
    pub refresh_in_flight: bool,
    pub notice: String,
    pub notice_kind: NoticeKind,
    pub startup_mode: Option<String>,
    pub startup_dispatched: bool,
    pub open_mode: OpenMode,
    pub kernel_focus: KernelFocus,
    pub core_index: usize,
    pub core_list_state: ListState,
    pub tui: Option<TuiInventory>,
    pub tui_refresh_in_flight: bool,
    pub tui_focus: TuiFocus,
    pub managed_index: usize,
    pub managed_list_state: ListState,
    pub tui_query: QueryState,
    pub doctor: DoctorView,
    pub doctor_gen: u64,
    pub doctor_show: bool,
    pub report_scroll: u16,
    pub report_max_scroll: u16,
    pub shared: Option<SharedConfigStatusReport>,
    pub shared_refresh_in_flight: bool,
    pub shared_expanded: bool,
    pub shared_priority: ProfileConfigPriority,
    pub plugin_focus: PluginFocus,
    pub selected_profile: String,
    pub plugin_index: usize,
    pub plugin_list_state: ListState,
    pub expanded_installed_plugins: HashSet<String>,
    pub plugin_name_input: String,
    pub core_query: QueryState,
    pub plugin_query: QueryState,
    pub log_scroll: u16,
    pub log_max_scroll: u16,
    pub log_follow_tail: bool,
}

impl App {
    pub fn new(startup_mode: Option<String>) -> Self {
        Self::new_with_locale(startup_mode, current_locale())
    }

    pub fn new_with_locale(startup_mode: Option<String>, locale: Locale) -> Self {
        Self {
            locale,
            tab: Tab::Launch,
            input_mode: InputMode::Normal,
            should_quit: false,
            state: None,
            busy: false,
            refresh_in_flight: false,
            notice: tr(
                locale,
                "正在读取本机安装信息…",
                "正在讀取本機安裝資訊…",
                "Loading local installation status…",
            )
            .into(),
            notice_kind: NoticeKind::Info,
            startup_mode,
            startup_dispatched: false,
            open_mode: OpenMode::Browser,
            kernel_focus: KernelFocus::Cores,
            core_index: 0,
            core_list_state: ListState::default(),
            tui: None,
            tui_refresh_in_flight: false,
            tui_focus: TuiFocus::Managed,
            managed_index: 0,
            managed_list_state: ListState::default(),
            tui_query: QueryState::new(locale),
            doctor: DoctorView::Idle,
            doctor_gen: 0,
            doctor_show: false,
            report_scroll: 0,
            report_max_scroll: 0,
            shared: None,
            shared_refresh_in_flight: false,
            shared_expanded: false,
            shared_priority: ProfileConfigPriority::WebFirst,
            plugin_focus: PluginFocus::Installed,
            selected_profile: String::new(),
            plugin_index: 0,
            plugin_list_state: ListState::default(),
            expanded_installed_plugins: HashSet::new(),
            plugin_name_input: String::new(),
            core_query: QueryState::new(locale),
            plugin_query: QueryState::new(locale),
            log_scroll: 0,
            log_max_scroll: 0,
            log_follow_tail: true,
        }
    }

    pub fn set_locale(&mut self, locale: Locale) {
        self.locale = locale;
        for kind in [QueryKind::Core, QueryKind::Plugin, QueryKind::Tui] {
            let q = self.query_mut(kind);
            if !q.loading_list {
                if q.versions.is_empty() {
                    if !matches!(q.compat, CompatView::Message { is_error: true, .. }) {
                        q.version_status = tr(
                            locale,
                            "按 f 获取可用版本",
                            "按 f 取得可用版本",
                            "Press f to fetch versions",
                        )
                        .into();
                    }
                } else {
                    let count = q.versions.len();
                    q.version_status = trf!(
                        locale,
                        "共 {count} 个版本，按版本号从新到旧",
                        "共 {count} 個版本，依版本號由新到舊",
                        "{count} version(s), newest first"
                    );
                }
            }
            if matches!(q.compat, CompatView::Message { is_error: false, .. })
                && q.versions.is_empty()
                && !q.loading_detail
            {
                q.compat = CompatView::Message {
                    text: tr(
                        locale,
                        "尚未选择要查看的版本。",
                        "尚未選擇要檢視的版本。",
                        "No version selected yet.",
                    )
                    .into(),
                    is_error: false,
                };
            }
        }
    }

    pub fn action_cycle_locale(&mut self) {
        let next = self.locale.next();
        self.set_locale(next);
        let name = next.native_name();
        self.set_notice(
            trf!(
                next,
                "语言已切换为：{name}。",
                "語言已切換為：{name}。",
                "Language switched to: {name}."
            ),
            NoticeKind::Info,
        );
    }

    pub fn set_notice(&mut self, text: impl Into<String>, kind: NoticeKind) {
        self.notice = text.into();
        self.notice_kind = kind;
    }

    pub fn query(&self, kind: QueryKind) -> &QueryState {
        match kind {
            QueryKind::Core => &self.core_query,
            QueryKind::Plugin => &self.plugin_query,
            QueryKind::Tui => &self.tui_query,
        }
    }

    pub fn query_mut(&mut self, kind: QueryKind) -> &mut QueryState {
        match kind {
            QueryKind::Core => &mut self.core_query,
            QueryKind::Plugin => &mut self.plugin_query,
            QueryKind::Tui => &mut self.tui_query,
        }
    }

    pub fn reset_details(&mut self, kind: QueryKind, text: impl Into<String>) {
        let q = self.query_mut(kind);
        q.detail_gen += 1;
        q.loading_detail = false;
        q.compat_cursor = 0;
        q.compat_scroll = 0;
        q.compat_max_scroll = 0;
        q.expanded_plugins.clear();
        q.show_other_peers = false;
        q.compat = CompatView::Message {
            text: text.into(),
            is_error: false,
        };
    }

    pub fn reset_versions(&mut self, kind: QueryKind) {
        let loc = self.locale;
        let q = self.query_mut(kind);
        q.list_gen += 1;
        q.package.clear();
        q.loading_list = false;
        q.versions.clear();
        q.tags.clear();
        q.selected_idx = 0;
        q.list_state.select(None);
        q.version_status = tr(
            loc,
            "按 f 获取可用版本",
            "按 f 取得可用版本",
            "Press f to fetch versions",
        )
        .into();
        self.reset_details(
            kind,
            tr(
                loc,
                "尚未选择要查看的版本。",
                "尚未選擇要檢視的版本。",
                "No version selected yet.",
            ),
        );
    }

    pub fn request_initial_refresh(&mut self) -> Vec<PendingWork> {
        self.request_refresh(false)
    }

    /// 一次刷新同时覆盖内核清单、dsh-tui 清单与共享配置状态。
    pub fn request_refresh(&mut self, silent: bool) -> Vec<PendingWork> {
        let mut work = Vec::new();
        let loc = self.locale;
        if !self.refresh_in_flight {
            self.refresh_in_flight = true;
            if !silent {
                for kind in [QueryKind::Core, QueryKind::Plugin, QueryKind::Tui] {
                    self.reset_details(
                        kind,
                        tr(
                            loc,
                            "状态已刷新，请重新查看兼容声明。",
                            "狀態已重新整理，請重新檢視相容聲明。",
                            "Status refreshed; load compatibility details again.",
                        ),
                    );
                }
            }
            work.push(PendingWork {
                kind: WorkKind::Refresh { silent },
                request: Request::Status,
            });
        }
        if !self.tui_refresh_in_flight {
            self.tui_refresh_in_flight = true;
            work.push(PendingWork {
                kind: WorkKind::TuiRefresh { silent },
                request: Request::TuiInventory,
            });
        }
        if !self.shared_refresh_in_flight {
            self.shared_refresh_in_flight = true;
            work.push(PendingWork {
                kind: WorkKind::SharedRefresh,
                request: Request::SharedConfigStatus,
            });
        }
        work
    }

    pub fn can_open_normal(&self) -> bool {
        !self.busy && self.state.as_ref().and_then(|s| s.core.as_ref()).is_some()
    }

    pub fn can_open_safe(&self) -> bool {
        !self.busy && self.state.as_ref().and_then(|s| s.core.as_ref()).is_some()
    }

    pub fn can_stop_normal(&self) -> bool {
        !self.busy && self.state.as_ref().map(|s| s.normal_running).unwrap_or(false)
    }

    pub fn can_stop_safe(&self) -> bool {
        !self.busy && self.state.as_ref().map(|s| s.safe_running).unwrap_or(false)
    }

    pub fn can_launch_tui(&self) -> bool {
        !self.busy
            && self
                .tui
                .as_ref()
                .map(|t| t.current.is_some())
                .unwrap_or(false)
    }

    pub fn can_run_doctor(&self) -> bool {
        !self.busy && !matches!(self.doctor, DoctorView::Loading)
    }

    pub fn can_switch_selected_tui(&self) -> bool {
        !self.busy
            && self
                .tui
                .as_ref()
                .and_then(|t| t.versions.get(self.managed_index))
                .map(|v| !v.current)
                .unwrap_or(false)
    }

    pub fn can_uninstall_selected_tui(&self) -> bool {
        !self.busy
            && self
                .tui
                .as_ref()
                .and_then(|t| t.versions.get(self.managed_index))
                .map(|v| v.can_uninstall && !v.current)
                .unwrap_or(false)
    }

    pub fn can_align_tui_to_profile(&self) -> bool {
        !self.busy
            && self
                .tui
                .as_ref()
                .and_then(|t| t.profile_version.as_ref())
                .is_some()
    }

    pub fn can_align_tui_to_launcher(&self) -> bool {
        !self.busy && self.tui.as_ref().map(|t| t.current.is_some()).unwrap_or(false)
    }

    pub fn can_install_tui(&self) -> bool {
        !self.busy
    }

    pub fn can_switch_selected_core(&self) -> bool {
        !self.busy
            && self
                .state
                .as_ref()
                .and_then(|s| s.cores.get(self.core_index))
                .map(|c| !c.current)
                .unwrap_or(false)
    }

    pub fn can_uninstall_selected_core(&self) -> bool {
        !self.busy
            && self
                .state
                .as_ref()
                .and_then(|s| s.cores.get(self.core_index))
                .map(|c| c.can_uninstall && !c.current)
                .unwrap_or(false)
    }

    pub fn can_install_plugin(&self) -> bool {
        !self.busy && !self.selected_profile.is_empty()
    }

    pub fn start_mutation(&mut self, request: Request, message: &str) -> Option<PendingWork> {
        if self.busy {
            return None;
        }
        let loc = self.locale;
        self.busy = true;
        self.input_mode = InputMode::Normal;
        self.set_notice(message, NoticeKind::Busy);
        for kind in [QueryKind::Core, QueryKind::Plugin, QueryKind::Tui] {
            let q = self.query_mut(kind);
            q.list_gen += 1;
            q.loading_list = false;
            self.reset_details(
                kind,
                tr(
                    loc,
                    "安装状态可能变化，请重新查看兼容声明。",
                    "安裝狀態可能已變更，請重新檢視相容聲明。",
                    "Installation state may have changed; reload compatibility details.",
                ),
            );
        }
        Some(PendingWork {
            kind: WorkKind::Mutation(request.clone()),
            request,
        })
    }

    fn query_package(&self, kind: QueryKind) -> String {
        match kind {
            QueryKind::Core => CORE.to_string(),
            QueryKind::Plugin => self.plugin_name_input.trim().to_string(),
            QueryKind::Tui => TUI_PACKAGE.to_string(),
        }
    }

    pub fn fetch_versions(&mut self, kind: QueryKind) -> Option<PendingWork> {
        if self.busy || self.query(kind).loading_list {
            return None;
        }
        let loc = self.locale;
        let name = self.query_package(kind);
        self.reset_versions(kind);
        let q = self.query_mut(kind);
        q.list_gen += 1;
        let gen = q.list_gen;
        q.loading_list = true;
        q.version_status = tr(loc, "查询中…", "查詢中…", "Fetching…").into();
        Some(PendingWork {
            kind: WorkKind::FetchVersions {
                kind,
                gen,
                package: name.clone(),
            },
            request: Request::Versions { package: name },
        })
    }

    pub fn load_details(&mut self, kind: QueryKind) -> Option<PendingWork> {
        if self.busy {
            return None;
        }
        let loc = self.locale;
        let q_ro = self.query(kind);
        if q_ro.loading_list || q_ro.loading_detail {
            return None;
        }
        let name = self.query_package(kind);
        let version = q_ro.version_input.trim().to_string();
        let q = self.query_mut(kind);
        q.detail_gen += 1;
        let gen = q.detail_gen;
        q.loading_detail = true;
        q.compat_cursor = 0;
        q.compat_scroll = 0;
        q.compat_max_scroll = 0;
        q.expanded_plugins.clear();
        q.show_other_peers = false;
        q.compat = CompatView::Loading(trf!(
            loc,
            "正在读取 {name} @ {version} 的兼容声明…",
            "正在讀取 {name} @ {version} 的相容聲明…",
            "Loading compatibility metadata for {name} @ {version}…"
        ));
        if kind == QueryKind::Tui {
            self.doctor_show = false;
        }
        Some(PendingWork {
            kind: WorkKind::LoadDetails {
                kind,
                gen,
                package: name.clone(),
                version: version.clone(),
            },
            request: Request::VersionInfo {
                package: name,
                version,
            },
        })
    }

    pub fn select_published_version(&mut self, kind: QueryKind, idx: usize) -> Option<PendingWork> {
        let ver = self.query(kind).versions.get(idx).cloned()?;
        let q = self.query_mut(kind);
        q.selected_idx = idx;
        q.list_state.select(Some(idx));
        q.version_input = ver;
        q.loading_detail = false;
        self.load_details(kind)
    }

    pub fn current_profile(&self) -> Option<&dsh_core::ProfileEntry> {
        let state = self.state.as_ref()?;
        state
            .profiles
            .iter()
            .find(|p| p.name == self.selected_profile)
            .or_else(|| state.profiles.first())
    }

    pub fn selected_plugin(&self) -> Option<&dsh_core::PluginEntry> {
        self.current_profile()
            .and_then(|p| p.plugins.get(self.plugin_index))
    }

    /// dsh-tui 受保护：禁用移除/停用/同步，提示前往页签 3。
    pub fn selected_plugin_protected(&self) -> bool {
        self.selected_plugin()
            .map(|pl| pl.name == TUI_PACKAGE)
            .unwrap_or(false)
    }

    pub fn sync_target_profile(&self) -> Option<&'static str> {
        match self.selected_profile.as_str() {
            "web" => Some("dsh-tui"),
            "dsh-tui" => Some("web"),
            _ => None,
        }
    }

    fn apply_inventory(&mut self, inv: Inventory) {
        let first_load = self.state.is_none();
        let prev_profile = self.selected_profile.clone();

        if inv.profiles.iter().any(|p| p.name == prev_profile) {
            self.selected_profile = prev_profile;
        } else if inv.profiles.iter().any(|p| p.name == "web") {
            self.selected_profile = "web".into();
        } else if let Some(first) = inv.profiles.first() {
            self.selected_profile = first.name.clone();
        } else {
            self.selected_profile.clear();
        }

        if inv.cores.is_empty() {
            self.core_index = 0;
        } else if self.core_index >= inv.cores.len() {
            self.core_index = inv.cores.len() - 1;
        }

        let plugin_len = inv
            .profiles
            .iter()
            .find(|p| p.name == self.selected_profile)
            .map(|p| p.plugins.len())
            .unwrap_or(0);
        if plugin_len == 0 {
            self.plugin_index = 0;
        } else if self.plugin_index >= plugin_len {
            self.plugin_index = plugin_len - 1;
        }

        let has_core = inv.core.is_some();
        let loc = self.locale;
        self.state = Some(inv);
        if first_load && !self.busy {
            self.set_notice(
                if has_core {
                    tr(loc, "管理器已就绪。", "管理器已就緒。", "Manager ready.")
                } else {
                    tr(
                        loc,
                        "管理器已就绪；安装内核后即可启动。",
                        "管理器已就緒；安裝核心後即可啟動。",
                        "Manager ready; install a kernel to launch.",
                    )
                },
                NoticeKind::Info,
            );
        }
    }

    fn apply_tui_inventory(&mut self, inv: TuiInventory) {
        let len = inv.versions.len();
        if len == 0 {
            self.managed_index = 0;
        } else if self.managed_index >= len {
            self.managed_index = len - 1;
        }
        self.tui = Some(inv);
    }

    fn startup_follow_up(&mut self) -> Vec<PendingWork> {
        let mut follow_up = Vec::new();
        if self.startup_dispatched {
            return follow_up;
        }
        self.startup_dispatched = true;
        let Some(mode) = self.startup_mode.clone() else {
            return follow_up;
        };
        let loc = self.locale;
        let work = match mode.as_str() {
            "normal" => self.start_mutation(
                Request::OpenNormal,
                tr(
                    loc,
                    "正在打开 普通模式…",
                    "正在開啟 一般模式…",
                    "Opening normal mode…",
                ),
            ),
            "safe" => self.start_mutation(
                Request::OpenSafe,
                tr(loc, "正在打开 安全模式…", "正在開啟 安全模式…", "Opening safe mode…"),
            ),
            "tui" => self.start_mutation(
                Request::PrepareTuiLaunch { safe: false },
                tr(
                    loc,
                    "正在交接终端给 dsh-tui（前台运行）…",
                    "正在交接終端給 dsh-tui（前景執行）…",
                    "Handing off terminal to dsh-tui (foreground)…",
                ),
            ),
            "safe-tui" => self.start_mutation(
                Request::PrepareTuiLaunch { safe: true },
                tr(
                    loc,
                    "正在交接终端给 dsh-tui 安全模式…",
                    "正在交接終端給 dsh-tui 安全模式…",
                    "Handing off terminal to dsh-tui safe mode…",
                ),
            ),
            _ => None,
        };
        if let Some(work) = work {
            follow_up.push(work);
        }
        follow_up
    }

    pub fn handle_work_event(&mut self, event: WorkEvent) -> Vec<PendingWork> {
        let mut follow_up = Vec::new();
        let loc = self.locale;
        match event {
            WorkEvent::WebViewError(err) => {
                self.set_notice(err, NoticeKind::Error);
            }
            WorkEvent::TuiExited { safe, code, error } => {
                self.busy = false;
                let label = if safe {
                    tr(loc, "dsh-tui 安全模式", "dsh-tui 安全模式", "dsh-tui safe mode")
                } else {
                    "dsh-tui"
                };
                match error {
                    Some(err) => self.set_notice(
                        trf!(
                            loc,
                            "{label} 交接失败：{err}",
                            "{label} 交接失敗：{err}",
                            "{label} handoff failed: {err}"
                        ),
                        NoticeKind::Error,
                    ),
                    None => {
                        let exit = match code {
                            Some(code) => trf!(
                                loc,
                                "退出码 {code}",
                                "結束代碼 {code}",
                                "exit code {code}"
                            ),
                            None => tr(
                                loc,
                                "被信号终止",
                                "遭訊號終止",
                                "terminated by signal",
                            )
                            .into(),
                        };
                        self.set_notice(
                            trf!(
                                loc,
                                "{label} 已退出（{exit}），终端已恢复。",
                                "{label} 已結束（{exit}），終端已還原。",
                                "{label} exited ({exit}); terminal restored."
                            ),
                            if code == Some(0) {
                                NoticeKind::Success
                            } else {
                                NoticeKind::Info
                            },
                        );
                    }
                }
                follow_up.extend(self.request_refresh(true));
            }
            WorkEvent::Completed { kind, result } => match kind {
                WorkKind::Refresh { silent } => {
                    self.refresh_in_flight = false;
                    match result {
                        Ok(Response::Inventory(inv)) => {
                            self.apply_inventory(inv);
                            follow_up.extend(self.startup_follow_up());
                        }
                        Ok(_) => {}
                        Err(err) => {
                            if !silent {
                                self.set_notice(err, NoticeKind::Error);
                            }
                        }
                    }
                }
                WorkKind::TuiRefresh { silent } => {
                    self.tui_refresh_in_flight = false;
                    match result {
                        Ok(Response::TuiInventory(inv)) => self.apply_tui_inventory(inv),
                        Ok(_) => {}
                        Err(err) => {
                            if !silent {
                                self.set_notice(
                                    trf!(
                                        loc,
                                        "读取 dsh-tui 状态失败：{err}",
                                        "讀取 dsh-tui 狀態失敗：{err}",
                                        "Failed to load dsh-tui status: {err}"
                                    ),
                                    NoticeKind::Error,
                                );
                            }
                        }
                    }
                }
                WorkKind::SharedRefresh => {
                    self.shared_refresh_in_flight = false;
                    match result {
                        Ok(Response::SharedConfig(report)) => self.shared = Some(report),
                        Ok(_) => {}
                        Err(err) => {
                            self.set_notice(
                                trf!(
                                    loc,
                                    "读取共享配置状态失败：{err}",
                                    "讀取共用設定狀態失敗：{err}",
                                    "Failed to load shared config status: {err}"
                                ),
                                NoticeKind::Error,
                            );
                        }
                    }
                }
                WorkKind::Mutation(_) => {
                    self.busy = false;
                    match result {
                        Ok(Response::Message(m)) => self.set_notice(m.message, NoticeKind::Success),
                        Ok(Response::Open(_)) => self.set_notice(
                            tr(
                                loc,
                                "已打开 DeepSeek Harness。",
                                "已開啟 DeepSeek Harness。",
                                "Opened DeepSeek Harness.",
                            ),
                            NoticeKind::Success,
                        ),
                        Ok(Response::TuiLaunch(_)) => self.set_notice(
                            tr(
                                loc,
                                "终端已交接给 dsh-tui（前台运行），退出后自动返回管理界面。",
                                "終端已交接給 dsh-tui（前景執行），結束後自動返回管理介面。",
                                "Terminal handed off to dsh-tui (foreground); returns to manager on exit.",
                            ),
                            NoticeKind::Info,
                        ),
                        Ok(_) => self.set_notice(
                            tr(loc, "操作完成。", "操作完成。", "Done."),
                            NoticeKind::Success,
                        ),
                        Err(err) => self.set_notice(err, NoticeKind::Error),
                    }
                    follow_up.extend(self.request_refresh(true));
                }
                WorkKind::Doctor { gen } => {
                    if self.doctor_gen != gen {
                        return follow_up;
                    }
                    match result {
                        Ok(Response::TuiDoctor(report)) => {
                            self.doctor = DoctorView::Loaded(report);
                            self.doctor_show = true;
                            self.report_scroll = 0;
                        }
                        Ok(_) => {
                            self.doctor = DoctorView::Error(
                                tr(
                                    loc,
                                    "诊断返回了意外结果。",
                                    "診斷傳回了非預期結果。",
                                    "Diagnostics returned an unexpected response.",
                                )
                                .into(),
                            );
                        }
                        Err(err) => {
                            self.doctor = DoctorView::Error(err);
                            self.doctor_show = true;
                        }
                    }
                }
                WorkKind::FetchVersions {
                    kind,
                    gen,
                    package,
                } => {
                    if self.query(kind).list_gen != gen {
                        return follow_up;
                    }
                    match result {
                        Ok(Response::Versions(VersionsResult { versions, tags, .. })) => {
                            if versions.is_empty() {
                                let q = self.query_mut(kind);
                                q.loading_list = false;
                                q.version_status =
                                    tr(loc, "获取失败，可重试", "取得失敗，可重試", "Fetch failed; retry")
                                        .into();
                                q.compat = CompatView::Message {
                                    text: tr(
                                        loc,
                                        "此包没有可用的已发布版本。",
                                        "此套件沒有可用的已發佈版本。",
                                        "No published versions available for this package.",
                                    )
                                    .into(),
                                    is_error: true,
                                };
                                self.set_notice(
                                    tr(
                                        loc,
                                        "获取版本失败：此包没有可用的已发布版本。",
                                        "取得版本失敗：此套件沒有可用的已發佈版本。",
                                        "Failed to fetch versions: no published versions available.",
                                    ),
                                    NoticeKind::Error,
                                );
                                return follow_up;
                            }
                            let previous = self.query(kind).version_input.trim().to_string();
                            let current = match kind {
                                QueryKind::Core => self
                                    .state
                                    .as_ref()
                                    .and_then(|s| s.core.as_ref())
                                    .map(|c| c.version.clone()),
                                QueryKind::Plugin => self.current_profile().and_then(|p| {
                                    p.plugins
                                        .iter()
                                        .find(|pl| pl.name == package)
                                        .and_then(|pl| pl.version.clone())
                                }),
                                QueryKind::Tui => self.tui.as_ref().and_then(|t| {
                                    t.current
                                        .as_ref()
                                        .map(|c| c.version.clone())
                                        .or_else(|| t.profile_version.clone())
                                }),
                            };
                            let latest = tags.get("latest").cloned();
                            let chosen = [Some(previous), current, latest, versions.first().cloned()]
                                .into_iter()
                                .flatten()
                                .find(|v| !v.is_empty() && versions.iter().any(|item| item == v))
                                .unwrap_or_else(|| versions[0].clone());
                            let selected_idx = versions
                                .iter()
                                .position(|v| v == &chosen)
                                .unwrap_or(0);
                            let count = versions.len();
                            {
                                let q = self.query_mut(kind);
                                q.package = package.clone();
                                q.versions = versions;
                                q.tags = tags;
                                q.selected_idx = selected_idx;
                                q.list_state.select(Some(selected_idx));
                                q.version_input = chosen;
                                q.version_status = trf!(
                                    loc,
                                    "共 {count} 个版本，按版本号从新到旧",
                                    "共 {count} 個版本，依版本號由新到舊",
                                    "{count} version(s), newest first"
                                );
                                q.loading_list = false;
                            }
                            self.set_notice(
                                trf!(
                                    loc,
                                    "已获取 {package} 的 {count} 个版本，请在列表中选择。",
                                    "已取得 {package} 的 {count} 個版本，請在清單中選擇。",
                                    "Fetched {count} version(s) of {package}; select one from the list."
                                ),
                                NoticeKind::Success,
                            );
                            if let Some(work) = self.load_details(kind) {
                                follow_up.push(work);
                            }
                        }
                        Ok(_) => {
                            let q = self.query_mut(kind);
                            q.loading_list = false;
                        }
                        Err(err) => {
                            let q = self.query_mut(kind);
                            q.loading_list = false;
                            q.version_status =
                                tr(loc, "获取失败，可重试", "取得失敗，可重試", "Fetch failed; retry")
                                    .into();
                            q.compat = CompatView::Message {
                                text: err.clone(),
                                is_error: true,
                            };
                            self.set_notice(
                                trf!(
                                    loc,
                                    "获取版本失败：{err}",
                                    "取得版本失敗：{err}",
                                    "Failed to fetch versions: {err}"
                                ),
                                NoticeKind::Error,
                            );
                        }
                    }
                }
                WorkKind::LoadDetails { kind, gen, .. } => {
                    if self.query(kind).detail_gen != gen {
                        return follow_up;
                    }
                    let q = self.query_mut(kind);
                    q.loading_detail = false;
                    match result {
                        Ok(Response::VersionInfo(info)) => {
                            q.compat = CompatView::Loaded(info);
                        }
                        Ok(_) => {}
                        Err(err) => {
                            q.compat = CompatView::Message {
                                text: trf!(
                                    loc,
                                    "读取兼容声明失败：{err}",
                                    "讀取相容聲明失敗：{err}",
                                    "Failed to load compatibility metadata: {err}"
                                ),
                                is_error: true,
                            };
                        }
                    }
                }
            },
        }
        follow_up
    }

    pub fn edit_char(&mut self, field: EditField, ch: char) {
        match field {
            EditField::CoreVersion => {
                self.core_query.version_input.push(ch);
                self.sync_typed_version(QueryKind::Core);
            }
            EditField::PluginVersion => {
                self.plugin_query.version_input.push(ch);
                self.sync_typed_version(QueryKind::Plugin);
            }
            EditField::TuiVersion => {
                self.tui_query.version_input.push(ch);
                self.sync_typed_version(QueryKind::Tui);
            }
            EditField::PluginPackage => {
                self.plugin_name_input.push(ch);
                self.reset_versions(QueryKind::Plugin);
                self.plugin_query.version_input.clear();
            }
        }
    }

    pub fn edit_backspace(&mut self, field: EditField) {
        match field {
            EditField::CoreVersion => {
                self.core_query.version_input.pop();
                self.sync_typed_version(QueryKind::Core);
            }
            EditField::PluginVersion => {
                self.plugin_query.version_input.pop();
                self.sync_typed_version(QueryKind::Plugin);
            }
            EditField::TuiVersion => {
                self.tui_query.version_input.pop();
                self.sync_typed_version(QueryKind::Tui);
            }
            EditField::PluginPackage => {
                self.plugin_name_input.pop();
                self.reset_versions(QueryKind::Plugin);
                self.plugin_query.version_input.clear();
            }
        }
    }

    pub fn set_field_value(&mut self, field: EditField, value: impl Into<String>) {
        let value = value.into();
        match field {
            EditField::CoreVersion => {
                self.core_query.version_input = value;
                self.sync_typed_version(QueryKind::Core);
            }
            EditField::PluginVersion => {
                self.plugin_query.version_input = value;
                self.sync_typed_version(QueryKind::Plugin);
            }
            EditField::TuiVersion => {
                self.tui_query.version_input = value;
                self.sync_typed_version(QueryKind::Tui);
            }
            EditField::PluginPackage => {
                self.plugin_name_input = value;
                self.reset_versions(QueryKind::Plugin);
                self.plugin_query.version_input.clear();
            }
        }
    }

    fn sync_typed_version(&mut self, kind: QueryKind) {
        let loc = self.locale;
        let typed = self.query(kind).version_input.trim().to_string();
        if let Some(idx) = self.query(kind).versions.iter().position(|v| v == &typed) {
            let q = self.query_mut(kind);
            q.selected_idx = idx;
            q.list_state.select(Some(idx));
        }
        self.reset_details(
            kind,
            tr(
                loc,
                "版本已变化，请查看此版本的兼容声明。",
                "版本已變更，請檢視此版本的相容聲明。",
                "Version changed; load compatibility details for this version.",
            ),
        );
    }

    pub fn switch_tab(&mut self, tab: Tab) {
        self.tab = tab;
        self.input_mode = InputMode::Normal;
    }

    pub fn action_open_normal(&mut self) -> Option<PendingWork> {
        if !self.can_open_normal() {
            return None;
        }
        let msg = tr(
            self.locale,
            "正在连接普通后端…管理页面会保持可用。",
            "正在連線一般後端…管理介面會保持可用。",
            "Connecting to normal backend… manager remains usable.",
        );
        self.start_mutation(Request::OpenNormal, msg)
    }

    pub fn action_open_safe(&mut self) -> Option<PendingWork> {
        if !self.can_open_safe() {
            return None;
        }
        let msg = tr(
            self.locale,
            "正在启动安全模式…首次启动可能需要一些时间。",
            "正在啟動安全模式…首次啟動可能需要一些時間。",
            "Starting safe mode… first launch may take a moment.",
        );
        self.start_mutation(Request::OpenSafe, msg)
    }

    pub fn action_stop_normal(&mut self) -> Option<PendingWork> {
        if !self.can_stop_normal() {
            return None;
        }
        let msg = tr(
            self.locale,
            "正在停止普通后端…",
            "正在停止一般後端…",
            "Stopping normal backend…",
        );
        self.start_mutation(Request::StopNormal, msg)
    }

    pub fn action_stop_safe(&mut self) -> Option<PendingWork> {
        if !self.can_stop_safe() {
            return None;
        }
        let msg = tr(
            self.locale,
            "正在停止安全模式…",
            "正在停止安全模式…",
            "Stopping safe mode…",
        );
        self.start_mutation(Request::StopSafe, msg)
    }

    pub fn action_toggle_open_mode(&mut self) {
        self.open_mode = self.open_mode.next();
        let mode_label = self.open_mode.label_for(self.locale);
        self.set_notice(
            trf!(
                self.locale,
                "Web 打开方式已切换为：{mode_label}。",
                "Web 開啟方式已切換為：{mode_label}。",
                "Web open mode switched to: {mode_label}."
            ),
            NoticeKind::Info,
        );
    }

    pub fn action_launch_tui(&mut self, safe: bool) -> Option<PendingWork> {
        if !self.can_launch_tui() {
            return None;
        }
        let msg = if safe {
            tr(
                self.locale,
                "正在交接终端给 dsh-tui 安全模式（隔离 DSH_HOME）…",
                "正在交接終端給 dsh-tui 安全模式（隔離 DSH_HOME）…",
                "Handing off terminal to dsh-tui safe mode (isolated DSH_HOME)…",
            )
        } else {
            tr(
                self.locale,
                "正在交接终端给 dsh-tui（前台运行）…",
                "正在交接終端給 dsh-tui（前景執行）…",
                "Handing off terminal to dsh-tui (foreground)…",
            )
        };
        self.start_mutation(Request::PrepareTuiLaunch { safe }, msg)
    }

    pub fn action_run_doctor(&mut self) -> Option<PendingWork> {
        if !self.can_run_doctor() {
            return None;
        }
        self.doctor_gen += 1;
        let gen = self.doctor_gen;
        self.doctor = DoctorView::Loading;
        self.doctor_show = true;
        self.report_scroll = 0;
        self.set_notice(
            tr(
                self.locale,
                "正在运行 dsh-tui 诊断…",
                "正在執行 dsh-tui 診斷…",
                "Running dsh-tui diagnostics…",
            ),
            NoticeKind::Info,
        );
        Some(PendingWork {
            kind: WorkKind::Doctor { gen },
            request: Request::TuiDoctor,
        })
    }

    pub fn action_switch_selected_core(&mut self) -> Option<PendingWork> {
        if self.busy {
            return None;
        }
        let core = self
            .state
            .as_ref()
            .and_then(|s| s.cores.get(self.core_index))
            .filter(|c| !c.current)
            .cloned()?;
        let msg = tr(
            self.locale,
            "正在切换内核…",
            "正在切換核心…",
            "Switching kernel…",
        );
        self.start_mutation(
            Request::SwitchCore {
                version: core.version,
                entry: Some(core.entry),
            },
            msg,
        )
    }

    pub fn action_prompt_uninstall_selected_core(&mut self) {
        if self.busy {
            return;
        }
        if let Some(core) = self
            .state
            .as_ref()
            .and_then(|s| s.cores.get(self.core_index))
        {
            if core.can_uninstall && !core.current {
                self.input_mode = InputMode::ConfirmUninstallCore {
                    version: core.version.clone(),
                    entry: core.entry.clone(),
                    uninstall_path: core.uninstall_path.clone().unwrap_or_default(),
                };
            }
        }
    }

    pub fn action_confirm_uninstall(&mut self) -> Option<PendingWork> {
        if let InputMode::ConfirmUninstallCore { version, entry, .. } = self.input_mode.clone() {
            let msg = trf!(
                self.locale,
                "正在卸载内核 {version}…",
                "正在解除安裝核心 {version}…",
                "Uninstalling kernel {version}…"
            );
            self.start_mutation(Request::UninstallCore { version, entry }, &msg)
        } else {
            None
        }
    }

    pub fn action_install_core(&mut self) -> Option<PendingWork> {
        if self.busy {
            return None;
        }
        let version = self.core_query.version_input.trim().to_string();
        let msg = tr(
            self.locale,
            "正在下载、校验和安装内核。当前内核会在新版本安装成功后才切换，可在操作日志查看进度。",
            "正在下載、驗證並安裝核心。目前核心會在新版本安裝成功後才切換，可在操作日誌檢視進度。",
            "Downloading, verifying, and installing kernel. Active kernel switches only after success; check Logs for progress.",
        );
        self.start_mutation(Request::InstallCore { version }, msg)
    }

    pub fn action_switch_selected_tui(&mut self) -> Option<PendingWork> {
        if self.busy {
            return None;
        }
        let entry = self
            .tui
            .as_ref()
            .and_then(|t| t.versions.get(self.managed_index))
            .filter(|v| !v.current)
            .cloned()?;
        let msg = tr(
            self.locale,
            "正在切换 dsh-tui 版本（profile 同步更新）…",
            "正在切換 dsh-tui 版本（profile 同步更新）…",
            "Switching dsh-tui version (syncing profile)…",
        );
        self.start_mutation(
            Request::SwitchTui {
                version: entry.version,
                entry: Some(entry.entry),
            },
            msg,
        )
    }

    pub fn action_prompt_uninstall_selected_tui(&mut self) {
        if self.busy {
            return;
        }
        if let Some(entry) = self
            .tui
            .as_ref()
            .and_then(|t| t.versions.get(self.managed_index))
        {
            if entry.can_uninstall && !entry.current {
                self.input_mode = InputMode::ConfirmUninstallTui {
                    version: entry.version.clone(),
                    entry: entry.entry.clone(),
                    uninstall_path: entry.uninstall_path.clone().unwrap_or_default(),
                };
            }
        }
    }

    pub fn action_confirm_uninstall_tui(&mut self) -> Option<PendingWork> {
        if let InputMode::ConfirmUninstallTui { version, entry, .. } = self.input_mode.clone() {
            let msg = trf!(
                self.locale,
                "正在卸载 dsh-tui {version}…",
                "正在解除安裝 dsh-tui {version}…",
                "Uninstalling dsh-tui {version}…"
            );
            self.start_mutation(Request::UninstallTui { version, entry }, &msg)
        } else {
            None
        }
    }

    pub fn action_align_tui_to_profile(&mut self) -> Option<PendingWork> {
        if !self.can_align_tui_to_profile() {
            return None;
        }
        let version = self.tui.as_ref()?.profile_version.clone()?;
        // 已对齐当前启动器时免操作；本机已有该托管版本时只切换软链接，
        // 不走网络重装；其余情况才安装。
        let already_aligned = self
            .tui
            .as_ref()
            .and_then(|t| t.current.as_ref())
            .map(|c| c.version == version)
            .unwrap_or(false);
        if already_aligned {
            self.set_notice(
                trf!(
                    self.locale,
                    "已对齐：启动器与 profile 均为 dsh-tui {version}，无需操作。",
                    "已對齊：啟動器與 profile 均為 dsh-tui {version}，無需操作。",
                    "Already aligned: launcher and profile are both dsh-tui {version}."
                ),
                NoticeKind::Info,
            );
            return None;
        }
        let local_entry = self.tui.as_ref().and_then(|t| {
            t.versions
                .iter()
                .find(|v| v.version == version && !v.current)
                .map(|v| v.entry.clone())
        });
        match local_entry {
            Some(entry) => {
                let msg = tr(
                    self.locale,
                    "正在把全局启动器对齐到 profile 版本（切换到本机已有版本）…",
                    "正在將全域啟動器對齊至 profile 版本（切換至本機既有版本）…",
                    "Aligning launcher to profile version (switching to local copy)…",
                );
                self.start_mutation(
                    Request::SwitchTui {
                        version,
                        entry: Some(entry),
                    },
                    msg,
                )
            }
            None => {
                let msg = tr(
                    self.locale,
                    "正在把全局启动器对齐到 profile 版本…",
                    "正在將全域啟動器對齊至 profile 版本…",
                    "Aligning launcher to profile version…",
                );
                self.start_mutation(Request::InstallTui { version }, msg)
            }
        }
    }

    pub fn action_align_tui_to_launcher(&mut self) -> Option<PendingWork> {
        if !self.can_align_tui_to_launcher() {
            return None;
        }
        let msg = tr(
            self.locale,
            "正在把 profile 对齐到当前启动器版本…",
            "正在將 profile 對齊至目前啟動器版本…",
            "Aligning profile to active launcher version…",
        );
        self.start_mutation(Request::AlignTui, msg)
    }

    pub fn action_install_tui(&mut self) -> Option<PendingWork> {
        if !self.can_install_tui() {
            return None;
        }
        let version = self.tui_query.version_input.trim().to_string();
        let msg = tr(
            self.locale,
            "正在安装 dsh-tui：同步更新 profile 与全局启动器（dsh-tui / dst），可在操作日志查看进度。",
            "正在安裝 dsh-tui：同步更新 profile 與全域啟動器（dsh-tui / dst），可在操作日誌檢視進度。",
            "Installing dsh-tui: updating profile and global launchers (dsh-tui / dst); see Logs for progress.",
        );
        self.start_mutation(Request::InstallTui { version }, msg)
    }

    pub fn action_cycle_profile(&mut self) {
        if self.busy {
            return;
        }
        if let Some(ref state) = self.state {
            if !state.profiles.is_empty() {
                let cur = state
                    .profiles
                    .iter()
                    .position(|p| p.name == self.selected_profile)
                    .unwrap_or(0);
                let next = (cur + 1) % state.profiles.len();
                self.selected_profile = state.profiles[next].name.clone();
                self.plugin_index = 0;
            }
        }
    }

    pub fn action_view_switch_selected_plugin(&mut self) -> Option<PendingWork> {
        if self.busy {
            return None;
        }
        if self.selected_plugin_protected() {
            self.protected_notice();
            return None;
        }
        let plugin = self
            .current_profile()
            .and_then(|p| p.plugins.get(self.plugin_index))
            .filter(|pl| !pl.local)
            .cloned()?;
        self.plugin_name_input = plugin.name;
        self.plugin_query.version_input = plugin.version.unwrap_or_default();
        self.plugin_focus = PluginFocus::Versions;
        self.fetch_versions(QueryKind::Plugin)
    }

    fn protected_notice(&mut self) {
        self.set_notice(
            tr(
                self.locale,
                "dsh-tui 是受保护组件：请前往页签 3 安装、对齐或卸载。",
                "dsh-tui 是受保護元件：請前往分頁 3 安裝、對齊或解除安裝。",
                "dsh-tui is protected: go to Tab 3 to install, align, or uninstall it.",
            ),
            NoticeKind::Info,
        );
    }

    pub fn action_toggle_selected_plugin(&mut self) -> Option<PendingWork> {
        if self.busy {
            return None;
        }
        if self.selected_plugin_protected() {
            self.protected_notice();
            return None;
        }
        let (profile, plugin) = self.current_profile().and_then(|p| {
            p.plugins
                .get(self.plugin_index)
                .map(|pl| (p.name.clone(), pl.clone()))
        })?;
        let msg = tr(
            self.locale,
            "正在更新插件启用状态…",
            "正在更新外掛啟用狀態…",
            "Updating plugin enabled state…",
        );
        self.start_mutation(
            Request::PluginToggle {
                profile,
                package: plugin.name,
                enabled: !plugin.enabled,
            },
            msg,
        )
    }

    pub fn action_prompt_remove_selected_plugin(&mut self) {
        if self.busy {
            return;
        }
        if self.selected_plugin_protected() {
            self.protected_notice();
            return None.unwrap_or(());
        }
        if let Some((profile, plugin)) = self.current_profile().and_then(|p| {
            p.plugins
                .get(self.plugin_index)
                .map(|pl| (p.name.clone(), pl.name.clone()))
        }) {
            self.input_mode = InputMode::ConfirmRemovePlugin {
                profile,
                package: plugin,
            };
        }
    }

    pub fn action_confirm_remove_plugin(&mut self) -> Option<PendingWork> {
        if let InputMode::ConfirmRemovePlugin { profile, package } = self.input_mode.clone() {
            let msg = tr(
                self.locale,
                "正在移除插件…",
                "正在移除外掛…",
                "Removing plugin…",
            );
            self.start_mutation(Request::PluginRemove { profile, package }, msg)
        } else {
            None
        }
    }

    pub fn action_sync_selected_plugin(&mut self) -> Option<PendingWork> {
        if self.busy {
            return None;
        }
        if self.selected_plugin_protected() {
            self.protected_notice();
            return None;
        }
        let Some(to) = self.sync_target_profile() else {
            self.set_notice(
                tr(
                    self.locale,
                    "插件同步仅支持 web ↔ dsh-tui 两个前端 profile；请先用 [p] 切换。",
                    "外掛同步僅支援 web ↔ dsh-tui 兩個前端 profile；請先用 [p] 切換。",
                    "Plugin sync only supports web ↔ dsh-tui profiles; press [p] to switch first.",
                ),
                NoticeKind::Info,
            );
            return None;
        };
        let plugin = self.selected_plugin()?.clone();
        let from = self.selected_profile.clone();
        let msg = tr(
            self.locale,
            "正在把插件同步到另一前端 profile…普通后端将保持停止。",
            "正在將外掛同步至另一前端 profile…一般後端將保持停止。",
            "Syncing plugin to the other frontend profile… normal backend will remain stopped.",
        );
        self.start_mutation(
            Request::PluginSync {
                from_profile: from,
                to_profile: to.into(),
                package: plugin.name,
            },
            msg,
        )
    }

    pub fn action_toggle_selected_plugin_peers(&mut self) {
        if let Some((prof_name, plugin_name)) = self.current_profile().and_then(|p| {
            p.plugins
                .get(self.plugin_index)
                .map(|pl| (p.name.clone(), pl.name.clone()))
        }) {
            let key = format!("{prof_name}:{plugin_name}");
            if !self.expanded_installed_plugins.remove(&key) {
                self.expanded_installed_plugins.insert(key);
            }
        }
    }

    pub fn action_install_plugin(&mut self) -> Option<PendingWork> {
        if !self.can_install_plugin() {
            return None;
        }
        let req = Request::PluginInstall {
            profile: self.selected_profile.clone(),
            package: self.plugin_name_input.trim().to_string(),
            version: self.plugin_query.version_input.trim().to_string(),
        };
        let msg = tr(
            self.locale,
            "正在安装插件版本…普通后端将保持停止。",
            "正在安裝外掛版本…一般後端將保持停止。",
            "Installing plugin version… normal backend will remain stopped.",
        );
        self.start_mutation(req, msg)
    }

    pub fn action_prompt_shared(&mut self, action: SharedAction) {
        if self.busy {
            return;
        }
        let report = self.shared.as_ref();
        match action {
            SharedAction::Unify(_) => {}
            SharedAction::MergeDrift | SharedAction::Split => {
                if !report.map(|r| r.shared_exists).unwrap_or(false) {
                    self.set_notice(
                        tr(
                            self.locale,
                            "尚未整合共享配置；请先选择优先侧整合。",
                            "尚未整合共用設定；請先選擇優先側整合。",
                            "Shared config is not unified yet; unify with a priority side first.",
                        ),
                        NoticeKind::Info,
                    );
                    return;
                }
            }
        }
        self.input_mode = InputMode::ConfirmShared { action };
    }

    pub fn action_confirm_shared(&mut self) -> Option<PendingWork> {
        let InputMode::ConfirmShared { action } = self.input_mode.clone() else {
            return None;
        };
        let loc = self.locale;
        let (request, message) = match action {
            SharedAction::Unify(priority) => {
                self.shared_priority = priority;
                (
                    Request::UnifyProfileConfig { priority },
                    tr(
                        loc,
                        "正在整合共享配置…普通后端会先停止。",
                        "正在整合共用設定…一般後端會先停止。",
                        "Unifying shared config… normal backend will be stopped first.",
                    ),
                )
            }
            SharedAction::MergeDrift => (
                Request::UnifyProfileConfig {
                    priority: self.shared_priority,
                },
                tr(
                    loc,
                    "正在合并漂移项…普通后端会先停止。",
                    "正在合併漂移項…一般後端會先停止。",
                    "Merging drifted entries… normal backend will be stopped first.",
                ),
            ),
            SharedAction::Split => (
                Request::SplitProfileConfig,
                tr(
                    loc,
                    "正在拆回独立配置…",
                    "正在拆回獨立設定…",
                    "Splitting into separate configs…",
                ),
            ),
        };
        self.start_mutation(request, message)
    }

    pub fn handle_key(
        &mut self,
        code: crossterm::event::KeyCode,
        modifiers: crossterm::event::KeyModifiers,
    ) -> Vec<PendingWork> {
        use crossterm::event::{KeyCode, KeyModifiers};
        let mut work = Vec::new();

        if modifiers.contains(KeyModifiers::CONTROL) && code == KeyCode::Char('c') {
            self.should_quit = true;
            return work;
        }

        match self.input_mode.clone() {
            InputMode::Editing(field) => {
                match code {
                    KeyCode::Esc | KeyCode::Enter => {
                        self.input_mode = InputMode::Normal;
                    }
                    KeyCode::Backspace => {
                        self.edit_backspace(field);
                    }
                    KeyCode::Char(c) if !modifiers.contains(KeyModifiers::CONTROL) => {
                        self.edit_char(field, c);
                    }
                    _ => {}
                }
                return work;
            }
            InputMode::ConfirmUninstallCore { .. } => {
                match code {
                    KeyCode::Char('y' | 'Y') => {
                        if let Some(w) = self.action_confirm_uninstall() {
                            work.push(w);
                        }
                    }
                    KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                        self.input_mode = InputMode::Normal;
                    }
                    _ => {}
                }
                return work;
            }
            InputMode::ConfirmRemovePlugin { .. } => {
                match code {
                    KeyCode::Char('y' | 'Y') => {
                        if let Some(w) = self.action_confirm_remove_plugin() {
                            work.push(w);
                        }
                    }
                    KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                        self.input_mode = InputMode::Normal;
                    }
                    _ => {}
                }
                return work;
            }
            InputMode::ConfirmUninstallTui { .. } => {
                match code {
                    KeyCode::Char('y' | 'Y') => {
                        if let Some(w) = self.action_confirm_uninstall_tui() {
                            work.push(w);
                        }
                    }
                    KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                        self.input_mode = InputMode::Normal;
                    }
                    _ => {}
                }
                return work;
            }
            InputMode::ConfirmShared { .. } => {
                match code {
                    KeyCode::Char('y' | 'Y') => {
                        if let Some(w) = self.action_confirm_shared() {
                            work.push(w);
                        }
                    }
                    KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                        self.input_mode = InputMode::Normal;
                    }
                    _ => {}
                }
                return work;
            }
            InputMode::Normal => {}
        }

        match code {
            KeyCode::Char('q') => {
                self.should_quit = true;
                return work;
            }
            KeyCode::Char('1') => self.switch_tab(Tab::Launch),
            KeyCode::Char('2') => self.switch_tab(Tab::Kernel),
            KeyCode::Char('3') => self.switch_tab(Tab::Tui),
            KeyCode::Char('4') => self.switch_tab(Tab::Plugins),
            KeyCode::Char('5') => self.switch_tab(Tab::Logs),
            KeyCode::Char('L') => self.action_cycle_locale(),
            KeyCode::Char('R') | KeyCode::F(5) => {
                work.extend(self.request_refresh(false));
            }
            _ => match self.tab {
                Tab::Launch => self.handle_launch_key(code, &mut work),
                Tab::Kernel => self.handle_kernel_key(code, &mut work),
                Tab::Tui => self.handle_tui_key(code, &mut work),
                Tab::Plugins => self.handle_plugins_key(code, &mut work),
                Tab::Logs => self.handle_logs_key(code),
            },
        }
        work
    }

    fn handle_launch_key(&mut self, code: crossterm::event::KeyCode, work: &mut Vec<PendingWork>) {
        use crossterm::event::KeyCode;
        match code {
            KeyCode::Char('o') => {
                if let Some(w) = self.action_open_normal() {
                    work.push(w);
                }
            }
            KeyCode::Char('s') => {
                if let Some(w) = self.action_open_safe() {
                    work.push(w);
                }
            }
            KeyCode::Char('x') => {
                if let Some(w) = self.action_stop_normal() {
                    work.push(w);
                }
            }
            KeyCode::Char('k') => {
                if let Some(w) = self.action_stop_safe() {
                    work.push(w);
                }
            }
            KeyCode::Char('m') => self.action_toggle_open_mode(),
            KeyCode::Char('t') => {
                if let Some(w) = self.action_launch_tui(false) {
                    work.push(w);
                }
            }
            KeyCode::Char('u') => {
                if let Some(w) = self.action_launch_tui(true) {
                    work.push(w);
                }
            }
            KeyCode::Char('D') => {
                if let Some(w) = self.action_run_doctor() {
                    work.push(w);
                }
            }
            KeyCode::Char('j') => self.switch_tab(Tab::Tui),
            KeyCode::Char('g') => self.switch_tab(Tab::Kernel),
            _ => {}
        }
    }

    fn handle_kernel_key(&mut self, code: crossterm::event::KeyCode, work: &mut Vec<PendingWork>) {
        use crossterm::event::KeyCode;
        match code {
            KeyCode::Tab => {
                self.kernel_focus = match self.kernel_focus {
                    KernelFocus::Cores => KernelFocus::Versions,
                    KernelFocus::Versions => KernelFocus::Compat,
                    KernelFocus::Compat => KernelFocus::Cores,
                };
            }
            KeyCode::Char('e') if !self.busy => {
                self.input_mode = InputMode::Editing(EditField::CoreVersion);
            }
            KeyCode::Char('f') => {
                if let Some(w) = self.fetch_versions(QueryKind::Core) {
                    work.push(w);
                }
            }
            KeyCode::Char('v') => {
                if let Some(w) = self.load_details(QueryKind::Core) {
                    work.push(w);
                }
            }
            KeyCode::Char('i') => {
                if let Some(w) = self.action_install_core() {
                    work.push(w);
                }
            }
            KeyCode::Up => self.scroll_kernel_focus(-1, work),
            KeyCode::Down => self.scroll_kernel_focus(1, work),
            KeyCode::Enter => match self.kernel_focus {
                KernelFocus::Cores => {
                    if let Some(w) = self.action_switch_selected_core() {
                        work.push(w);
                    }
                }
                KernelFocus::Versions => {
                    if let Some(w) = self.load_details(QueryKind::Core) {
                        work.push(w);
                    }
                }
                KernelFocus::Compat => self.toggle_compat_item(QueryKind::Core),
            },
            KeyCode::Char(' ') if self.kernel_focus == KernelFocus::Compat => {
                self.toggle_compat_item(QueryKind::Core);
            }
            KeyCode::Char('d') => self.action_prompt_uninstall_selected_core(),
            _ => {}
        }
    }

    fn handle_tui_key(&mut self, code: crossterm::event::KeyCode, work: &mut Vec<PendingWork>) {
        use crossterm::event::KeyCode;
        match code {
            KeyCode::Tab => {
                self.tui_focus = match self.tui_focus {
                    TuiFocus::Managed => TuiFocus::Versions,
                    TuiFocus::Versions => TuiFocus::Report,
                    TuiFocus::Report => TuiFocus::Managed,
                };
            }
            KeyCode::Char('e') if !self.busy => {
                self.input_mode = InputMode::Editing(EditField::TuiVersion);
            }
            KeyCode::Char('f') => {
                if let Some(w) = self.fetch_versions(QueryKind::Tui) {
                    work.push(w);
                }
            }
            KeyCode::Char('v') => {
                if let Some(w) = self.load_details(QueryKind::Tui) {
                    work.push(w);
                }
            }
            KeyCode::Char('i') => {
                if let Some(w) = self.action_install_tui() {
                    work.push(w);
                }
            }
            KeyCode::Char('a') => {
                if let Some(w) = self.action_align_tui_to_profile() {
                    work.push(w);
                }
            }
            KeyCode::Char('A') => {
                if let Some(w) = self.action_align_tui_to_launcher() {
                    work.push(w);
                }
            }
            KeyCode::Char('D') => {
                if let Some(w) = self.action_run_doctor() {
                    work.push(w);
                }
            }
            KeyCode::Char('d') => self.action_prompt_uninstall_selected_tui(),
            KeyCode::Up => self.scroll_tui_focus(-1, work),
            KeyCode::Down => self.scroll_tui_focus(1, work),
            KeyCode::Enter => match self.tui_focus {
                TuiFocus::Managed => {
                    if let Some(w) = self.action_switch_selected_tui() {
                        work.push(w);
                    }
                }
                TuiFocus::Versions => {
                    if let Some(w) = self.load_details(QueryKind::Tui) {
                        work.push(w);
                    }
                }
                TuiFocus::Report => {
                    if matches!(self.doctor, DoctorView::Loaded(_)) {
                        self.doctor_show = !self.doctor_show;
                        self.report_scroll = 0;
                    }
                }
            },
            _ => {}
        }
    }

    fn scroll_kernel_focus(&mut self, delta: isize, work: &mut Vec<PendingWork>) {
        match self.kernel_focus {
            KernelFocus::Cores => self.step_core_index(delta),
            KernelFocus::Versions => self.step_version_index(QueryKind::Core, delta, work),
            KernelFocus::Compat => self.step_core_compat(delta),
        }
    }

    fn scroll_tui_focus(&mut self, delta: isize, work: &mut Vec<PendingWork>) {
        match self.tui_focus {
            TuiFocus::Managed => self.step_managed_index(delta),
            TuiFocus::Versions => self.step_version_index(QueryKind::Tui, delta, work),
            TuiFocus::Report => self.scroll_report(delta),
        }
    }

    fn step_core_index(&mut self, delta: isize) {
        let len = self.state.as_ref().map(|s| s.cores.len()).unwrap_or(0);
        if len > 0 {
            self.core_index = step_index(self.core_index, len, delta);
        }
    }

    fn step_managed_index(&mut self, delta: isize) {
        let len = self.tui.as_ref().map(|t| t.versions.len()).unwrap_or(0);
        if len > 0 {
            self.managed_index = step_index(self.managed_index, len, delta);
        }
    }

    fn step_version_index(&mut self, kind: QueryKind, delta: isize, work: &mut Vec<PendingWork>) {
        let q = self.query(kind);
        let len = q.versions.len();
        if len > 0 {
            let next = step_index(q.selected_idx, len, delta);
            if next != q.selected_idx {
                if let Some(w) = self.select_published_version(kind, next) {
                    work.push(w);
                }
            }
        }
    }

    fn step_core_compat(&mut self, delta: isize) {
        let count = match &self.core_query.compat {
            CompatView::Loaded(info) => {
                info.installed_plugins.len()
                    + usize::from(
                        info.checks
                            .iter()
                            .any(|r| r.kind != dsh_core::RangeKind::Dsh),
                    )
            }
            _ => 0,
        };
        if count > 0 {
            self.core_query.compat_cursor =
                step_index(self.core_query.compat_cursor, count, delta);
        } else {
            self.scroll_compat_lines(QueryKind::Core, delta);
        }
    }

    fn scroll_compat_lines(&mut self, kind: QueryKind, delta: isize) {
        let q = self.query_mut(kind);
        if delta < 0 {
            q.compat_scroll = q.compat_scroll.saturating_sub(delta.unsigned_abs() as u16);
        } else {
            q.compat_scroll = q
                .compat_scroll
                .saturating_add(delta as u16)
                .min(q.compat_max_scroll);
        }
    }

    fn scroll_report(&mut self, delta: isize) {
        if self.doctor_show && matches!(self.doctor, DoctorView::Loaded(_)) {
            if delta < 0 {
                self.report_scroll = self.report_scroll.saturating_sub(delta.unsigned_abs() as u16);
            } else {
                self.report_scroll = self
                    .report_scroll
                    .saturating_add(delta as u16)
                    .min(self.report_max_scroll);
            }
        } else {
            self.scroll_compat_lines(QueryKind::Tui, delta);
        }
    }

    fn toggle_compat_item(&mut self, kind: QueryKind) {
        let cursor = self.query(kind).compat_cursor;
        let q = self.query_mut(kind);
        if let CompatView::Loaded(ref info) = q.compat {
            if let Some(p) = info.installed_plugins.get(cursor) {
                let key = format!("{}:{}", p.profile, p.name);
                if !q.expanded_plugins.remove(&key) {
                    q.expanded_plugins.insert(key);
                }
                return;
            }
            let has_other = info
                .checks
                .iter()
                .any(|r| r.kind != dsh_core::RangeKind::Dsh);
            if has_other && cursor == info.installed_plugins.len() {
                q.show_other_peers = !q.show_other_peers;
            }
        }
    }

    fn handle_plugins_key(&mut self, code: crossterm::event::KeyCode, work: &mut Vec<PendingWork>) {
        use crossterm::event::KeyCode;
        match code {
            KeyCode::Tab => {
                self.plugin_focus = match self.plugin_focus {
                    PluginFocus::Shared => PluginFocus::Installed,
                    PluginFocus::Installed => PluginFocus::Versions,
                    PluginFocus::Versions => PluginFocus::Compat,
                    PluginFocus::Compat => PluginFocus::Shared,
                };
            }
            KeyCode::Char('p') => self.action_cycle_profile(),
            KeyCode::Char('n') if !self.busy => {
                self.input_mode = InputMode::Editing(EditField::PluginPackage);
            }
            KeyCode::Char('e') if !self.busy => {
                self.input_mode = InputMode::Editing(EditField::PluginVersion);
            }
            KeyCode::Char('f') => {
                if let Some(w) = self.fetch_versions(QueryKind::Plugin) {
                    work.push(w);
                }
            }
            KeyCode::Char('v') => {
                if let Some(w) = self.load_details(QueryKind::Plugin) {
                    work.push(w);
                }
            }
            KeyCode::Char('i') => {
                if let Some(w) = self.action_install_plugin() {
                    work.push(w);
                }
            }
            KeyCode::Char('W') => self.action_prompt_shared(SharedAction::Unify(
                ProfileConfigPriority::WebFirst,
            )),
            KeyCode::Char('T') => self.action_prompt_shared(SharedAction::Unify(
                ProfileConfigPriority::TuiFirst,
            )),
            KeyCode::Char('M') => self.action_prompt_shared(SharedAction::MergeDrift),
            KeyCode::Char('U') => self.action_prompt_shared(SharedAction::Split),
            KeyCode::Char('S') => {
                if let Some(w) = self.action_sync_selected_plugin() {
                    work.push(w);
                }
            }
            KeyCode::Up => self.scroll_plugin_focus(-1, work),
            KeyCode::Down => self.scroll_plugin_focus(1, work),
            KeyCode::Char(' ') => match self.plugin_focus {
                PluginFocus::Shared => self.shared_expanded = !self.shared_expanded,
                PluginFocus::Installed => self.action_toggle_selected_plugin_peers(),
                PluginFocus::Compat => {
                    self.plugin_query.show_other_peers = !self.plugin_query.show_other_peers;
                }
                PluginFocus::Versions => {}
            },
            KeyCode::Char('t') => {
                if let Some(w) = self.action_toggle_selected_plugin() {
                    work.push(w);
                }
            }
            KeyCode::Char('r') => self.action_prompt_remove_selected_plugin(),
            KeyCode::Char('c') | KeyCode::Enter => match self.plugin_focus {
                PluginFocus::Shared => self.shared_expanded = !self.shared_expanded,
                PluginFocus::Installed => {
                    if let Some(w) = self.action_view_switch_selected_plugin() {
                        work.push(w);
                    }
                }
                PluginFocus::Versions => {
                    if let Some(w) = self.load_details(QueryKind::Plugin) {
                        work.push(w);
                    }
                }
                PluginFocus::Compat => {
                    self.plugin_query.show_other_peers = !self.plugin_query.show_other_peers;
                }
            },
            _ => {}
        }
    }

    fn scroll_plugin_focus(&mut self, delta: isize, work: &mut Vec<PendingWork>) {
        match self.plugin_focus {
            PluginFocus::Shared => {}
            PluginFocus::Installed => self.step_plugin_index(delta),
            PluginFocus::Versions => self.step_version_index(QueryKind::Plugin, delta, work),
            PluginFocus::Compat => self.scroll_compat_lines(QueryKind::Plugin, delta),
        }
    }

    fn step_plugin_index(&mut self, delta: isize) {
        let len = self
            .current_profile()
            .map(|p| p.plugins.len())
            .unwrap_or(0);
        if len > 0 {
            self.plugin_index = step_index(self.plugin_index, len, delta);
        }
    }

    fn handle_logs_key(&mut self, code: crossterm::event::KeyCode) {
        use crossterm::event::KeyCode;
        match code {
            KeyCode::Up | KeyCode::Char('k') => self.scroll_logs(-1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll_logs(1),
            KeyCode::PageUp => self.scroll_logs(-10),
            KeyCode::PageDown => self.scroll_logs(10),
            KeyCode::Home | KeyCode::Char('g') => {
                self.log_follow_tail = false;
                self.log_scroll = 0;
            }
            KeyCode::End | KeyCode::Char('G') => {
                self.log_follow_tail = true;
            }
            _ => {}
        }
    }

    fn scroll_logs(&mut self, delta: isize) {
        if delta < 0 {
            self.log_follow_tail = false;
            self.log_scroll = self.log_scroll.saturating_sub(delta.unsigned_abs() as u16);
        } else {
            let next = self.log_scroll.saturating_add(delta as u16);
            if next >= self.log_max_scroll {
                self.log_scroll = self.log_max_scroll;
                self.log_follow_tail = true;
            } else {
                self.log_follow_tail = false;
                self.log_scroll = next;
            }
        }
    }

    pub fn handle_mouse_click(
        &mut self,
        col: u16,
        row: u16,
        hit_map: &HitMap,
    ) -> Vec<PendingWork> {
        let mut work = Vec::new();
        let Some(action) = hit_map.click_at(col, row).cloned() else {
            if matches!(self.input_mode, InputMode::Editing(_)) {
                self.input_mode = InputMode::Normal;
            }
            return work;
        };

        // 模态遮罩：确认模态打开时只响应模态内按钮。
        if self.input_mode.is_modal() {
            match action {
                ClickAction::ConfirmUninstall => {
                    if let Some(w) = self.action_confirm_uninstall() {
                        work.push(w);
                    }
                }
                ClickAction::ConfirmRemovePlugin => {
                    if let Some(w) = self.action_confirm_remove_plugin() {
                        work.push(w);
                    }
                }
                ClickAction::ConfirmUninstallTui => {
                    if let Some(w) = self.action_confirm_uninstall_tui() {
                        work.push(w);
                    }
                }
                ClickAction::ConfirmShared => {
                    if let Some(w) = self.action_confirm_shared() {
                        work.push(w);
                    }
                }
                ClickAction::CancelModal => {
                    self.input_mode = InputMode::Normal;
                }
                _ => {}
            }
            return work;
        }

        if let ClickAction::EditField(field) = action {
            if !self.busy {
                self.input_mode = InputMode::Editing(field);
            }
            return work;
        }

        if matches!(self.input_mode, InputMode::Editing(_)) {
            self.input_mode = InputMode::Normal;
        }

        match action {
            ClickAction::SwitchTab(tab) => self.switch_tab(tab),
            ClickAction::CycleLocale => self.action_cycle_locale(),
            ClickAction::Refresh => {
                work.extend(self.request_refresh(false));
            }
            ClickAction::Quit => self.should_quit = true,
            ClickAction::OpenNormal => {
                if let Some(w) = self.action_open_normal() {
                    work.push(w);
                }
            }
            ClickAction::StopNormal => {
                if let Some(w) = self.action_stop_normal() {
                    work.push(w);
                }
            }
            ClickAction::OpenSafe => {
                if let Some(w) = self.action_open_safe() {
                    work.push(w);
                }
            }
            ClickAction::StopSafe => {
                if let Some(w) = self.action_stop_safe() {
                    work.push(w);
                }
            }
            ClickAction::ToggleOpenMode => self.action_toggle_open_mode(),
            ClickAction::LaunchTui => {
                if let Some(w) = self.action_launch_tui(false) {
                    work.push(w);
                }
            }
            ClickAction::LaunchTuiSafe => {
                if let Some(w) = self.action_launch_tui(true) {
                    work.push(w);
                }
            }
            ClickAction::RunDoctor => {
                if let Some(w) = self.action_run_doctor() {
                    work.push(w);
                }
            }
            ClickAction::GoKernel => self.switch_tab(Tab::Kernel),
            ClickAction::GoTui => self.switch_tab(Tab::Tui),
            ClickAction::FocusKernel(focus) => self.kernel_focus = focus,
            ClickAction::SelectCore(idx) => {
                self.kernel_focus = KernelFocus::Cores;
                let len = self.state.as_ref().map(|s| s.cores.len()).unwrap_or(0);
                if idx < len {
                    self.core_index = idx;
                }
            }
            ClickAction::SwitchSelectedCore => {
                if let Some(w) = self.action_switch_selected_core() {
                    work.push(w);
                }
            }
            ClickAction::PromptUninstallSelectedCore => {
                self.action_prompt_uninstall_selected_core();
            }
            ClickAction::FocusTui(focus) => self.tui_focus = focus,
            ClickAction::SelectManagedTui(idx) => {
                self.tui_focus = TuiFocus::Managed;
                let len = self.tui.as_ref().map(|t| t.versions.len()).unwrap_or(0);
                if idx < len {
                    self.managed_index = idx;
                }
            }
            ClickAction::SwitchSelectedTui => {
                if let Some(w) = self.action_switch_selected_tui() {
                    work.push(w);
                }
            }
            ClickAction::PromptUninstallSelectedTui => {
                self.action_prompt_uninstall_selected_tui();
            }
            ClickAction::AlignTuiToProfile => {
                if let Some(w) = self.action_align_tui_to_profile() {
                    work.push(w);
                }
            }
            ClickAction::AlignTuiToLauncher => {
                if let Some(w) = self.action_align_tui_to_launcher() {
                    work.push(w);
                }
            }
            ClickAction::InstallTui => {
                if let Some(w) = self.action_install_tui() {
                    work.push(w);
                }
            }
            ClickAction::FocusPlugin(focus) => self.plugin_focus = focus,
            ClickAction::CycleProfile => self.action_cycle_profile(),
            ClickAction::SelectPlugin(idx) => {
                self.plugin_focus = PluginFocus::Installed;
                let len = self.current_profile().map(|p| p.plugins.len()).unwrap_or(0);
                if idx < len {
                    self.plugin_index = idx;
                }
            }
            ClickAction::ViewSwitchSelectedPlugin => {
                if let Some(w) = self.action_view_switch_selected_plugin() {
                    work.push(w);
                }
            }
            ClickAction::ToggleSelectedPlugin => {
                if let Some(w) = self.action_toggle_selected_plugin() {
                    work.push(w);
                }
            }
            ClickAction::PromptRemoveSelectedPlugin => {
                self.action_prompt_remove_selected_plugin();
            }
            ClickAction::ToggleSelectedPluginPeers => {
                self.action_toggle_selected_plugin_peers();
            }
            ClickAction::SyncSelectedPlugin => {
                if let Some(w) = self.action_sync_selected_plugin() {
                    work.push(w);
                }
            }
            ClickAction::SharedUnifyWeb => {
                self.action_prompt_shared(SharedAction::Unify(ProfileConfigPriority::WebFirst));
            }
            ClickAction::SharedUnifyTui => {
                self.action_prompt_shared(SharedAction::Unify(ProfileConfigPriority::TuiFirst));
            }
            ClickAction::SharedMerge => {
                self.action_prompt_shared(SharedAction::MergeDrift);
            }
            ClickAction::SharedSplit => {
                self.action_prompt_shared(SharedAction::Split);
            }
            ClickAction::ToggleSharedDiff => {
                self.plugin_focus = PluginFocus::Shared;
                self.shared_expanded = !self.shared_expanded;
            }
            ClickAction::FetchVersions(kind) => {
                if let Some(w) = self.fetch_versions(kind) {
                    work.push(w);
                }
            }
            ClickAction::LoadDetails(kind) => {
                if let Some(w) = self.load_details(kind) {
                    work.push(w);
                }
            }
            ClickAction::InstallCore => {
                if let Some(w) = self.action_install_core() {
                    work.push(w);
                }
            }
            ClickAction::InstallPlugin => {
                if let Some(w) = self.action_install_plugin() {
                    work.push(w);
                }
            }
            ClickAction::SelectPublishedVersion(kind, idx) => {
                match kind {
                    QueryKind::Core => self.kernel_focus = KernelFocus::Versions,
                    QueryKind::Plugin => self.plugin_focus = PluginFocus::Versions,
                    QueryKind::Tui => self.tui_focus = TuiFocus::Versions,
                }
                if !self.busy {
                    if let Some(w) = self.select_published_version(kind, idx) {
                        work.push(w);
                    }
                }
            }
            ClickAction::ToggleCoreCompatPlugin(idx) => {
                self.kernel_focus = KernelFocus::Compat;
                self.core_query.compat_cursor = idx;
                self.toggle_compat_item(QueryKind::Core);
            }
            ClickAction::ToggleOtherPeers(kind) => {
                match kind {
                    QueryKind::Core => self.kernel_focus = KernelFocus::Compat,
                    QueryKind::Plugin => self.plugin_focus = PluginFocus::Compat,
                    QueryKind::Tui => self.tui_focus = TuiFocus::Report,
                }
                let q = self.query_mut(kind);
                q.show_other_peers = !q.show_other_peers;
            }
            ClickAction::EditField(_)
            | ClickAction::ConfirmUninstall
            | ClickAction::ConfirmRemovePlugin
            | ClickAction::ConfirmUninstallTui
            | ClickAction::ConfirmShared
            | ClickAction::CancelModal => {}
        }
        work
    }

    pub fn handle_mouse_scroll(
        &mut self,
        col: u16,
        row: u16,
        delta: isize,
        hit_map: &HitMap,
    ) -> Vec<PendingWork> {
        let mut work = Vec::new();
        if self.input_mode.is_modal() {
            return work;
        }

        if let Some(target) = hit_map.scroll_at(col, row) {
            match target {
                ScrollTarget::Cores => self.step_core_index(delta),
                ScrollTarget::CoreVersions => {
                    if !self.busy {
                        self.step_version_index(QueryKind::Core, delta, &mut work);
                    }
                }
                ScrollTarget::CoreCompat => self.scroll_compat_lines(QueryKind::Core, delta * 2),
                ScrollTarget::TuiManaged => self.step_managed_index(delta),
                ScrollTarget::TuiVersions => {
                    if !self.busy {
                        self.step_version_index(QueryKind::Tui, delta, &mut work);
                    }
                }
                ScrollTarget::TuiReport => self.scroll_report(delta * 2),
                ScrollTarget::InstalledPlugins => self.step_plugin_index(delta),
                ScrollTarget::PluginVersions => {
                    if !self.busy {
                        self.step_version_index(QueryKind::Plugin, delta, &mut work);
                    }
                }
                ScrollTarget::PluginCompat => self.scroll_compat_lines(QueryKind::Plugin, delta * 2),
                ScrollTarget::Logs => self.scroll_logs(delta * 3),
            }
            return work;
        }

        match self.tab {
            Tab::Launch => {}
            Tab::Kernel => self.scroll_kernel_focus(delta, &mut work),
            Tab::Tui => self.scroll_tui_focus(delta, &mut work),
            Tab::Plugins => self.scroll_plugin_focus(delta, &mut work),
            Tab::Logs => self.scroll_logs(delta * 3),
        }
        work
    }
}

fn step_index(current: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    if delta < 0 {
        current.saturating_sub(delta.unsigned_abs())
    } else {
        (current + delta as usize).min(len - 1)
    }
}

pub fn status_label_for(locale: Locale, status: RangeStatus) -> &'static str {
    match status {
        RangeStatus::Match => tr(locale, "声明匹配", "聲明相容", "Match"),
        RangeStatus::Mismatch => tr(locale, "不匹配", "不相容", "Mismatch"),
        RangeStatus::Invalid => tr(locale, "声明无效", "聲明無效", "Invalid"),
        RangeStatus::Unknown => tr(locale, "未核验", "未驗證", "Unknown"),
        RangeStatus::Undeclared => tr(locale, "未声明内核范围", "未聲明核心範圍", "Undeclared"),
    }
}

pub fn status_label(status: RangeStatus) -> &'static str {
    status_label_for(current_locale(), status)
}

pub fn alignment_label_for(locale: Locale, alignment: TuiAlignment) -> &'static str {
    match alignment {
        TuiAlignment::Aligned => tr(locale, "已对齐", "已對齊", "Aligned"),
        TuiAlignment::Misaligned => tr(locale, "未对齐", "未對齊", "Misaligned"),
        TuiAlignment::NotInstalled => tr(locale, "未安装", "未安裝", "Not installed"),
        TuiAlignment::ProfileMissing => tr(locale, "缺少 profile", "缺少 profile", "No profile"),
        TuiAlignment::Unknown => tr(locale, "对齐未知", "對齊未知", "Unknown"),
    }
}

pub fn alignment_label(alignment: TuiAlignment) -> &'static str {
    alignment_label_for(current_locale(), alignment)
}

pub fn shared_status_label_for(locale: Locale, status: SharedConfigStatus) -> &'static str {
    match status {
        SharedConfigStatus::Unified => tr(locale, "已整合", "已整合", "Unified"),
        SharedConfigStatus::UnifiedWithDrift => tr(locale, "检测到漂移", "偵測到漂移", "Drift detected"),
        SharedConfigStatus::Separate => tr(locale, "未整合", "未整合", "Separate"),
        SharedConfigStatus::Empty => tr(locale, "空配置", "空設定", "Empty"),
    }
}

pub fn shared_status_label(status: SharedConfigStatus) -> &'static str {
    shared_status_label_for(current_locale(), status)
}
