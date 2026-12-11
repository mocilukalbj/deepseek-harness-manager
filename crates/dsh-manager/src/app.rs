use dsh_core::validation::CORE;
use dsh_core::{Inventory, RangeStatus, Request, Response, VersionInfo, VersionsResult};
use ratatui::layout::Rect;
use ratatui::widgets::ListState;
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Launch,
    Kernel,
    Plugins,
    Logs,
}

impl Tab {
    pub const ALL: [Tab; 4] = [Tab::Launch, Tab::Kernel, Tab::Plugins, Tab::Logs];

    pub fn title(self) -> &'static str {
        match self {
            Tab::Launch => "1 启动与恢复",
            Tab::Kernel => "2 内核版本",
            Tab::Plugins => "3 插件管理",
            Tab::Logs => "4 操作日志",
        }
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KernelFocus {
    Cores,
    Versions,
    Compat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginFocus {
    Installed,
    Versions,
    Compat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditField {
    CoreVersion,
    PluginPackage,
    PluginVersion,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompatView {
    Message { text: String, is_error: bool },
    Loading(String),
    Loaded(VersionInfo),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClickAction {
    SwitchTab(Tab),
    Refresh,
    Quit,
    OpenNormal,
    StopNormal,
    OpenSafe,
    StopSafe,
    GoKernel,
    FocusKernel(KernelFocus),
    SelectCore(usize),
    SwitchSelectedCore,
    PromptUninstallSelectedCore,
    ConfirmUninstall,
    FocusPlugin(PluginFocus),
    CycleProfile,
    SelectPlugin(usize),
    ViewSwitchSelectedPlugin,
    ToggleSelectedPlugin,
    PromptRemoveSelectedPlugin,
    ToggleSelectedPluginPeers,
    ConfirmRemovePlugin,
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
    fn new() -> Self {
        Self {
            list_gen: 0,
            detail_gen: 0,
            loading_list: false,
            loading_detail: false,
            package: String::new(),
            versions: Vec::new(),
            tags: BTreeMap::new(),
            version_status: "按 f 获取可用版本".into(),
            selected_idx: 0,
            list_state: ListState::default(),
            version_input: String::new(),
            compat: CompatView::Message {
                text: "尚未选择要查看的版本。".into(),
                is_error: false,
            },
            expanded_plugins: HashSet::new(),
            show_other_peers: false,
            compat_cursor: 0,
            compat_scroll: 0,
            compat_max_scroll: 0,
        }
    }

    pub fn format_version_label(&self, version: &str) -> String {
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
            out.push_str(" · 预发布");
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkKind {
    Refresh { silent: bool },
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
    WebViewError(String),
}

pub struct App {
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
    pub kernel_focus: KernelFocus,
    pub core_index: usize,
    pub core_list_state: ListState,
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
        Self {
            tab: Tab::Launch,
            input_mode: InputMode::Normal,
            should_quit: false,
            state: None,
            busy: false,
            refresh_in_flight: false,
            notice: "正在读取本机安装信息…".into(),
            notice_kind: NoticeKind::Info,
            startup_mode,
            startup_dispatched: false,
            kernel_focus: KernelFocus::Cores,
            core_index: 0,
            core_list_state: ListState::default(),
            plugin_focus: PluginFocus::Installed,
            selected_profile: String::new(),
            plugin_index: 0,
            plugin_list_state: ListState::default(),
            expanded_installed_plugins: HashSet::new(),
            plugin_name_input: String::new(),
            core_query: QueryState::new(),
            plugin_query: QueryState::new(),
            log_scroll: 0,
            log_max_scroll: 0,
            log_follow_tail: true,
        }
    }

    pub fn set_notice(&mut self, text: impl Into<String>, kind: NoticeKind) {
        self.notice = text.into();
        self.notice_kind = kind;
    }

    pub fn query(&self, kind: QueryKind) -> &QueryState {
        match kind {
            QueryKind::Core => &self.core_query,
            QueryKind::Plugin => &self.plugin_query,
        }
    }

    pub fn query_mut(&mut self, kind: QueryKind) -> &mut QueryState {
        match kind {
            QueryKind::Core => &mut self.core_query,
            QueryKind::Plugin => &mut self.plugin_query,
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
        let q = self.query_mut(kind);
        q.list_gen += 1;
        q.package.clear();
        q.loading_list = false;
        q.versions.clear();
        q.tags.clear();
        q.selected_idx = 0;
        q.list_state.select(None);
        q.version_status = "按 f 获取可用版本".into();
        self.reset_details(kind, "尚未选择要查看的版本。");
    }

    pub fn request_initial_refresh(&mut self) -> Option<PendingWork> {
        self.request_refresh(false)
    }

    pub fn request_refresh(&mut self, silent: bool) -> Option<PendingWork> {
        if self.refresh_in_flight {
            return None;
        }
        self.refresh_in_flight = true;
        if !silent {
            self.reset_details(QueryKind::Core, "状态已刷新，请重新查看兼容声明。");
            self.reset_details(QueryKind::Plugin, "状态已刷新，请重新查看兼容声明。");
        }
        Some(PendingWork {
            kind: WorkKind::Refresh { silent },
            request: Request::Status,
        })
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
        self.busy = true;
        self.input_mode = InputMode::Normal;
        self.set_notice(message, NoticeKind::Busy);
        for kind in [QueryKind::Core, QueryKind::Plugin] {
            let q = self.query_mut(kind);
            q.list_gen += 1;
            q.loading_list = false;
            self.reset_details(kind, "安装状态可能变化，请重新查看兼容声明。");
        }
        Some(PendingWork {
            kind: WorkKind::Mutation(request.clone()),
            request,
        })
    }

    pub fn fetch_versions(&mut self, kind: QueryKind) -> Option<PendingWork> {
        if self.busy || self.query(kind).loading_list {
            return None;
        }
        let name = match kind {
            QueryKind::Core => CORE.to_string(),
            QueryKind::Plugin => self.plugin_name_input.trim().to_string(),
        };
        self.reset_versions(kind);
        let q = self.query_mut(kind);
        q.list_gen += 1;
        let gen = q.list_gen;
        q.loading_list = true;
        q.version_status = "查询中…".into();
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
        let q_ro = self.query(kind);
        if q_ro.loading_list || q_ro.loading_detail {
            return None;
        }
        let name = match kind {
            QueryKind::Core => CORE.to_string(),
            QueryKind::Plugin => self.plugin_name_input.trim().to_string(),
        };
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
        q.compat = CompatView::Loading(format!("正在读取 {name} @ {version} 的兼容声明…"));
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
        self.state = Some(inv);
        if first_load && !self.busy {
            self.set_notice(
                if has_core {
                    "管理器已就绪。"
                } else {
                    "管理器已就绪；安装内核后即可启动。"
                },
                NoticeKind::Info,
            );
        }
    }

    pub fn handle_work_event(&mut self, event: WorkEvent) -> Vec<PendingWork> {
        let mut follow_up = Vec::new();
        match event {
            WorkEvent::WebViewError(err) => {
                self.set_notice(err, NoticeKind::Error);
            }
            WorkEvent::Completed { kind, result } => match kind {
                WorkKind::Refresh { silent } => {
                    self.refresh_in_flight = false;
                    match result {
                        Ok(Response::Inventory(inv)) => {
                            self.apply_inventory(inv);
                            if !self.startup_dispatched {
                                self.startup_dispatched = true;
                                if let Some(mode) = self.startup_mode.clone() {
                                    if mode == "normal" {
                                        if let Some(work) = self.start_mutation(
                                            Request::OpenNormal,
                                            "正在打开 普通模式…",
                                        ) {
                                            follow_up.push(work);
                                        }
                                    } else if mode == "safe" {
                                        if let Some(work) = self.start_mutation(
                                            Request::OpenSafe,
                                            "正在打开 安全模式…",
                                        ) {
                                            follow_up.push(work);
                                        }
                                    }
                                }
                            }
                        }
                        Ok(_) => {}
                        Err(err) => {
                            if !silent {
                                self.set_notice(err, NoticeKind::Error);
                            }
                        }
                    }
                }
                WorkKind::Mutation(_) => {
                    self.busy = false;
                    match result {
                        Ok(Response::Message(m)) => self.set_notice(m.message, NoticeKind::Success),
                        Ok(Response::Open(_)) => {
                            self.set_notice("已打开 DeepSeek Harness。", NoticeKind::Success)
                        }
                        Ok(_) => self.set_notice("操作完成。", NoticeKind::Success),
                        Err(err) => self.set_notice(err, NoticeKind::Error),
                    }
                    if !self.refresh_in_flight {
                        if let Some(work) = self.request_refresh(true) {
                            follow_up.push(work);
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
                                q.version_status = "获取失败，可重试".into();
                                q.compat = CompatView::Message {
                                    text: "此包没有可用的已发布版本。".into(),
                                    is_error: true,
                                };
                                self.set_notice(
                                    "获取版本失败：此包没有可用的已发布版本。",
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
                                q.version_status = format!("共 {count} 个版本，按版本号从新到旧");
                                q.loading_list = false;
                            }
                            self.set_notice(
                                format!("已获取 {package} 的 {count} 个版本，请在列表中选择。"),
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
                            q.version_status = "获取失败，可重试".into();
                            q.compat = CompatView::Message {
                                text: err.clone(),
                                is_error: true,
                            };
                            self.set_notice(format!("获取版本失败：{err}"), NoticeKind::Error);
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
                                text: format!("读取兼容声明失败：{err}"),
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
            EditField::PluginPackage => {
                self.plugin_name_input = value;
                self.reset_versions(QueryKind::Plugin);
                self.plugin_query.version_input.clear();
            }
        }
    }

    fn sync_typed_version(&mut self, kind: QueryKind) {
        let typed = self.query(kind).version_input.trim().to_string();
        if let Some(idx) = self.query(kind).versions.iter().position(|v| v == &typed) {
            let q = self.query_mut(kind);
            q.selected_idx = idx;
            q.list_state.select(Some(idx));
        }
        self.reset_details(kind, "版本已变化，请查看此版本的兼容声明。");
    }

    pub fn switch_tab(&mut self, tab: Tab) {
        self.tab = tab;
        self.input_mode = InputMode::Normal;
    }

    pub fn action_open_normal(&mut self) -> Option<PendingWork> {
        if !self.can_open_normal() {
            return None;
        }
        self.start_mutation(
            Request::OpenNormal,
            "正在连接普通后端…管理页面会保持可用。",
        )
    }

    pub fn action_open_safe(&mut self) -> Option<PendingWork> {
        if !self.can_open_safe() {
            return None;
        }
        self.start_mutation(
            Request::OpenSafe,
            "正在启动安全模式…首次启动可能需要一些时间。",
        )
    }

    pub fn action_stop_normal(&mut self) -> Option<PendingWork> {
        if !self.can_stop_normal() {
            return None;
        }
        self.start_mutation(Request::StopNormal, "正在停止普通后端…")
    }

    pub fn action_stop_safe(&mut self) -> Option<PendingWork> {
        if !self.can_stop_safe() {
            return None;
        }
        self.start_mutation(Request::StopSafe, "正在停止安全模式…")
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
        self.start_mutation(
            Request::SwitchCore {
                version: core.version,
                entry: Some(core.entry),
            },
            "正在切换内核…",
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
            let msg = format!("正在卸载内核 {version}…");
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
        self.start_mutation(
            Request::InstallCore { version },
            "正在下载、校验和安装内核。当前内核会在新版本安装成功后才切换，可在操作日志查看进度。",
        )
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

    pub fn action_toggle_selected_plugin(&mut self) -> Option<PendingWork> {
        if self.busy {
            return None;
        }
        let (profile, plugin) = self.current_profile().and_then(|p| {
            p.plugins
                .get(self.plugin_index)
                .map(|pl| (p.name.clone(), pl.clone()))
        })?;
        self.start_mutation(
            Request::PluginToggle {
                profile,
                package: plugin.name,
                enabled: !plugin.enabled,
            },
            "正在更新插件启用状态…",
        )
    }

    pub fn action_prompt_remove_selected_plugin(&mut self) {
        if self.busy {
            return;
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
            self.start_mutation(
                Request::PluginRemove { profile, package },
                "正在移除插件…",
            )
        } else {
            None
        }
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
        self.start_mutation(req, "正在安装插件版本…普通后端将保持停止。")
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
            InputMode::Normal => {}
        }

        match code {
            KeyCode::Char('q') => {
                self.should_quit = true;
                return work;
            }
            KeyCode::Char('1') => self.switch_tab(Tab::Launch),
            KeyCode::Char('2') => self.switch_tab(Tab::Kernel),
            KeyCode::Char('3') => self.switch_tab(Tab::Plugins),
            KeyCode::Char('4') => self.switch_tab(Tab::Logs),
            KeyCode::Char('R') | KeyCode::F(5) => {
                if let Some(w) = self.request_refresh(false) {
                    work.push(w);
                }
            }
            _ => match self.tab {
                Tab::Launch => self.handle_launch_key(code, &mut work),
                Tab::Kernel => self.handle_kernel_key(code, &mut work),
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

    fn scroll_kernel_focus(&mut self, delta: isize, work: &mut Vec<PendingWork>) {
        match self.kernel_focus {
            KernelFocus::Cores => self.step_core_index(delta),
            KernelFocus::Versions => self.step_version_index(QueryKind::Core, delta, work),
            KernelFocus::Compat => self.step_core_compat(delta),
        }
    }

    fn step_core_index(&mut self, delta: isize) {
        let len = self.state.as_ref().map(|s| s.cores.len()).unwrap_or(0);
        if len > 0 {
            self.core_index = step_index(self.core_index, len, delta);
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
                    PluginFocus::Installed => PluginFocus::Versions,
                    PluginFocus::Versions => PluginFocus::Compat,
                    PluginFocus::Compat => PluginFocus::Installed,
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
            KeyCode::Up => self.scroll_plugin_focus(-1, work),
            KeyCode::Down => self.scroll_plugin_focus(1, work),
            KeyCode::Char(' ') => match self.plugin_focus {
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

        if matches!(
            self.input_mode,
            InputMode::ConfirmUninstallCore { .. } | InputMode::ConfirmRemovePlugin { .. }
        ) {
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
            ClickAction::Refresh => {
                if let Some(w) = self.request_refresh(false) {
                    work.push(w);
                }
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
            ClickAction::GoKernel => self.switch_tab(Tab::Kernel),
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
                }
                let q = self.query_mut(kind);
                q.show_other_peers = !q.show_other_peers;
            }
            ClickAction::EditField(_)
            | ClickAction::ConfirmUninstall
            | ClickAction::ConfirmRemovePlugin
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
        if matches!(
            self.input_mode,
            InputMode::ConfirmUninstallCore { .. } | InputMode::ConfirmRemovePlugin { .. }
        ) {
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

pub fn status_label(status: RangeStatus) -> &'static str {
    match status {
        RangeStatus::Match => "声明匹配",
        RangeStatus::Mismatch => "不匹配",
        RangeStatus::Invalid => "声明无效",
        RangeStatus::Unknown => "未核验",
        RangeStatus::Undeclared => "未声明内核范围",
    }
}
