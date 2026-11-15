//! 配置管理模块
//!
//! 管理应用程序的配置文件读写和全局配置状态

use crate::error::{AppError, AppResult};
use crate::utils::write_string_atomic;
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, Instant};
use tracing::{debug, error, info, warn};

#[path = "../crates/streamline-advanced-settings.rs"]
pub mod advanced_settings;
pub mod nr_presets;

/// 应用程序版本（自动从 Cargo.toml 读取）
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

const CONFIG_SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

/// User-Agent 字符串
pub fn user_agent() -> String {
    format!("ns-emu-tools/{}", CURRENT_VERSION)
}

/// 全局配置实例
pub static CONFIG: Lazy<RwLock<Config>> = Lazy::new(|| {
    RwLock::new(Config::load().unwrap_or_else(|e| {
        warn!("加载配置失败，将使用默认配置：{}", e);
        Config::default()
    }))
});

static CONFIG_PERSISTENCE: Lazy<ConfigPersistence> = Lazy::new(ConfigPersistence::new);

struct ConfigPersistence {
    sender: mpsc::Sender<ConfigPersistenceCommand>,
}

enum ConfigPersistenceCommand {
    Schedule(Config),
    PersistNow(Config, SyncSender<AppResult<()>>),
    Flush(SyncSender<AppResult<()>>),
}

impl ConfigPersistence {
    fn new() -> Self {
        let (sender, receiver) = mpsc::channel();
        std::thread::Builder::new()
            .name("config-persistence".to_string())
            .spawn(move || config_persistence_worker(receiver))
            .expect("failed to spawn config persistence worker");

        Self { sender }
    }

    fn schedule(&self, config: Config) -> AppResult<()> {
        self.sender
            .send(ConfigPersistenceCommand::Schedule(config))
            .map_err(|e| AppError::Config(format!("发送配置持久化任务失败: {}", e)))
    }

    fn persist_now(&self, config: Config) -> AppResult<()> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(0);
        self.sender
            .send(ConfigPersistenceCommand::PersistNow(config, reply_tx))
            .map_err(|e| AppError::Config(format!("发送立即保存配置任务失败: {}", e)))?;
        wait_config_persistence_reply(reply_rx, "等待立即保存配置结果失败")
    }

    fn flush(&self) -> AppResult<()> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(0);
        self.sender
            .send(ConfigPersistenceCommand::Flush(reply_tx))
            .map_err(|e| AppError::Config(format!("发送刷新配置任务失败: {}", e)))?;
        wait_config_persistence_reply(reply_rx, "等待刷新配置结果失败")
    }
}

fn wait_config_persistence_reply(
    receiver: mpsc::Receiver<AppResult<()>>,
    context: &str,
) -> AppResult<()> {
    receiver
        .recv()
        .map_err(|e| AppError::Config(format!("{}: {}", context, e)))?
}

fn config_persistence_worker(receiver: Receiver<ConfigPersistenceCommand>) {
    let mut last_saved: Option<Config> = None;
    let mut pending: Option<Config> = None;
    let mut deadline: Option<Instant> = None;

    loop {
        let command = match deadline {
            Some(target) => {
                let now = Instant::now();
                let timeout = target.saturating_duration_since(now);
                match receiver.recv_timeout(timeout) {
                    Ok(command) => Some(command),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        if let Err(err) = flush_pending_config(&mut pending, &mut last_saved) {
                            error!("配置持久化线程退出前刷新失败: {}", err);
                        }
                        break;
                    }
                }
            }
            None => match receiver.recv() {
                Ok(command) => Some(command),
                Err(_) => {
                    if let Err(err) = flush_pending_config(&mut pending, &mut last_saved) {
                        error!("配置持久化线程退出前刷新失败: {}", err);
                    }
                    break;
                }
            },
        };

        match command {
            Some(ConfigPersistenceCommand::Schedule(config)) => {
                if last_saved.as_ref() == Some(&config) {
                    pending = None;
                    deadline = None;
                    debug!("配置内容未变化，跳过延迟保存");
                } else {
                    pending = Some(config);
                    deadline = Some(Instant::now() + CONFIG_SAVE_DEBOUNCE);
                }
            }
            Some(ConfigPersistenceCommand::PersistNow(config, reply_tx)) => {
                pending = None;
                deadline = None;

                let result = persist_config_snapshot(&config);
                if result.is_ok() {
                    last_saved = Some(config);
                }

                let _ = reply_tx.send(result);
            }
            Some(ConfigPersistenceCommand::Flush(reply_tx)) => {
                deadline = None;
                let result = flush_pending_config(&mut pending, &mut last_saved);
                let _ = reply_tx.send(result);
            }
            None => {
                deadline = None;
                if let Err(err) = flush_pending_config(&mut pending, &mut last_saved) {
                    error!("延迟保存配置失败: {}", err);
                }
            }
        }
    }
}

fn flush_pending_config(
    pending: &mut Option<Config>,
    last_saved: &mut Option<Config>,
) -> AppResult<()> {
    let Some(snapshot) = pending.clone() else {
        return Ok(());
    };

    if last_saved.as_ref() == Some(&snapshot) {
        *pending = None;
        return Ok(());
    }

    persist_config_snapshot(&snapshot)?;
    *last_saved = Some(snapshot);
    *pending = None;
    Ok(())
}

/// 获取应用程序数据目录
pub fn app_data_dir() -> PathBuf {
    // 优先使用 ProjectDirs 获取平台特定的数据目录
    // macOS: ~/Library/Application Support/com.nsemu.tools
    // Windows: C:\Users\<User>\AppData\Roaming\com.nsemu.tools
    // Linux: ~/.config/com.nsemu.tools
    if let Some(proj_dirs) = directories::ProjectDirs::from("com", "nsemu", "tools") {
        proj_dirs.data_dir().to_path_buf()
    } else {
        // 降级方案：使用当前目录
        warn!("无法获取应用数据目录，将使用当前目录");
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    }
}

/// 获取有效配置目录
///
/// 如果可执行文件所在目录中已存在 config.json，优先使用该目录；
/// 否则使用平台特定的 app_data 目录。
pub fn effective_config_dir() -> PathBuf {
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            if exe_dir.join("config.json").exists() {
                return exe_dir.to_path_buf();
            }
        }
    }
    app_data_dir()
}

/// 获取配置文件路径
pub fn config_path() -> PathBuf {
    let dir = effective_config_dir();

    // 确保目录存在
    if let Err(e) = std::fs::create_dir_all(&dir) {
        warn!("创建应用数据目录失败：{}", e);
    }

    dir.join("config.json")
}

fn persist_config_snapshot(config: &Config) -> AppResult<()> {
    let path = config_path();
    info!("正在将配置保存到 {}", path.display());
    let content = serde_json::to_string_pretty(config)?;
    write_string_atomic(&path, &content)?;
    debug!("配置保存成功");
    Ok(())
}

fn schedule_config_save(config: Config) -> AppResult<()> {
    CONFIG_PERSISTENCE.schedule(config)
}

/// Yuzu/Eden 模拟器配置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct YuzuConfig {
    /// 模拟器安装路径
    #[serde(default = "default_yuzu_path")]
    pub yuzu_path: PathBuf,
    /// 模拟器版本
    #[serde(default)]
    pub yuzu_version: Option<String>,
    /// 固件版本
    #[serde(default)]
    pub yuzu_firmware: Option<String>,
    /// 分支（默认 eden，历史配置中可能保留 citron）
    #[serde(default = "default_yuzu_branch")]
    pub branch: String,
}

fn default_yuzu_path() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join("yuzu");
        }
        return PathBuf::from("~/yuzu");
    }

    #[cfg(target_os = "linux")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join("Yuzu");
        }
        return PathBuf::from("~/Yuzu");
    }

    #[cfg(target_os = "windows")]
    return PathBuf::from("D:\\Yuzu");
}

fn default_yuzu_branch() -> String {
    "eden".to_string()
}

impl Default for YuzuConfig {
    fn default() -> Self {
        Self {
            yuzu_path: default_yuzu_path(),
            yuzu_version: None,
            yuzu_firmware: None,
            branch: default_yuzu_branch(),
        }
    }
}

/// Ryujinx 模拟器配置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RyujinxConfig {
    /// 模拟器安装路径
    #[serde(default = "default_ryujinx_path")]
    pub path: PathBuf,
    /// 模拟器版本
    #[serde(default)]
    pub version: Option<String>,
    /// 固件版本
    #[serde(default)]
    pub firmware: Option<String>,
    /// 分支 (mainline, canary)
    #[serde(default = "default_ryujinx_branch")]
    pub branch: String,
}

fn default_ryujinx_path() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join("ryujinx");
        }
        return PathBuf::from("~/ryujinx");
    }

    #[cfg(target_os = "linux")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join("Ryujinx");
        }
        return PathBuf::from("~/Ryujinx");
    }

    #[cfg(target_os = "windows")]
    return PathBuf::from("D:\\Ryujinx");
}

fn default_ryujinx_branch() -> String {
    "mainline".to_string()
}

impl Default for RyujinxConfig {
    fn default() -> Self {
        Self {
            path: default_ryujinx_path(),
            version: None,
            firmware: None,
            branch: default_ryujinx_branch(),
        }
    }
}

/// 网络设置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NetworkSetting {
    /// GitHub API 模式
    #[serde(default = "default_github_api_mode")]
    pub github_api_mode: String,
    /// GitHub 下载镜像
    #[serde(default = "default_github_mirror")]
    pub github_download_mirror: String,
    /// Ryujinx 官方源下载镜像
    #[serde(
        rename = "ryujinxOfficialDownloadMirror",
        alias = "ryujinxGitLabDownloadMirror",
        default = "default_direct"
    )]
    pub ryujinx_official_download_mirror: String,
    /// Eden 官方源下载镜像
    #[serde(default = "default_auto_detect")]
    pub eden_git_download_mirror: String,
    /// 是否使用 DoH
    #[serde(default = "default_true")]
    pub use_doh: bool,
    /// 代理设置
    #[serde(default = "default_proxy")]
    pub proxy: String,
}

fn default_github_api_mode() -> String {
    "direct".to_string()
}

fn default_github_mirror() -> String {
    "cloudflare_load_balance".to_string()
}

fn default_direct() -> String {
    "direct".to_string()
}

fn default_auto_detect() -> String {
    "auto-detect".to_string()
}

fn default_true() -> bool {
    true
}

fn default_proxy() -> String {
    "system".to_string()
}

impl Default for NetworkSetting {
    fn default() -> Self {
        Self {
            github_api_mode: default_github_api_mode(),
            github_download_mirror: default_github_mirror(),
            ryujinx_official_download_mirror: default_direct(),
            eden_git_download_mirror: default_auto_detect(),
            use_doh: default_true(),
            proxy: default_proxy(),
        }
    }
}

/// 下载设置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DownloadSetting {
    /// 安装后自动删除下载文件
    #[serde(default = "default_true")]
    pub auto_delete_after_install: bool,
    /// 禁用 aria2 IPv6
    #[serde(default = "default_true")]
    pub disable_aria2_ipv6: bool,
    /// 删除旧的 aria2 日志文件
    #[serde(default = "default_true")]
    pub remove_old_aria2_log_file: bool,
    /// 下载后端 (auto, aria2, rust, bytehaul)。其中 auto 默认优先 rust，bytehaul 为兼容旧配置的别名。
    #[serde(default = "default_download_backend")]
    pub backend: String,
}

fn default_download_backend() -> String {
    "auto".to_string()
}

impl Default for DownloadSetting {
    fn default() -> Self {
        Self {
            auto_delete_after_install: true,
            disable_aria2_ipv6: true,
            remove_old_aria2_log_file: true,
            backend: default_download_backend(),
        }
    }
}

/// UI 设置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UiSetting {
    /// 上次打开的模拟器页面
    #[serde(default = "default_last_page")]
    pub last_open_emu_page: String,
    /// 是否深色模式
    #[serde(default = "default_true")]
    pub dark: bool,
    /// 窗口宽度（逻辑像素）
    #[serde(default = "default_width")]
    pub width: u32,
    /// 窗口高度（逻辑像素）
    #[serde(default = "default_height")]
    pub height: u32,
    /// 旧配置没有此字段，窗口尺寸按物理像素保存。
    #[serde(default)]
    pub window_size_is_logical: bool,
}

fn default_last_page() -> String {
    "ryujinx".to_string()
}

pub const MIN_WINDOW_WIDTH: u32 = 50;
pub const MIN_WINDOW_HEIGHT: u32 = 50;

fn default_width() -> u32 {
    1300
}

fn default_height() -> u32 {
    850
}

pub fn clamp_window_size(width: u32, height: u32) -> (u32, u32) {
    (width.max(MIN_WINDOW_WIDTH), height.max(MIN_WINDOW_HEIGHT))
}

impl UiSetting {
    fn normalize_window_size(&mut self) -> bool {
        let (width, height) = clamp_window_size(self.width, self.height);
        let changed = self.width != width || self.height != height;
        if changed {
            self.width = width;
            self.height = height;
        }
        changed
    }
}

impl Default for UiSetting {
    fn default() -> Self {
        Self {
            last_open_emu_page: default_last_page(),
            dark: true,
            width: default_width(),
            height: default_height(),
            window_size_is_logical: true,
        }
    }
}

#[path = "../crates/streamline-sr-preset.rs"]
mod sr_preset;
pub use sr_preset::StreamlineSrPreset;

/// SR operates on the presented frame; it does not control emulator rendering resolution.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum StreamlineSrMode {
    Quality,
    #[default]
    Balanced,
    Performance,
    Dlaa,
}
impl StreamlineSrMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Quality => "quality",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
            Self::Dlaa => "dlaa",
        }
    }
}
/// 其他设置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OtherSetting {
    /// 将 Yuzu 重命名为 Cemu
    #[serde(default)]
    pub rename_yuzu_to_cemu: bool,
    /// FG 启动时请求 NVIDIA 硬件光流；旧配置保持开启。
    #[serde(default = "default_true")]
    pub streamline_nvof: bool,
    /// 旧配置的专用启动保持 FG 开启；NR 和 SR 独立控制。
    #[serde(default = "default_true")]
    pub streamline_fg: bool,
    #[serde(default)]
    pub streamline_nr: bool,
    #[serde(
        default = "default_nr_intensity",
        deserialize_with = "deserialize_nr_intensity"
    )]
    pub streamline_nr_intensity: u8,
    /// 启动时选择的 NR 调度实验；不参与实时模型参数或游戏预设。
    #[serde(default)]
    pub streamline_nr_consolidated: bool,
    #[serde(
        alias = "streamline_nr_inference_scale",
        default = "default_input_scale",
        deserialize_with = "deserialize_input_scale"
    )]
    pub streamline_input_scale: u8,
    /// 公共输入缩放：0 使用比例；非零时按固定长边上限等比缩小。
    #[serde(
        default,
        alias = "streamline_nr_inference_max_edge",
        deserialize_with = "deserialize_input_max_edge"
    )]
    pub streamline_input_max_edge: u32,
    #[serde(default)]
    pub streamline_sr: bool,
    #[serde(default)]
    pub streamline_sr_mode: StreamlineSrMode,
    #[serde(default)]
    pub streamline_sr_scale: Option<u16>,
    #[serde(default)]
    pub streamline_sr_preset: StreamlineSrPreset,
    #[serde(default)]
    pub streamline_advanced: advanced_settings::AdvancedSettings,
    #[serde(default, deserialize_with = "nr_presets::deserialize_library")]
    pub streamline_nr_presets: Vec<nr_presets::NrPreset>,
}

impl Default for OtherSetting {
    fn default() -> Self {
        Self {
            rename_yuzu_to_cemu: false,
            streamline_nvof: true,
            streamline_fg: true,
            streamline_nr: false,
            streamline_nr_intensity: default_nr_intensity(),
            streamline_nr_consolidated: false,
            streamline_input_scale: 100,
            streamline_input_max_edge: 0,
            streamline_sr: false,
            streamline_sr_mode: StreamlineSrMode::Balanced,
            streamline_sr_scale: None,
            streamline_sr_preset: StreamlineSrPreset::J,
            streamline_advanced: advanced_settings::AdvancedSettings::default(),
            streamline_nr_presets: Vec::new(),
        }
    }
}

fn default_nr_intensity() -> u8 {
    100
}
fn deserialize_nr_intensity<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    let value = u8::deserialize(d)?;
    if value > 200 {
        return Err(serde::de::Error::custom("NR 强度必须为 0～200"));
    }
    Ok(value)
}

fn deserialize_input_scale<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    let value = u8::deserialize(d)?;
    if !(50..=100).contains(&value) {
        return Err(serde::de::Error::custom("输入尺寸比例必须为 50～100"));
    }
    Ok(value)
}

fn default_input_scale() -> u8 {
    100
}

fn deserialize_input_max_edge<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let value = u32::deserialize(d)?;
    if !advanced_settings::valid_nr_inference_max_edge(value) {
        return Err(serde::de::Error::custom(
            "输入长边上限必须为 0 或 320～8192 像素",
        ));
    }
    Ok(value)
}

/// 通用设置
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct CommonSetting {
    /// UI 设置
    #[serde(default)]
    pub ui: UiSetting,
    /// 网络设置
    #[serde(default)]
    pub network: NetworkSetting,
    /// 下载设置
    #[serde(default)]
    pub download: DownloadSetting,
    /// 其他设置
    #[serde(default)]
    pub other: OtherSetting,
}

/// 应用程序配置
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct Config {
    /// Yuzu 配置
    #[serde(default)]
    pub yuzu: YuzuConfig,
    /// Ryujinx 配置
    #[serde(default)]
    pub ryujinx: RyujinxConfig,
    #[serde(default)]
    pub ns2: Ns2Config,
    /// 通用设置
    #[serde(default)]
    pub setting: CommonSetting,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Ns2Config {
    #[serde(default)]
    pub lichii_parent: Option<PathBuf>,
    #[serde(default)]
    pub eglantine_parent: Option<PathBuf>,
}

impl Config {
    fn normalize_download_backend_alias(&mut self) -> bool {
        normalize_download_backend_alias_value(&mut self.setting.download.backend)
    }

    fn normalize_window_size(&mut self) -> bool {
        self.setting.ui.normalize_window_size()
    }

    /// 从文件加载配置
    pub fn load() -> AppResult<Self> {
        let path = config_path();
        info!("配置文件路径为：{}", path.display());
        if path.exists() {
            info!("正在从 {} 加载配置", path.display());
            let content = std::fs::read_to_string(&path)?;
            let mut config: Config = serde_json::from_str(&content)?;
            let mut normalized = false;
            if config.normalize_window_size() {
                info!(
                    "window size in config was below minimum, normalized to {}x{}",
                    config.setting.ui.width, config.setting.ui.height
                );
                normalized = true;
            }
            if config.normalize_download_backend_alias() {
                info!("download.backend = bytehaul 已废弃，自动映射为 rust");
                normalized = true;
            }
            debug!("配置加载成功");
            if normalized {
                persist_config_snapshot(&config)?;
            }
            Ok(config)
        } else {
            info!("配置文件不存在，将创建默认配置文件：{}", path.display());
            let config = Self::default();
            config.save()?;
            Ok(config)
        }
    }

    /// 保存配置到文件
    pub fn save(&self) -> AppResult<()> {
        let mut snapshot = self.clone();
        if snapshot.normalize_window_size() {
            info!(
                "window size was below minimum during save, normalized to {}x{}",
                snapshot.setting.ui.width, snapshot.setting.ui.height
            );
        }
        if snapshot.normalize_download_backend_alias() {
            info!("download.backend = bytehaul 已废弃，保存时自动映射为 rust");
        }
        CONFIG_PERSISTENCE.persist_now(snapshot)
    }
}

fn normalize_download_backend_alias_value(backend: &mut String) -> bool {
    if backend.trim().eq_ignore_ascii_case("bytehaul") {
        *backend = "rust".to_string();
        return true;
    }

    false
}

/// 更新上次打开的模拟器页面
pub fn update_last_open_emu_page(page: &str) -> AppResult<()> {
    let page = match page {
        "ryujinx" | "ns2/lichii" | "ns2/eglantine" => page,
        _ => "yuzu",
    };
    let snapshot = {
        let mut config = CONFIG.write();
        if config.setting.ui.last_open_emu_page == page {
            return Ok(());
        }
        config.setting.ui.last_open_emu_page = page.to_string();
        info!(
            "已将 lastOpenEmuPage 更新为 {}",
            config.setting.ui.last_open_emu_page
        );
        config.clone()
    };

    schedule_config_save(snapshot)
}

pub(crate) fn update_ns2_parent(
    emulator: crate::models::ns2::Ns2Emulator,
    parent: PathBuf,
) -> AppResult<()> {
    let snapshot = {
        let mut config = CONFIG.write();
        let current = match emulator {
            crate::models::ns2::Ns2Emulator::Lichii => &mut config.ns2.lichii_parent,
            crate::models::ns2::Ns2Emulator::Eglantine => &mut config.ns2.eglantine_parent,
        };
        if current.as_ref() == Some(&parent) {
            return Ok(());
        }
        *current = Some(parent);
        config.clone()
    };
    schedule_config_save(snapshot)
}

/// 更新深色模式状态
pub fn update_dark_state(dark: bool) -> AppResult<()> {
    let snapshot = {
        let mut config = CONFIG.write();
        if config.setting.ui.dark == dark {
            return Ok(());
        }
        config.setting.ui.dark = dark;
        info!("已将深色模式更新为 {}", config.setting.ui.dark);
        config.clone()
    };

    schedule_config_save(snapshot)
}

/// 更新设置
pub fn update_setting(mut setting: CommonSetting) -> AppResult<()> {
    if setting.ui.normalize_window_size() {
        info!(
            "window size was below minimum during setting update, normalized to {}x{}",
            setting.ui.width, setting.ui.height
        );
    }
    if normalize_download_backend_alias_value(&mut setting.download.backend) {
        info!("download.backend = bytehaul 已废弃，更新设置时自动映射为 rust");
    }

    let snapshot = {
        let mut config = CONFIG.write();
        setting.ui.window_size_is_logical = config.setting.ui.window_size_is_logical;
        if config.setting == setting {
            info!("设置未变化，跳过保存");
            return Ok(());
        }
        info!("正在更新设置");
        config.setting = setting;
        config.clone()
    };

    schedule_config_save(snapshot)
}

/// 更新窗口大小
pub fn update_window_size(width: u32, height: u32) -> AppResult<()> {
    let (width, height) = clamp_window_size(width, height);

    let snapshot = {
        let mut config = CONFIG.write();
        if config.setting.ui.width == width
            && config.setting.ui.height == height
            && config.setting.ui.window_size_is_logical
        {
            return Ok(());
        }
        config.setting.ui.width = width;
        config.setting.ui.height = height;
        config.setting.ui.window_size_is_logical = true;
        info!("已将窗口大小更新为 {}x{}", width, height);
        config.clone()
    };

    schedule_config_save(snapshot)
}

/// 获取当前配置的克隆
pub fn get_config() -> Config {
    CONFIG.read().clone()
}

/// 使用新配置替换当前配置并延迟保存。
pub fn replace_config(mut config: Config) -> AppResult<()> {
    if config.normalize_window_size() {
        info!(
            "window size was below minimum during config replace, normalized to {}x{}",
            config.setting.ui.width, config.setting.ui.height
        );
    }
    if config.normalize_download_backend_alias() {
        info!("download.backend = bytehaul 已废弃，替换配置时自动映射为 rust");
    }

    let snapshot = {
        let mut current = CONFIG.write();
        config.setting.ui.window_size_is_logical = current.setting.ui.window_size_is_logical;
        if *current == config {
            info!("配置未变化，跳过保存");
            return Ok(());
        }
        *current = config;
        current.clone()
    };

    schedule_config_save(snapshot)
}

/// 立即刷新待保存的配置。
pub fn flush_pending_config_save() -> AppResult<()> {
    CONFIG_PERSISTENCE.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_config() {
        let config = Config::default();
        assert_eq!(config.yuzu.branch, "eden");
        assert_eq!(config.ryujinx.branch, "mainline");
        assert!(config.setting.ui.dark);
        assert!(config.setting.ui.window_size_is_logical);
        assert_eq!(
            config.setting.network.eden_git_download_mirror,
            "auto-detect"
        );
    }

    #[test]
    fn test_legacy_window_size_is_treated_as_physical() {
        let ui: UiSetting = serde_json::from_str(r#"{"width":1950,"height":1275}"#).unwrap();
        assert!(!ui.window_size_is_logical);
    }

    #[test]
    fn test_config_serialization() {
        let config = Config::default();
        let json = serde_json::to_string_pretty(&config).unwrap();
        let parsed: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(config.yuzu.branch, parsed.yuzu.branch);
        assert!(json.contains("ryujinxOfficialDownloadMirror"));
        assert!(!json.contains("ryujinxGitLabDownloadMirror"));
    }

    #[test]
    fn test_config_deserialization_accepts_legacy_ryujinx_gitlab_key() {
        let json = serde_json::json!({
            "setting": {
                "network": {
                    "ryujinxGitLabDownloadMirror": "cdn"
                }
            }
        });

        let parsed: Config = serde_json::from_value(json).unwrap();

        assert_eq!(
            parsed.setting.network.ryujinx_official_download_mirror,
            "cdn"
        );
    }

    #[test]
    fn test_normalize_download_backend_rewrites_bytehaul_alias_to_rust() {
        let mut config = Config::default();
        config.setting.download.backend = "bytehaul".to_string();

        let changed = config.normalize_download_backend_alias();

        assert!(changed);
        assert_eq!(config.setting.download.backend, "rust");
    }

    #[test]
    fn test_normalize_download_backend_keeps_rust_value() {
        let mut config = Config::default();
        config.setting.download.backend = "rust".to_string();

        let changed = config.normalize_download_backend_alias();

        assert!(!changed);
        assert_eq!(config.setting.download.backend, "rust");
    }

    #[test]
    fn test_clamp_window_size_keeps_valid_dimensions() {
        assert_eq!(clamp_window_size(1300, 850), (1300, 850));
    }

    #[test]
    fn test_clamp_window_size_applies_minimum_dimensions() {
        assert_eq!(
            clamp_window_size(MIN_WINDOW_WIDTH - 1, MIN_WINDOW_HEIGHT - 1),
            (MIN_WINDOW_WIDTH, MIN_WINDOW_HEIGHT)
        );
        assert_eq!(
            clamp_window_size(MIN_WINDOW_WIDTH - 1, 200),
            (MIN_WINDOW_WIDTH, 200)
        );
        assert_eq!(
            clamp_window_size(320, MIN_WINDOW_HEIGHT - 1),
            (320, MIN_WINDOW_HEIGHT)
        );
    }
}

#[cfg(test)]
mod streamline_sr_config_tests {
    use super::*;
    #[test]
    fn nr_strength_roundtrips_and_rejects_invalid_configuration() {
        for strength in [0, 50, 100, 200] {
            let mut settings = OtherSetting::default();
            settings.streamline_fg = false;
            settings.streamline_nr = true;
            settings.streamline_nr_intensity = strength;
            let encoded = serde_json::to_string(&settings).unwrap();
            assert_eq!(
                serde_json::from_str::<OtherSetting>(&encoded).unwrap(),
                settings
            );
        }
        for value in ["-1", "201", "256", "0.5", "null", "\"50\""] {
            let encoded = format!(r#"{{"streamline_nr_intensity":{value}}}"#);
            assert!(serde_json::from_str::<OtherSetting>(&encoded).is_err());
        }
    }
    #[test]
    fn legacy_settings_leave_sr_off_and_preserve_nvof_default() {
        let settings: OtherSetting =
            serde_json::from_str(r#"{"rename_yuzu_to_cemu":true}"#).unwrap();
        assert!(!settings.streamline_sr);
        assert!(settings.streamline_nvof);
        assert!(settings.streamline_fg);
        assert!(!settings.streamline_nr);
        assert_eq!(settings.streamline_nr_intensity, 100);
        assert_eq!(settings.streamline_sr_mode, StreamlineSrMode::Balanced);
        assert_eq!(settings.streamline_sr_preset, StreamlineSrPreset::J);
        assert!(settings.rename_yuzu_to_cemu);
    }
    #[test]
    fn sr_modes_roundtrip_and_reject_unknown_modes() {
        for mode in [
            StreamlineSrMode::Quality,
            StreamlineSrMode::Balanced,
            StreamlineSrMode::Performance,
            StreamlineSrMode::Dlaa,
        ] {
            let mut settings = OtherSetting::default();
            settings.streamline_sr = true;
            settings.streamline_sr_mode = mode;
            let encoded = serde_json::to_string(&settings).unwrap();
            assert_eq!(
                serde_json::from_str::<OtherSetting>(&encoded).unwrap(),
                settings
            );
        }
        assert!(
            serde_json::from_str::<OtherSetting>(r#"{"streamline_sr_mode":"invalid"}"#).is_err()
        );
    }
}
