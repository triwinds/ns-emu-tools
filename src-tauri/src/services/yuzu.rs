//! Yuzu 系列模拟器管理服务
//!
//! 提供 Eden/Citron 各发布分支安装、以及历史 Yuzu 安装目录的版本检测等功能

#[cfg(not(target_os = "macos"))]
use super::emulator_install::keep_shared_install_entry;
use super::emulator_install::{
    install_root, same_install_root, staging_dir, Replacement, INSTALL_FLOW_LOCK, INSTALL_PATH_LOCK,
};
use crate::config::{get_config, Config, YuzuConfig, CONFIG};
use crate::error::{AppError, AppResult};
use crate::models::release::ReleaseInfo;
use crate::models::yuzu_branch::{
    is_citron_branch, is_downloadable_yuzu_branch, normalize_downloadable_yuzu_branch,
    normalize_yuzu_branch, yuzu_user_dir_branch, CITRON_NIGHTLY_BRANCH, CITRON_STABLE_BRANCH,
    EDEN_BRANCH, EDEN_NIGHTLY_BRANCH, LEGACY_CITRON_BRANCH, LEGACY_YUZU_BRANCH, YUZU_EA_BRANCH,
    YUZU_MAINLINE_BRANCH,
};
use crate::models::{ProgressEvent, ProgressStatus, ProgressStep};
use crate::repositories::yuzu::{get_latest_change_log, get_yuzu_release_info_by_version};
use crate::services::downloader::{
    init_download_manager, DownloadBackend, DownloadOptions, DownloadProgress,
};
#[cfg(windows)]
use crate::services::downloader::{
    register_transient_download_manager, BytehaulBackend, DownloadManager,
};
use crate::services::installer::{
    cancelled_install_steps, cancelled_step, download_progress_step, emit_steps, error_step,
    is_cancelled_error_message, running_download_step, running_step, success_download_step,
    success_step, StepKind, STEP_CHECK_ENV, STEP_DOWNLOAD, STEP_EXTRACT, STEP_FETCH_VERSION,
    STEP_INSTALL, TITLE_CHECK_ENV, TITLE_EXTRACT, TITLE_FETCH_VERSION, TITLE_INSTALL,
};
#[cfg(not(target_os = "macos"))]
use crate::services::msvc::check_and_install_msvc;
use crate::services::network::get_download_source_name;
use crate::utils::archive::uncompress;
#[cfg(target_os = "macos")]
use crate::utils::{finalize_macos_app_install, get_macos_bundle_executable_path};
use crate::utils::{is_process_running_at_path, spawn_blocking_io, write_string_atomic};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use std::time::UNIX_EPOCH;
use tracing::{debug, info, warn};
#[cfg(any(target_os = "macos", test))]
use uuid::Uuid;

/// 支持的模拟器可执行文件/应用列表
#[cfg(target_os = "macos")]
const DETECT_EXE_LIST: &[&str] = &["Eden.app", "Citron.app", "yuzu.app"];

#[cfg(not(target_os = "macos"))]
const DETECT_EXE_LIST: &[&str] = &["yuzu.exe", "eden.exe", "citron.exe", "suzu.exe", "cemu.exe"];

const EDEN_NAME: &str = "Eden";
const YUZU_INSTALL_METADATA_FILE: &str = ".ns-emu-tools-install.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct YuzuInstallMetadata {
    version: String,
    branch: String,
    executable_name: String,
    executable_size: u64,
    executable_modified_secs: Option<u64>,
}

fn emit_step<F>(on_event: &F, step: ProgressStep)
where
    F: Fn(ProgressEvent),
{
    on_event(ProgressEvent::StepUpdate { step });
}

fn emulator_download_title(branch: &str) -> String {
    format!("下载 {}", get_emu_name(branch))
}

/// 获取模拟器名称
pub fn get_emu_name(branch: &str) -> &'static str {
    match normalize_yuzu_branch(branch) {
        Some(EDEN_BRANCH) => EDEN_NAME,
        Some(EDEN_NIGHTLY_BRANCH) => "Eden Nightly",
        Some(CITRON_STABLE_BRANCH) => "Citron Stable",
        Some(CITRON_NIGHTLY_BRANCH) => "Citron Nightly",
        Some(YUZU_EA_BRANCH) => "Yuzu EA",
        Some(YUZU_MAINLINE_BRANCH | LEGACY_YUZU_BRANCH) => "Yuzu",
        _ => "Yuzu",
    }
}

pub fn normalize_yuzu_branch_for_config(branch: &str) -> String {
    if is_downloadable_yuzu_branch(branch) {
        normalize_downloadable_yuzu_branch(branch)
            .unwrap()
            .to_string()
    } else {
        normalize_yuzu_branch(branch).unwrap_or(branch).to_string()
    }
}

fn unsupported_install_branch_error(branch: &str) -> AppError {
    AppError::InvalidArgument(format!(
        "不支持的分支: {}，当前支持 eden、eden-nightly、citron-stable、citron-nightly",
        branch
    ))
}

fn require_downloadable_yuzu_branch(branch: &str) -> AppResult<&'static str> {
    normalize_downloadable_yuzu_branch(branch)
        .ok_or_else(|| unsupported_install_branch_error(branch))
}

#[cfg(any(target_os = "linux", test))]
fn unsupported_citron_linux_error() -> AppError {
    AppError::Unsupported(
        "Citron Linux AppImage 安装暂未支持，请改用 Windows 或 macOS 安装包".to_string(),
    )
}

fn validate_yuzu_install_platform(branch: &str) -> AppResult<()> {
    let branch = require_downloadable_yuzu_branch(branch)?;
    if matches!(branch, EDEN_BRANCH | EDEN_NIGHTLY_BRANCH) {
        return Ok(());
    }

    if is_citron_branch(branch) {
        #[cfg(target_os = "linux")]
        {
            return Err(unsupported_citron_linux_error());
        }

        #[cfg(not(target_os = "linux"))]
        {
            return Ok(());
        }
    }

    Err(unsupported_install_branch_error(branch))
}

fn yuzu_install_metadata_path(yuzu_path: &Path) -> PathBuf {
    yuzu_path.join(YUZU_INSTALL_METADATA_FILE)
}

#[cfg(target_os = "macos")]
fn yuzu_install_metadata_path_for_exe(exe_path: &Path) -> Option<PathBuf> {
    let app_path = exe_path.ancestors().find(|ancestor| {
        ancestor
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
    })?;

    app_path.parent().map(yuzu_install_metadata_path)
}

#[cfg(not(target_os = "macos"))]
fn yuzu_install_metadata_path_for_exe(exe_path: &Path) -> Option<PathBuf> {
    exe_path.parent().map(yuzu_install_metadata_path)
}

fn executable_modified_secs(metadata: &std::fs::Metadata) -> Option<u64> {
    metadata
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs())
}

fn executable_install_fingerprint(exe_path: &Path) -> AppResult<(String, u64, Option<u64>)> {
    let metadata = std::fs::metadata(exe_path)?;
    let executable_name = exe_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            AppError::InvalidArgument(format!(
                "无法获取模拟器可执行文件名称: {}",
                exe_path.display()
            ))
        })?
        .to_string();

    Ok((
        executable_name,
        metadata.len(),
        executable_modified_secs(&metadata),
    ))
}

#[cfg(test)]
fn write_yuzu_install_metadata(yuzu_path: &Path, version: &str, branch: &str) -> AppResult<()> {
    #[cfg(target_os = "macos")]
    let exe = get_default_macos_bundle_path(yuzu_path, branch)
        .join("Contents/MacOS")
        .join(get_default_macos_executable_name(branch));
    #[cfg(not(target_os = "macos"))]
    let exe = yuzu_path.join(yuzu_program_name(branch));
    record_yuzu_install(yuzu_path, &exe, version, branch)
}

fn record_yuzu_install(
    yuzu_path: &Path,
    exe_path: &Path,
    version: &str,
    branch: &str,
) -> AppResult<()> {
    let (executable_name, executable_size, executable_modified_secs) =
        executable_install_fingerprint(exe_path)?;

    let metadata = YuzuInstallMetadata {
        version: version.to_string(),
        branch: normalize_yuzu_branch_for_config(branch),
        executable_name,
        executable_size,
        executable_modified_secs,
    };
    let content = serde_json::to_string_pretty(&metadata)?;
    write_string_atomic(&yuzu_install_metadata_path(yuzu_path), &content)
}

fn detect_yuzu_version_from_install_metadata(exe_path: &Path) -> Option<(String, Option<String>)> {
    let metadata_path = yuzu_install_metadata_path_for_exe(exe_path)?;
    let content = std::fs::read_to_string(&metadata_path).ok()?;
    let metadata: YuzuInstallMetadata = serde_json::from_str(&content).ok()?;
    let branch = normalize_yuzu_branch(&metadata.branch)?;

    let (executable_name, executable_size, executable_modified_secs) =
        executable_install_fingerprint(exe_path).ok()?;
    if !metadata
        .executable_name
        .eq_ignore_ascii_case(&executable_name)
        || metadata.executable_size != executable_size
        || metadata.executable_modified_secs != executable_modified_secs
    {
        debug!(
            "安装元数据与当前可执行文件不匹配，跳过版本回退检测: {}",
            metadata_path.display()
        );
        return None;
    }

    if metadata.version.trim().is_empty() {
        return None;
    }

    Some((metadata.version, Some(branch.to_string())))
}

fn preferred_yuzu_user_dir_names(branch: &str) -> Vec<&'static str> {
    let mut names = Vec::new();

    if let Some(primary) = yuzu_user_dir_branch(branch) {
        names.push(primary);
    }

    for fallback in [EDEN_BRANCH, LEGACY_YUZU_BRANCH, LEGACY_CITRON_BRANCH] {
        if !names.contains(&fallback) {
            names.push(fallback);
        }
    }

    names
}

#[cfg(not(target_os = "windows"))]
fn default_yuzu_user_dir_name(branch: &str) -> &'static str {
    yuzu_user_dir_branch(branch).unwrap_or(EDEN_BRANCH)
}

fn find_existing_yuzu_user_dir(base_dir: &Path, branch: &str) -> Option<PathBuf> {
    preferred_yuzu_user_dir_names(branch)
        .into_iter()
        .map(|name| base_dir.join(name))
        .find(|path| path.exists())
}

#[cfg(target_os = "macos")]
fn get_macos_bundle_spec(branch: &str) -> Option<(&'static str, &'static str)> {
    match normalize_yuzu_branch(branch) {
        Some(EDEN_BRANCH | EDEN_NIGHTLY_BRANCH) => Some(("Eden.app", "Eden")),
        Some(CITRON_STABLE_BRANCH | CITRON_NIGHTLY_BRANCH) => Some(("Citron.app", "Citron")),
        Some(YUZU_MAINLINE_BRANCH | YUZU_EA_BRANCH | LEGACY_YUZU_BRANCH) => {
            Some(("yuzu.app", "yuzu"))
        }
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn macos_bundle_search_order(preferred_branch: &str) -> Vec<&'static str> {
    let mut order = Vec::new();

    if let Some(branch) = yuzu_user_dir_branch(preferred_branch) {
        order.push(branch);
    }

    for fallback in [EDEN_BRANCH, LEGACY_YUZU_BRANCH, LEGACY_CITRON_BRANCH] {
        if !order.contains(&fallback) {
            order.push(fallback);
        }
    }

    order
}

#[cfg(target_os = "macos")]
fn resolve_existing_macos_bundle(yuzu_path: &Path, preferred_branch: &str) -> Option<PathBuf> {
    for branch in macos_bundle_search_order(preferred_branch) {
        let Some((app_name, _)) = get_macos_bundle_spec(branch) else {
            continue;
        };

        let app_path = yuzu_path.join(app_name);
        if app_path.exists() {
            return Some(app_path);
        }
    }

    None
}

#[cfg(target_os = "macos")]
fn get_default_macos_bundle_path(yuzu_path: &Path, preferred_branch: &str) -> PathBuf {
    let (app_name, _) = get_macos_bundle_spec(preferred_branch).unwrap_or(("Eden.app", "Eden"));
    yuzu_path.join(app_name)
}

#[cfg(target_os = "macos")]
fn get_default_macos_executable_name(preferred_branch: &str) -> &'static str {
    get_macos_bundle_spec(preferred_branch)
        .map(|(_, executable_name)| executable_name)
        .unwrap_or("Eden")
}

#[cfg(target_os = "macos")]
fn infer_branch_from_macos_app_name(app_name: &str) -> Option<String> {
    match app_name {
        "Eden.app" => Some(EDEN_BRANCH.to_string()),
        "Citron.app" => Some(CITRON_STABLE_BRANCH.to_string()),
        "yuzu.app" => Some(YUZU_MAINLINE_BRANCH.to_string()),
        _ => None,
    }
}

/// 选择 macOS 下载资源
#[cfg(any(target_os = "macos", test))]
fn select_macos_asset(
    release_info: &crate::models::release::ReleaseInfo,
    branch: &str,
) -> Option<String> {
    let branch = normalize_downloadable_yuzu_branch(branch)?;

    for asset in &release_info.assets {
        let name = &asset.name;

        // 排除其他平台的文件
        let name_lower = name.to_lowercase();
        if name_lower.contains("windows")
            || name_lower.contains("linux")
            || name_lower.contains("android")
        {
            continue;
        }

        match branch {
            EDEN_BRANCH | EDEN_NIGHTLY_BRANCH
                if name_lower.starts_with("eden-macos-")
                    && (name_lower.ends_with(".tar.gz") || name_lower.ends_with(".dmg")) =>
            {
                debug!("选择 Eden macOS 资源: {}", name);
                return Some(asset.download_url.clone());
            }
            CITRON_STABLE_BRANCH | CITRON_NIGHTLY_BRANCH
                if name_lower.starts_with("citron-macos-") && name_lower.ends_with(".dmg") =>
            {
                debug!("选择 Citron macOS DMG 资源: {}", name);
                return Some(asset.download_url.clone());
            }
            _ => {}
        }
    }
    None
}

#[cfg(any(target_os = "windows", test))]
fn select_windows_asset(
    release_info: &crate::models::release::ReleaseInfo,
    branch: &str,
) -> Option<String> {
    let branch = normalize_downloadable_yuzu_branch(branch)?;

    match branch {
        EDEN_NIGHTLY_BRANCH => {
            select_eden_nightly_windows_asset(release_info, std::env::consts::ARCH)
        }
        EDEN_BRANCH => {
            for asset in &release_info.assets {
                let name = asset.name.to_lowercase();
                debug!("检查资源: {} (size: {})", asset.name, asset.size);

                if name.ends_with(".7z") {
                    debug!("选择 .7z 资源: {}", asset.name);
                    return Some(asset.download_url.clone());
                } else if name.starts_with("windows-yuzu-ea-") && name.ends_with(".zip") {
                    debug!("选择 Yuzu EA .zip 资源: {}", asset.name);
                    return Some(asset.download_url.clone());
                } else if name.starts_with("eden-windows-") && name.ends_with(".zip") {
                    debug!("选择 Eden .zip 资源: {}", asset.name);
                    return Some(asset.download_url.clone());
                }
            }
            None
        }
        CITRON_STABLE_BRANCH | CITRON_NIGHTLY_BRANCH => release_info
            .assets
            .iter()
            .find(|asset| {
                let name = asset.name.to_lowercase();
                name.starts_with("citron-windows-")
                    && name.contains("-x64-msvc")
                    && name.ends_with(".zip")
            })
            .or_else(|| {
                release_info.assets.iter().find(|asset| {
                    let name = asset.name.to_lowercase();
                    name.starts_with("citron-windows-")
                        && name.contains("-x64-clangtron")
                        && name.ends_with(".zip")
                })
            })
            .map(|asset| {
                debug!("选择 Citron Windows 资源: {}", asset.name);
                asset.download_url.clone()
            }),
        _ => None,
    }
}

#[cfg(any(target_os = "windows", test))]
fn select_eden_nightly_windows_asset(
    release_info: &crate::models::release::ReleaseInfo,
    arch: &str,
) -> Option<String> {
    let suffixes: &[&str] = match arch {
        "x86_64" => &[
            "-amd64-clang-pgo.zip",
            "-amd64-msvc-standard.zip",
            "-amd64-gcc-standard.zip",
        ],
        "aarch64" => &["-arm64-clang-pgo.zip", "-arm64-clang-standard.zip"],
        _ => return None,
    };
    suffixes.iter().find_map(|suffix| {
        release_info.assets.iter().find_map(|asset| {
            let name = asset.name.to_ascii_lowercase();
            (name.starts_with("eden-windows-") && name.ends_with(suffix))
                .then(|| asset.download_url.clone())
        })
    })
}

pub fn select_current_platform_yuzu_asset(
    release_info: &crate::models::release::ReleaseInfo,
    branch: &str,
) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        select_macos_asset(release_info, branch)
    }

    #[cfg(target_os = "windows")]
    {
        select_windows_asset(release_info, branch)
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (release_info, branch);
        None
    }
}

/// 下载 Eden
///
/// # 参数
/// * `target_version` - 目标版本
/// * `branch` - Eden/Citron 发布分支
/// * `on_progress` - 进度回调
///
/// # 返回
/// 下载文件的路径
pub async fn download_yuzu<F>(
    target_version: &str,
    branch: &str,
    on_progress: F,
) -> AppResult<PathBuf>
where
    F: Fn(DownloadProgress) + Send + 'static,
{
    let branch = require_downloadable_yuzu_branch(branch)?;
    validate_yuzu_install_platform(branch)?;
    let config = get_config();
    let backend = DownloadBackend::from(config.setting.download.backend.as_str());
    let release =
        fetch_yuzu_release(target_version, branch, get_yuzu_release_info_by_version).await?;
    download_yuzu_release(&release, branch, backend, on_progress).await
}

async fn fetch_yuzu_release<'a, Fut>(
    version: &'a str,
    branch: &'a str,
    fetch: impl FnOnce(&'a str, &'a str) -> Fut,
) -> AppResult<ReleaseInfo>
where
    Fut: std::future::Future<Output = AppResult<ReleaseInfo>>,
{
    let release = fetch(version, branch).await?;
    if release.tag_name.is_empty() {
        return Err(AppError::Emulator(format!(
            "未找到 {} 版本: {}",
            get_emu_name(branch),
            version
        )));
    }
    Ok(release)
}

async fn download_yuzu_release<F>(
    release_info: &ReleaseInfo,
    branch: &str,
    backend: DownloadBackend,
    on_progress: F,
) -> AppResult<PathBuf>
where
    F: Fn(DownloadProgress) + Send + 'static,
{
    debug!(
        "找到版本: {}, 资源数量: {}",
        release_info.tag_name,
        release_info.assets.len()
    );

    // 查找下载 URL - 根据平台选择
    let download_url: Option<String> = select_current_platform_yuzu_asset(release_info, branch);

    let url = download_url.ok_or_else(|| {
        warn!("无法找到合适的下载资源");
        AppError::Emulator(format!("无法获取 {} 下载链接", get_emu_name(branch)))
    })?;

    info!("开始下载 {}，来源：{}", get_emu_name(branch), url);

    // 使用统一下载接口
    debug!("创建下载任务");
    let options = yuzu_download_options(&url, branch, backend);

    #[cfg(windows)]
    let citron_rust = if is_citron_branch(branch) && backend != DownloadBackend::Aria2 {
        // A GitHub redirect can leave bytehaul's driver unusable for the next
        // download. Give each Citron transfer its own driver and cancellation scope.
        match BytehaulBackend::from_config() {
            Ok(manager) => Some(std::sync::Arc::new(manager)),
            Err(error) if backend == DownloadBackend::Auto => {
                warn!("无法初始化 Citron Rust 下载器，使用自动后端: {}", error);
                None
            }
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    #[cfg(windows)]
    let _registration = citron_rust
        .as_ref()
        .map(|manager| register_transient_download_manager(manager.clone()));
    #[cfg(windows)]
    let download_manager = match citron_rust {
        Some(manager) => manager as std::sync::Arc<dyn DownloadManager>,
        None => init_download_manager(backend).await?,
    };
    #[cfg(not(windows))]
    let download_manager = init_download_manager(backend).await?;

    let result = download_manager
        .download_and_wait(&url, options, Box::new(on_progress))
        .await?;

    info!("下载完成: {}", result.path.display());
    debug!("下载文件大小：{} 字节", result.size);

    Ok(result.path)
}

fn yuzu_download_options(url: &str, branch: &str, backend: DownloadBackend) -> DownloadOptions {
    let options = DownloadOptions {
        use_github_mirror: url.contains("github.com"),
        ..Default::default()
    };
    // Citron's release hosts fail or stall in bytehaul's parallel range path on
    // Windows. Keep the Rust backend and stream the asset over one connection.
    if cfg!(windows) && is_citron_branch(branch) && backend != DownloadBackend::Aria2 {
        return DownloadOptions {
            split: 1,
            max_connection_per_server: 1,
            ..options
        };
    }
    options
}

/// 解压 Yuzu 安装包
///
/// # 参数
/// * `package_path` - 压缩包路径
/// * `target_dir` - 解压目标目录，如果为 None 则使用临时目录
///
/// # 返回
/// 解压后的目录路径
pub fn unzip_yuzu(package_path: &Path, target_dir: Option<&Path>) -> AppResult<PathBuf> {
    info!("解压 Yuzu 文件: {}", package_path.display());
    debug!(
        "解压包大小: {} bytes",
        package_path.metadata().map(|m| m.len()).unwrap_or(0)
    );

    let extract_dir = target_dir
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::env::temp_dir());

    debug!("解压目标目录: {}", extract_dir.display());

    // 解压文件
    uncompress(package_path, &extract_dir, false)?;

    info!("解压完成: {}", extract_dir.display());
    Ok(extract_dir)
}

async fn validate_yuzu_release_step<'a, F, Fut>(
    target_version: &'a str,
    branch: &'a str,
    on_event: &F,
    fetch: impl FnOnce(&'a str, &'a str) -> Fut,
) -> AppResult<ReleaseInfo>
where
    F: Fn(ProgressEvent),
    Fut: std::future::Future<Output = AppResult<ReleaseInfo>>,
{
    emit_step(
        on_event,
        running_step(STEP_FETCH_VERSION, TITLE_FETCH_VERSION),
    );
    let release = fetch_yuzu_release(target_version, branch, fetch).await;
    emit_step(
        on_event,
        match &release {
            Ok(_) => success_step(STEP_FETCH_VERSION, TITLE_FETCH_VERSION),
            Err(error) => error_step(
                STEP_FETCH_VERSION,
                TITLE_FETCH_VERSION,
                StepKind::Normal,
                error.to_string(),
            ),
        },
    );
    release
}

async fn get_yuzu_install_package<'a, F, Fut>(
    target_version: &'a str,
    branch: &'a str,
    backend: DownloadBackend,
    on_event: &F,
    fetch: impl FnOnce(&'a str, &'a str) -> Fut,
) -> AppResult<PathBuf>
where
    F: Fn(ProgressEvent) + Send + Sync + 'static + Clone,
    Fut: std::future::Future<Output = AppResult<ReleaseInfo>>,
{
    let release = validate_yuzu_release_step(target_version, branch, on_event, fetch).await?;
    download_yuzu_package_step(&release, branch, backend, on_event.clone()).await
}

fn yuzu_download_source_origin(branch: &str) -> &'static str {
    match normalize_yuzu_branch(branch) {
        Some(EDEN_BRANCH) => "https://git.eden-emu.dev",
        Some(EDEN_NIGHTLY_BRANCH) => "https://nightly.eden-emu.dev",
        Some(CITRON_STABLE_BRANCH) => "https://git.mythrax-rs.org",
        Some(CITRON_NIGHTLY_BRANCH) => "https://github.com/citron-neo/CI",
        _ => "https://github.com",
    }
}

async fn download_yuzu_package_step<F>(
    release: &ReleaseInfo,
    branch: &str,
    backend: DownloadBackend,
    on_event: F,
) -> AppResult<PathBuf>
where
    F: Fn(ProgressEvent) + Send + Sync + 'static + Clone,
{
    let download_title = emulator_download_title(branch);
    let download_source = get_download_source_name(yuzu_download_source_origin(branch));
    emit_step(
        &on_event,
        running_download_step(STEP_DOWNLOAD, download_title.clone()),
    );

    let on_event_clone = on_event.clone();
    let progress_download_source = download_source.clone();
    let branch_for_progress = branch.to_string();
    let package_path = match download_yuzu_release(release, branch, backend, move |progress| {
        emit_step(
            &on_event_clone,
            download_progress_step(
                STEP_DOWNLOAD,
                emulator_download_title(&branch_for_progress),
                &progress,
                Some(progress_download_source.clone()),
            ),
        );
    })
    .await
    {
        Ok(path) => path,
        Err(error) => {
            let error_message = error.to_string();

            if is_cancelled_error_message(&error_message) {
                emit_steps(
                    &on_event,
                    [
                        cancelled_step(STEP_DOWNLOAD, download_title, StepKind::Download)
                            .with_download_source(download_source.clone()),
                        cancelled_step(STEP_EXTRACT, TITLE_EXTRACT, StepKind::Normal),
                        cancelled_step(STEP_INSTALL, TITLE_INSTALL, StepKind::Normal),
                        cancelled_step(STEP_CHECK_ENV, TITLE_CHECK_ENV, StepKind::Normal),
                    ],
                );
                return Err(error);
            }

            emit_step(
                &on_event,
                error_step(
                    STEP_DOWNLOAD,
                    emulator_download_title(branch),
                    StepKind::Download,
                    error_message,
                )
                .with_download_source(download_source),
            );
            return Err(error);
        }
    };

    emit_step(
        &on_event,
        success_download_step(STEP_DOWNLOAD, emulator_download_title(branch)),
    );
    Ok(package_path)
}

#[cfg(any(target_os = "macos", test))]
fn normalize_citron_bundle_name(installed_app: &Path) -> AppResult<PathBuf> {
    let bundle_name = installed_app
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| AppError::Extract("无法获取 Citron .app 名称".to_string()))?;

    if bundle_name == "Citron.app" {
        return Ok(installed_app.to_path_buf());
    }

    if !bundle_name.eq_ignore_ascii_case("Citron.app") {
        return Err(AppError::Extract(format!(
            "Citron DMG 中的应用名称为 {}，期望 Citron.app",
            bundle_name
        )));
    }

    let parent_dir = installed_app
        .parent()
        .ok_or_else(|| AppError::Extract("无法获取 Citron .app 父目录".to_string()))?;
    let normalized_app = parent_dir.join("Citron.app");
    let temp_app = parent_dir.join(format!(".citron-rename-{}.app", Uuid::new_v4()));

    std::fs::rename(installed_app, &temp_app)?;
    std::fs::rename(&temp_app, &normalized_app)?;

    Ok(normalized_app)
}

#[cfg(target_os = "macos")]
fn extract_yuzu_bundle(package: &Path, staging: &Path, branch: &str) -> AppResult<PathBuf> {
    let (app_name, fallback) = get_macos_bundle_spec(branch).unwrap();
    let app = if is_citron_branch(branch) || package.extension().is_some_and(|ext| ext == "dmg") {
        crate::utils::archive::extract_dmg(package, staging)?
    } else {
        crate::utils::archive::extract_and_install_app_from_tar_gz(package, staging, app_name)?
    };
    let app = if is_citron_branch(branch) {
        normalize_citron_bundle_name(&app)?
    } else {
        app
    };
    if app
        .file_name()
        .is_none_or(|name| !name.eq_ignore_ascii_case(app_name))
    {
        return Err(AppError::Extract(format!("安装包缺少 {}", app_name)));
    }
    super::emulator_install::bundle_executable(&app, fallback)?;
    Ok(app)
}

#[cfg(not(target_os = "macos"))]
fn yuzu_program_name(branch: &str) -> &'static str {
    match normalize_yuzu_branch(branch) {
        Some(EDEN_BRANCH | EDEN_NIGHTLY_BRANCH) => "eden.exe",
        Some(CITRON_STABLE_BRANCH | CITRON_NIGHTLY_BRANCH) => "citron.exe",
        _ => "yuzu.exe",
    }
}

#[cfg(not(target_os = "macos"))]
fn validate_yuzu_staging(staging: &Path, branch: &str) -> AppResult<()> {
    let program = staging.join(yuzu_program_name(branch));
    if !super::emulator_install::is_staged_file(staging, &program) {
        return Err(AppError::Extract(format!(
            "安装包缺少程序入口: {}",
            program.display()
        )));
    }
    Ok(())
}

async fn install_yuzu_package<F>(
    package_path: &Path,
    yuzu_path: &Path,
    branch: &'static str,
    #[cfg(not(target_os = "macos"))] rename_to_cemu: bool,
    on_event: F,
) -> AppResult<PathBuf>
where
    F: Fn(ProgressEvent) + Send + Sync + 'static + Clone,
{
    emit_step(&on_event, running_step(STEP_EXTRACT, TITLE_EXTRACT));
    let package = package_path.to_path_buf();
    let root = yuzu_path.to_path_buf();
    let extracted = spawn_blocking_io("extract_yuzu_package", move || {
        let staging = staging_dir(&root, ".yuzu-install-").inspect_err(|error| {
            warn!("创建安装暂存目录失败: {}", error);
        })?;
        #[cfg(target_os = "macos")]
        let program = extract_yuzu_bundle(&package, staging.path(), branch)?;
        #[cfg(not(target_os = "macos"))]
        {
            unzip_yuzu(&package, Some(staging.path()))?;
            validate_yuzu_staging(staging.path(), branch)?;
        }
        #[cfg(not(target_os = "macos"))]
        let program = ();
        Ok((staging, program))
    })
    .await;

    let (staging, program) = match extracted {
        Ok(result) => result,
        Err(error) => {
            emit_step(
                &on_event,
                error_step(
                    STEP_EXTRACT,
                    TITLE_EXTRACT,
                    StepKind::Normal,
                    error.to_string(),
                ),
            );
            return Err(error);
        }
    };
    #[cfg(not(target_os = "macos"))]
    let () = program;
    emit_step(&on_event, success_step(STEP_EXTRACT, TITLE_EXTRACT));
    emit_step(&on_event, running_step(STEP_INSTALL, TITLE_INSTALL));

    let root = yuzu_path.to_path_buf();
    let installed = spawn_blocking_io("install_yuzu_files", move || {
        #[cfg(not(target_os = "macos"))]
        let cemu = root.join("cemu.exe");
        #[cfg(not(target_os = "macos"))]
        let managed_cemu =
            rename_to_cemu && detect_yuzu_version_from_install_metadata(&cemu).is_some();
        let installed = Replacement::run(
            &root,
            || {
                let running = is_target_app_running_at(&root, branch);
                #[cfg(not(target_os = "macos"))]
                let running = running || (managed_cemu && is_process_running_at_path(&cemu));
                if running {
                    return Err(AppError::Process(format!(
                        "{} 正在运行，请先关闭模拟器后重试",
                        get_emu_name(branch)
                    )));
                }
                Ok(())
            },
            |replacement| {
                #[cfg(target_os = "macos")]
                {
                    let app = get_default_macos_bundle_path(&root, branch);
                    replacement.replace_directory(&program, &app)?;
                    finalize_macos_app_install(
                        &app,
                        Some(get_default_macos_executable_name(branch)),
                    )
                }

                #[cfg(not(target_os = "macos"))]
                {
                    let name = yuzu_program_name(branch);
                    let exe = root.join(name);
                    if exe.is_dir() {
                        return Err(AppError::Emulator(format!(
                            "无法覆盖目录: {}",
                            exe.display()
                        )));
                    }
                    replacement.displace(&exe)?;
                    replacement.overlay(staging.path(), &root, |entry| {
                        let name_str = entry.to_string_lossy();
                        let is_source = name_str.starts_with("yuzu-windows-msvc-source-")
                            && name_str.ends_with(".tar.xz");
                        !is_source
                            && keep_shared_install_entry(entry, name)
                            && !super::emulator_install::is_ryujinx_program(entry)
                    })?;

                    if rename_to_cemu && (!cemu.exists() || managed_cemu) {
                        replacement.displace(&cemu)?;
                        replacement.rename_new_file(&exe, &cemu)?;
                        info!("正在将 {} 重命名为 cemu.exe", exe.display());
                        return Ok(cemu.clone());
                    }
                    Ok(exe)
                }
            },
        )?;
        staging.close()?;
        Ok(installed)
    })
    .await;

    match installed {
        Ok(exe) => {
            emit_step(&on_event, success_step(STEP_INSTALL, TITLE_INSTALL));
            Ok(exe)
        }
        Err(error) => {
            emit_step(
                &on_event,
                error_step(
                    STEP_INSTALL,
                    TITLE_INSTALL,
                    StepKind::Normal,
                    error.to_string(),
                ),
            );
            Err(error)
        }
    }
}

#[cfg(not(target_os = "macos"))]
async fn run_windows_runtime_check_step<F>(on_event: F) -> AppResult<()>
where
    F: Fn(ProgressEvent) + Send + Sync + 'static + Clone,
{
    emit_step(&on_event, running_step(STEP_CHECK_ENV, TITLE_CHECK_ENV));

    if let Err(error) = check_and_install_msvc().await {
        warn!("MSVC 运行库检查失败: {}", error);
        emit_step(
            &on_event,
            error_step(
                STEP_CHECK_ENV,
                TITLE_CHECK_ENV,
                StepKind::Normal,
                error.to_string(),
            ),
        );
        return Ok(());
    }

    emit_step(&on_event, success_step(STEP_CHECK_ENV, TITLE_CHECK_ENV));
    Ok(())
}

/// 安装 Eden 模拟器。
pub async fn install_eden<F>(target_version: &str, on_event: F) -> AppResult<()>
where
    F: Fn(ProgressEvent) + Send + Sync + 'static + Clone,
{
    let config = get_config();
    let root = install_root(&config.yuzu.yuzu_path);
    let _install_guard = INSTALL_FLOW_LOCK.lock().await;
    download_and_install_yuzu(target_version, EDEN_BRANCH, &root, &config, false, on_event)
        .await
        .map(|_| ())
}

pub async fn install_citron<F>(target_version: &str, branch: &str, on_event: F) -> AppResult<()>
where
    F: Fn(ProgressEvent) + Send + Sync + 'static + Clone,
{
    let branch = require_downloadable_yuzu_branch(branch)?;
    if !is_citron_branch(branch) {
        return Err(unsupported_install_branch_error(branch));
    }

    let config = get_config();
    let root = install_root(&config.yuzu.yuzu_path);
    let _install_guard = INSTALL_FLOW_LOCK.lock().await;
    download_and_install_yuzu(target_version, branch, &root, &config, false, on_event)
        .await
        .map(|_| ())
}

async fn download_and_install_yuzu<F>(
    target_version: &str,
    branch: &'static str,
    yuzu_path: &Path,
    config: &Config,
    rename_to_cemu: bool,
    on_event: F,
) -> AppResult<PathBuf>
where
    F: Fn(ProgressEvent) + Send + Sync + 'static + Clone,
{
    #[cfg(target_os = "macos")]
    let _ = rename_to_cemu;

    info!("开始安装 {} 版本: {}", get_emu_name(branch), target_version);
    validate_yuzu_install_platform(branch)?;
    let backend = DownloadBackend::from(config.setting.download.backend.as_str());
    let package_path = get_yuzu_install_package(
        target_version,
        branch,
        backend,
        &on_event,
        get_yuzu_release_info_by_version,
    )
    .await?;

    let executable = install_yuzu_package(
        &package_path,
        yuzu_path,
        branch,
        #[cfg(not(target_os = "macos"))]
        rename_to_cemu,
        on_event.clone(),
    )
    .await?;

    #[cfg(target_os = "macos")]
    emit_step(&on_event, success_step(STEP_CHECK_ENV, TITLE_CHECK_ENV));

    #[cfg(not(target_os = "macos"))]
    run_windows_runtime_check_step(on_event.clone()).await?;

    if config.setting.download.auto_delete_after_install {
        let _ = std::fs::remove_file(&package_path);
    }

    Ok(executable)
}

/// 删除旧的模拟器（仅删除当前分支对应的）。
pub fn remove_target_app(branch: &str) -> AppResult<()> {
    let root = get_config().yuzu.yuzu_path;

    #[cfg(target_os = "macos")]
    {
        let Some((app_name, _)) = get_macos_bundle_spec(branch) else {
            return Ok(());
        };
        let app = root.join(app_name);
        if app.exists() {
            std::fs::remove_dir_all(app)?;
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        let Some(branch) = normalize_downloadable_yuzu_branch(branch) else {
            return Ok(());
        };
        let exe = root.join(yuzu_program_name(branch));
        if exe.exists() {
            std::fs::remove_file(exe)?;
        }
    }
    Ok(())
}

/// 检查当前分支将被替换的模拟器程序是否仍在运行。
pub fn is_target_app_running(branch: &str) -> bool {
    is_target_app_running_at(&get_config().yuzu.yuzu_path, branch)
}

pub(crate) fn is_target_app_running_at(yuzu_path: &Path, branch: &str) -> bool {
    #[cfg(target_os = "macos")]
    let exe = {
        let Some((app_name, fallback)) = get_macos_bundle_spec(branch) else {
            return false;
        };
        let app = yuzu_path.join(app_name);
        get_macos_bundle_executable_path(&app, Some(fallback))
            .unwrap_or_else(|_| app.join("Contents/MacOS").join(fallback))
    };
    #[cfg(not(target_os = "macos"))]
    let exe = {
        let Some(branch) = normalize_downloadable_yuzu_branch(branch) else {
            return false;
        };
        yuzu_path.join(yuzu_program_name(branch))
    };

    let running = is_process_running_at_path(&exe);
    if running {
        info!("检测到正在运行的模拟器: {}", exe.display());
    }
    running
}

/// 删除所有模拟器可执行文件（已废弃，使用 remove_target_app 代替）
#[deprecated(note = "使用 remove_target_app 代替，以避免误删其他分支的应用")]
pub fn remove_all_executable_file() -> AppResult<()> {
    info!("删除旧模拟器可执行文件");

    let config = get_config();
    let yuzu_path = PathBuf::from(&config.yuzu.yuzu_path);

    #[cfg(target_os = "macos")]
    {
        for app_name in DETECT_EXE_LIST {
            let app_path = yuzu_path.join(app_name);
            if app_path.exists() {
                info!("删除: {}", app_path.display());
                std::fs::remove_dir_all(&app_path)?;
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        for exe_name in DETECT_EXE_LIST {
            let exe_path = yuzu_path.join(exe_name);
            if exe_path.exists() {
                info!("删除: {}", exe_path.display());
                std::fs::remove_file(&exe_path)?;
            }
        }
    }

    Ok(())
}

/// 安装 Eden
///
/// # 参数
/// * `target_version` - 目标版本
/// * `branch` - 分支 (eden)
/// * `on_event` - 事件回调
pub async fn install_yuzu<F>(target_version: &str, branch: &str, on_event: F) -> AppResult<()>
where
    F: Fn(ProgressEvent) + Send + Sync + 'static + Clone,
{
    let config = get_config();
    let root = install_root(&config.yuzu.yuzu_path);
    install_yuzu_at(target_version, branch, config, root, on_event).await
}

pub(crate) async fn install_yuzu_at<F>(
    target_version: &str,
    branch: &str,
    config: Config,
    yuzu_path: PathBuf,
    on_event: F,
) -> AppResult<()>
where
    F: Fn(ProgressEvent) + Send + Sync + 'static + Clone,
{
    let branch = require_downloadable_yuzu_branch(branch)?;
    let _install_guard = INSTALL_FLOW_LOCK.lock().await;
    let installed = yuzu_config_for_install(&config.yuzu, &yuzu_path);
    let current_branch = normalize_yuzu_branch(&installed.branch).unwrap_or(&installed.branch);
    if installed.yuzu_version.as_deref() == Some(target_version) && current_branch == branch {
        warn!("当前已是目标版本，跳过安装");
        emit_step(
            &on_event,
            success_step(
                STEP_FETCH_VERSION,
                format!(
                    "当前已是目标版本 {} ({}),跳过安装",
                    target_version,
                    get_emu_name(branch)
                ),
            ),
        );
        emit_steps(
            &on_event,
            cancelled_install_steps(emulator_download_title(branch)),
        );
        return Ok(());
    }

    let executable = download_and_install_yuzu(
        target_version,
        branch,
        &yuzu_path,
        &config,
        config.setting.other.rename_yuzu_to_cemu,
        on_event,
    )
    .await?;

    // The fingerprint belongs to the new program even if saving config fails.
    if let Err(error) = record_yuzu_install(&yuzu_path, &executable, target_version, branch) {
        warn!("保存模拟器安装元数据失败: {}", error);
    }
    save_yuzu_install_result(&installed, &yuzu_path, target_version, branch)?;
    info!("{} [{}] 安装成功", get_emu_name(branch), target_version);
    Ok(())
}

fn yuzu_config_for_install(initial: &YuzuConfig, root: &Path) -> YuzuConfig {
    let _path_guard = INSTALL_PATH_LOCK.lock();
    let current = CONFIG.read();
    if same_install_root(root, &current.yuzu.yuzu_path) {
        return current.yuzu.clone();
    }
    drop(current);

    let storage = crate::models::storage::STORAGE.read();
    storage
        .yuzu_at(root)
        .cloned()
        .unwrap_or_else(|| initial.clone())
}

fn save_yuzu_install_result(
    initial: &YuzuConfig,
    root: &Path,
    version: &str,
    branch: &str,
) -> AppResult<()> {
    use crate::models::storage::{add_yuzu_history, STORAGE};

    let _path_guard = INSTALL_PATH_LOCK.lock();
    let mut config = CONFIG.write();
    if same_install_root(root, &config.yuzu.yuzu_path) {
        let mut updated = config.clone();
        updated.yuzu.yuzu_version = Some(version.to_string());
        updated.yuzu.branch = branch.to_string();
        updated.save()?;
        config.yuzu = updated.yuzu;
        return Ok(());
    }
    drop(config);

    let mut updated = STORAGE
        .read()
        .yuzu_at(root)
        .cloned()
        .unwrap_or_else(|| initial.clone());
    if !same_install_root(root, &updated.yuzu_path) {
        updated.yuzu_path = root.to_path_buf();
    }
    updated.yuzu_version = Some(version.to_string());
    updated.branch = branch.to_string();
    add_yuzu_history(updated, true)
}

/// 获取 Yuzu 可执行文件路径
pub fn get_yuzu_exe_path() -> PathBuf {
    let config = get_config();
    let yuzu_path = PathBuf::from(&config.yuzu.yuzu_path);

    #[cfg(target_os = "macos")]
    {
        let preferred_branch = config.yuzu.branch.clone();

        if let Some(app_path) = resolve_existing_macos_bundle(&yuzu_path, &preferred_branch) {
            let fallback_name = match app_path.file_name().and_then(|name| name.to_str()) {
                Some("Eden.app") => "Eden",
                Some("Citron.app") => "Citron",
                Some("yuzu.app") => "yuzu",
                _ => get_default_macos_executable_name(&preferred_branch),
            };

            if let Ok(exe_path) = get_macos_bundle_executable_path(&app_path, Some(fallback_name)) {
                return exe_path;
            }
        }

        let default_app_path = get_default_macos_bundle_path(&yuzu_path, &preferred_branch);
        default_app_path
            .join("Contents/MacOS")
            .join(get_default_macos_executable_name(&preferred_branch))
    }

    #[cfg(not(target_os = "macos"))]
    {
        // Windows: 查找 .exe 文件
        // 如果配置了重命名为 cemu，或者 yuzu.exe 不存在但 cemu.exe 存在
        if (config.setting.other.rename_yuzu_to_cemu || !yuzu_path.join("yuzu.exe").exists())
            && yuzu_path.join("cemu.exe").exists()
        {
            return yuzu_path.join("cemu.exe");
        }

        // 按优先级查找可执行文件
        for exe_name in DETECT_EXE_LIST {
            let exe_path = yuzu_path.join(exe_name);
            if exe_path.exists() {
                return exe_path;
            }
        }

        // 默认返回 yuzu.exe
        yuzu_path.join("yuzu.exe")
    }
}

fn extract_ascii_strings(bytes: &[u8]) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = Vec::new();

    for &byte in bytes {
        if byte.is_ascii_graphic() || byte == b' ' {
            current.push(byte);
            continue;
        }

        if current.len() >= 4 {
            result.push(String::from_utf8_lossy(&current).into_owned());
        }
        current.clear();
    }

    if current.len() >= 4 {
        result.push(String::from_utf8_lossy(&current).into_owned());
    }

    result
}

fn normalize_version_token(token: &str) -> Option<String> {
    let normalized = token
        .trim()
        .trim_matches(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '.' | '-' | '_'));

    if normalized.is_empty() || normalized.len() > 64 {
        return None;
    }

    if !normalized.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }

    if !normalized
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return None;
    }

    Some(normalized.to_string())
}

fn is_likely_release_version(token: &str) -> bool {
    let starts_with_prefixed_semver = token
        .strip_prefix('v')
        .and_then(|rest| rest.chars().next())
        .is_some_and(|c| c.is_ascii_digit());

    if starts_with_prefixed_semver || token.contains('.') {
        return true;
    }

    token.contains('-')
        && token.chars().any(|c| c.is_ascii_alphabetic())
        && token.chars().any(|c| c.is_ascii_digit())
}

fn extract_version_after_prefix(text: &str, prefix: &str) -> Option<String> {
    let rest = text.strip_prefix(prefix)?;
    let token = rest.split_whitespace().next()?;
    let version = normalize_version_token(token)?;

    if is_likely_release_version(&version) {
        Some(version)
    } else {
        None
    }
}

fn normalize_eden_commit_version(token: &str) -> Option<String> {
    let version = token.trim();
    let commit = version.split('-').next()?;
    if !(7..=40).contains(&commit.len())
        || !commit.chars().all(|c| c.is_ascii_hexdigit())
        || version.len() > 64
        || !version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return None;
    }
    Some(version.to_string())
}

fn extract_eden_version_after_prefix(text: &str, prefix: &str) -> Option<String> {
    extract_version_after_prefix(text, prefix).or_else(|| {
        // A commit SHA can contain only a-f, without any decimal digits.
        let token = text.strip_prefix(prefix)?.split_whitespace().next()?;
        normalize_eden_commit_version(token)
    })
}

fn infer_branch_from_marker(text: &str) -> Option<&'static str> {
    let marker = text.trim();

    if marker == "Eden Nightly" || marker.starts_with("Eden Nightly ") {
        return Some(EDEN_NIGHTLY_BRANCH);
    }

    if marker.eq_ignore_ascii_case("eden")
        || marker.starts_with("Eden ")
        || marker.starts_with("Eden | ")
    {
        return Some(EDEN_BRANCH);
    }

    if marker.eq_ignore_ascii_case("citron")
        || marker.starts_with("Citron ")
        || marker.starts_with("citron ")
        || marker.starts_with("Citron | ")
        || marker.starts_with("citron | ")
    {
        return Some(CITRON_STABLE_BRANCH);
    }

    if marker.starts_with("yuzu Early Access ") {
        return Some(YUZU_EA_BRANCH);
    }

    if marker.eq_ignore_ascii_case("yuzu") || marker.starts_with("yuzu ") {
        return Some(YUZU_MAINLINE_BRANCH);
    }

    None
}

fn detect_yuzu_version_from_ascii_strings(strings: &[String]) -> Option<(String, Option<String>)> {
    // GenerateSCMRev.cmake embeds the build name and update source. Nightly
    // also embeds eden-emu/eden for switching to stable, so its presence alone
    // cannot identify the channel. Prefer the explicit nightly build name.
    for text in strings {
        for prefix in ["Eden Nightly | ", "Eden Nightly "] {
            if let Some(version) = extract_eden_version_after_prefix(text, prefix) {
                return Some((version, Some(EDEN_NIGHTLY_BRANCH.to_string())));
            }
        }
    }

    let eden_branch = if strings.iter().any(|text| {
        matches!(
            text.trim(),
            "Eden Nightly" | "eden-ci/nightly" | "nightly.eden-emu.dev"
        )
    }) {
        EDEN_NIGHTLY_BRANCH
    } else {
        EDEN_BRANCH
    };

    for text in strings {
        for prefix in ["Eden | ", "Eden "] {
            if let Some(version) = extract_eden_version_after_prefix(text, prefix) {
                return Some((version, Some(eden_branch.to_string())));
            }
        }

        for prefix in ["Citron | ", "citron | ", "Citron ", "citron "] {
            if let Some(version) = extract_version_after_prefix(text, prefix) {
                return Some((version, Some(CITRON_STABLE_BRANCH.to_string())));
            }
        }

        if let Some(rest) = text.strip_prefix("yuzu Early Access ") {
            let Some(version) = rest.split_whitespace().next() else {
                continue;
            };
            if version.chars().all(|c| c.is_ascii_digit()) {
                return Some((version.to_string(), Some(YUZU_EA_BRANCH.to_string())));
            }
        }

        if let Some(rest) = text.strip_prefix("yuzu ") {
            let Some(version) = rest.split_whitespace().next() else {
                continue;
            };
            if version.chars().all(|c| c.is_ascii_digit()) {
                return Some((version.to_string(), Some(YUZU_MAINLINE_BRANCH.to_string())));
            }
        }
    }

    for (index, text) in strings.iter().enumerate() {
        let Some(version) = normalize_version_token(text).or_else(|| {
            (eden_branch == EDEN_NIGHTLY_BRANCH)
                .then(|| normalize_eden_commit_version(text))
                .flatten()
        }) else {
            continue;
        };

        if !is_likely_release_version(&version)
            && !(eden_branch == EDEN_NIGHTLY_BRANCH
                && version.contains('-')
                && normalize_eden_commit_version(&version).is_some())
        {
            continue;
        }

        let start = index.saturating_sub(3);
        let end = (index + 4).min(strings.len());
        let branch = strings[start..end]
            .iter()
            .find_map(|marker| infer_branch_from_marker(marker))
            .map(|branch| {
                if matches!(branch, EDEN_BRANCH | EDEN_NIGHTLY_BRANCH) {
                    eden_branch
                } else {
                    branch
                }
            })
            .map(ToString::to_string);

        if branch.is_some() {
            return Some((version, branch));
        }
    }

    None
}

fn detect_yuzu_version_from_binary(exe_path: &Path) -> Option<(String, Option<String>)> {
    let binary = match std::fs::read(exe_path) {
        Ok(binary) => binary,
        Err(error) => {
            warn!(
                "读取模拟器二进制失败，无法直接提取版本: {} ({})",
                exe_path.display(),
                error
            );
            return None;
        }
    };

    let ascii_strings = extract_ascii_strings(&binary);
    let detected = detect_yuzu_version_from_ascii_strings(&ascii_strings);

    if let Some((version, branch)) = &detected {
        info!(
            "通过二进制内嵌字符串检测到版本: {}, 分支: {:?}",
            version, branch
        );
    } else {
        debug!("未能从二进制中提取版本: {}", exe_path.display());
    }

    detected
}

#[cfg(target_os = "macos")]
fn extract_version_from_plist_text(text: &str) -> Option<String> {
    if let Some(version) = normalize_version_token(text) {
        if is_likely_release_version(&version) {
            return Some(version);
        }
    }

    for token in text.split(|c: char| c.is_whitespace() || matches!(c, '|' | '(' | ')' | ',')) {
        let Some(version) = normalize_version_token(token) else {
            continue;
        };

        if is_likely_release_version(&version) {
            return Some(version);
        }
    }

    None
}

#[cfg(target_os = "macos")]
fn detect_yuzu_version_from_bundle_metadata(exe_path: &Path) -> Option<(String, Option<String>)> {
    let app_path = exe_path.ancestors().find(|ancestor| {
        ancestor
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
    })?;

    let plist_path = app_path.join("Contents/Info.plist");
    let contents = match std::fs::read(&plist_path) {
        Ok(contents) => contents,
        Err(error) => {
            debug!(
                "读取 Info.plist 失败，无法作为版本检测回退: {} ({})",
                plist_path.display(),
                error
            );
            return None;
        }
    };

    let plist: plist::Dictionary = match plist::from_bytes(&contents) {
        Ok(plist) => plist,
        Err(error) => {
            warn!("解析 Info.plist 失败: {} ({})", plist_path.display(), error);
            return None;
        }
    };

    let version = [
        "CFBundleShortVersionString",
        "CFBundleLongVersionString",
        "CFBundleVersion",
    ]
    .iter()
    .find_map(|key| match plist.get(*key) {
        Some(plist::Value::String(value)) => extract_version_from_plist_text(value),
        _ => None,
    })?;

    let branch = ["CFBundleName", "CFBundleDisplayName", "CFBundleExecutable"]
        .iter()
        .find_map(|key| match plist.get(*key) {
            Some(plist::Value::String(value)) => {
                infer_branch_from_marker(value).map(ToString::to_string)
            }
            _ => None,
        })
        .or_else(|| {
            app_path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(infer_branch_from_macos_app_name)
        });

    info!(
        "通过 Info.plist 回退检测到版本: {}, 分支: {:?}",
        version, branch
    );

    Some((version, branch))
}

fn save_detected_yuzu_version(version: &str, branch: Option<&str>) -> AppResult<()> {
    debug!("更新配置文件");

    let mut cfg = CONFIG.write();
    cfg.yuzu.yuzu_version = Some(version.to_string());
    if let Some(branch) = branch {
        cfg.yuzu.branch = normalize_yuzu_branch_for_config(branch);
    }
    cfg.save()?;

    debug!("配置文件已保存");
    Ok(())
}

fn detect_yuzu_version_from_installed_executable(
    exe_path: &Path,
) -> Option<(String, Option<String>)> {
    // A matching fingerprint identifies the exact release and channel installed
    // by this tool; nightly binaries embed a SHA/branch rather than the full
    // timestamped release tag used by the download API.
    detect_yuzu_version_from_install_metadata(exe_path)
        .or_else(|| detect_yuzu_version_from_binary(exe_path))
}

/// 开始检测 Yuzu 版本
///
/// 优先匹配安装记录，再解析二进制版本串；Windows 最后回退到窗口标题检测。
pub async fn detect_yuzu_version() -> AppResult<Option<String>> {
    info!("开始检测 Yuzu 版本");

    let exe_path = get_yuzu_exe_path();
    debug!("Yuzu 可执行文件路径: {}", exe_path.display());

    if !exe_path.exists() {
        warn!("未找到 Yuzu 程序: {}", exe_path.display());
        return Ok(None);
    }

    if let Some((version, branch)) = detect_yuzu_version_from_installed_executable(&exe_path) {
        info!(
            "通过安装记录或二进制检测到版本: {}, 分支: {:?}",
            version, branch
        );
        save_detected_yuzu_version(&version, branch.as_deref())?;
        return Ok(Some(version));
    }

    #[cfg(target_os = "macos")]
    {
        if let Some((version, branch)) = detect_yuzu_version_from_bundle_metadata(&exe_path) {
            save_detected_yuzu_version(&version, branch.as_deref())?;
            return Ok(Some(version));
        }
    }

    #[cfg(not(windows))]
    {
        warn!("未能从二进制中检测到版本，当前平台不支持窗口标题回退检测");
        return Ok(None);
    }

    // TODO: 检查是否已经在运行
    // let instances = find_all_instances(&exe_path);
    // if !instances.is_empty() {
    //     return Err(AppError::Process("Yuzu 正在运行，请先关闭".to_string()));
    // }

    #[cfg(windows)]
    {
        // 启动程序
        info!("启动 Yuzu: {}", exe_path.display());
        debug!("使用窗口标题回退检测版本");
        let mut child = Command::new(&exe_path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;

        debug!("Yuzu 进程 ID: {}", child.id());
        debug!("等待窗口创建...");

        // 等待窗口创建
        tokio::time::sleep(Duration::from_secs(2)).await;

        // TODO: 枚举窗口标题检测版本
        // Windows 上需要使用 EnumWindows API
        // 示例窗口标题:
        // - "yuzu Early Access 1234"
        // - "Eden | v1.0.0"
        // - "citron | v1.0.0"

        let mut version: Option<String> = None;
        let mut branch: Option<String> = None;

        use std::sync::{Arc, Mutex};
        use windows::Win32::Foundation::{HWND, LPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetWindowTextW, IsWindowVisible,
        };

        let version_data = Arc::new(Mutex::new((None, None)));
        let version_data_clone = version_data.clone();

        unsafe extern "system" fn enum_proc(
            hwnd: HWND,
            lparam: LPARAM,
        ) -> windows::Win32::Foundation::BOOL {
            if IsWindowVisible(hwnd).as_bool() {
                let mut text: [u16; 512] = [0; 512];
                let len = GetWindowTextW(hwnd, &mut text);

                if len > 0 {
                    let window_title = String::from_utf16_lossy(&text[..len as usize]);

                    let data_ptr = lparam.0 as *const Arc<Mutex<(Option<String>, Option<String>)>>;
                    let data = &*data_ptr;

                    if window_title.starts_with("yuzu ") {
                        let mut guard = data.lock().unwrap();
                        if window_title.starts_with("yuzu Early Access ") {
                            guard.0 = Some(window_title[18..].to_string());
                            guard.1 = Some(YUZU_EA_BRANCH.to_string());
                        } else {
                            guard.0 = Some(window_title[5..].to_string());
                            guard.1 = Some(YUZU_MAINLINE_BRANCH.to_string());
                        }
                        return windows::Win32::Foundation::BOOL(0); // Stop enumeration
                    } else if window_title.starts_with("Eden | ")
                        || window_title.starts_with("Eden Nightly | ")
                    {
                        if let Some((version, branch)) = detect_yuzu_version_from_ascii_strings(
                            std::slice::from_ref(&window_title),
                        ) {
                            let mut guard = data.lock().unwrap();
                            guard.0 = Some(version);
                            guard.1 = branch;
                            return windows::Win32::Foundation::BOOL(0);
                        }
                    } else if window_title.starts_with("citron | ") {
                        let mut guard = data.lock().unwrap();
                        // 提取版本号，去掉可能存在的 MSVC 版本信息
                        let version_part = &window_title[9..];
                        let version = if let Some(pipe_pos) = version_part.find(" | ") {
                            version_part[..pipe_pos].to_string()
                        } else {
                            version_part.to_string()
                        };
                        guard.0 = Some(version);
                        guard.1 = Some(CITRON_STABLE_BRANCH.to_string());
                        return windows::Win32::Foundation::BOOL(0);
                    }
                }
            }
            windows::Win32::Foundation::BOOL(1) // Continue enumeration
        }

        // 多次尝试，等待窗口出现
        debug!("开始枚举窗口标题以检测版本");
        for i in 0..30 {
            unsafe {
                let _ = EnumWindows(
                    Some(enum_proc),
                    LPARAM(&version_data_clone as *const _ as isize),
                );
            }

            let detected = {
                let guard = version_data.lock().unwrap();
                match (guard.0.clone(), guard.1.clone()) {
                    (Some(version), branch) => Some((version, branch)),
                    (None, _) => None,
                }
            };
            if let Some((detected_version, detected_branch)) = detected {
                version = Some(detected_version);
                branch = detected_branch;
                debug!(
                    "第 {} 次尝试找到窗口标题，检测到版本: {:?}, 分支: {:?}",
                    i + 1,
                    version,
                    branch
                );
                break;
            }

            if i % 5 == 0 {
                debug!("第 {} 次尝试，尚未找到窗口标题", i + 1);
            }

            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        // 结束进程
        debug!("结束 Yuzu 进程");
        let _ = child.kill();
        let _ = child.wait();

        // 更新配置
        if let Some(ref v) = version {
            info!("通过窗口标题检测到版本: {}, 分支: {:?}", v, branch);
            save_detected_yuzu_version(v, branch.as_deref())?;
        } else {
            warn!("未能检测到 Yuzu 版本");
            debug!("可能原因：窗口标题不匹配，或窗口创建延迟过长");
        }

        Ok(version)
    }
}

/// 启动 Yuzu
pub fn start_yuzu() -> AppResult<()> {
    let exe_path = get_yuzu_exe_path();

    debug!("检查 Yuzu 可执行文件: {}", exe_path.display());

    if !exe_path.exists() {
        warn!("Yuzu 可执行文件不存在: {}", exe_path.display());
        return Err(AppError::FileNotFound(exe_path.display().to_string()));
    }

    info!("启动 Yuzu: {}", exe_path.display());

    Command::new(&exe_path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    Ok(())
}

/// 获取 Yuzu 用户数据目录
pub fn get_yuzu_user_path() -> PathBuf {
    let config = get_config();
    let yuzu_path = PathBuf::from(&config.yuzu.yuzu_path);
    let preferred_branch = config.yuzu.branch.clone();

    #[cfg(target_os = "macos")]
    {
        // 优先使用本地 user 目录（便携版）
        let local_user = yuzu_path.join("user");
        if local_user.exists() {
            return local_user;
        }

        if let Ok(home) = std::env::var("HOME") {
            let home_path = PathBuf::from(home);

            // 先检查 ~/Library/Application Support（macOS 标准路径）
            let app_support = home_path.join("Library/Application Support");
            if let Some(path) = find_existing_yuzu_user_dir(&app_support, &preferred_branch) {
                return path;
            }

            // 再回退到 ~/.local/share，兼容历史目录布局
            let local_share = home_path.join(".local/share");
            if let Some(path) = find_existing_yuzu_user_dir(&local_share, &preferred_branch) {
                return path;
            }

            // 默认返回基于当前分支的 macOS 标准路径
            return app_support.join(default_yuzu_user_dir_name(&preferred_branch));
        }

        // Fallback 到本地 user 目录
        return local_user;
    }

    #[cfg(target_os = "windows")]
    {
        // 优先使用本地 user 目录
        let local_user = yuzu_path.join("user");
        if local_user.exists() {
            return local_user;
        }

        // 检查 AppData 目录
        if let Ok(appdata) = std::env::var("APPDATA") {
            let appdata_path = PathBuf::from(appdata);

            if let Some(path) = find_existing_yuzu_user_dir(&appdata_path, &preferred_branch) {
                return path;
            }
        }

        // 默认返回本地 user 目录
        return local_user;
    }

    #[cfg(target_os = "linux")]
    {
        // 优先使用本地 user 目录
        let local_user = yuzu_path.join("user");
        if local_user.exists() {
            return local_user;
        }

        // 检查 ~/.local/share 目录
        if let Ok(home) = std::env::var("HOME") {
            let local_share = PathBuf::from(home).join(".local/share");

            if let Some(path) = find_existing_yuzu_user_dir(&local_share, &preferred_branch) {
                return path;
            }

            // 默认返回基于当前分支的路径
            return local_share.join(default_yuzu_user_dir_name(&preferred_branch));
        }

        // 默认返回本地 user 目录
        return local_user;
    }
}

/// 打开 Yuzu keys 文件夹
pub fn open_yuzu_keys_folder() -> AppResult<()> {
    let keys_path = get_yuzu_user_path().join("keys");
    std::fs::create_dir_all(&keys_path)?;

    // 创建提示文件
    let hint_file = keys_path.join("把prod.keys放当前目录.txt");
    std::fs::write(&hint_file, "")?;

    info!("正在打开密钥目录：{}", keys_path.display());

    #[cfg(target_os = "windows")]
    {
        Command::new("explorer")
            .arg(keys_path.to_string_lossy().to_string())
            .spawn()?;
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(keys_path.to_string_lossy().to_string())
            .spawn()?;
    }

    #[cfg(target_os = "linux")]
    {
        Command::new("xdg-open")
            .arg(keys_path.to_string_lossy().to_string())
            .spawn()?;
    }

    Ok(())
}

/// 读取 Yuzu qt-config.ini 中的 Data Storage 配置
fn get_yuzu_data_storage_config(
    user_path: &Path,
) -> Option<std::collections::HashMap<String, String>> {
    let config_path = user_path.join("config").join("qt-config.ini");

    if !config_path.exists() {
        return None;
    }

    // 手动解析 INI 文件
    match std::fs::read_to_string(&config_path) {
        Ok(content) => {
            let mut result = std::collections::HashMap::new();
            let mut in_data_storage = false;

            for line in content.lines() {
                let line = line.trim();

                // 检查是否进入 [Data%20Storage] section
                if line == "[Data%20Storage]" {
                    in_data_storage = true;
                    continue;
                }

                // 如果遇到新的 section，退出
                if line.starts_with('[') && line.ends_with(']') {
                    in_data_storage = false;
                    continue;
                }

                // 如果在 Data%20Storage section 中，解析键值对
                if in_data_storage {
                    if let Some(pos) = line.find('=') {
                        let key = line[..pos].trim();
                        let value = line[pos + 1..].trim();
                        result.insert(key.to_string(), value.to_string());
                    }
                }
            }

            if result.is_empty() {
                None
            } else {
                Some(result)
            }
        }
        Err(e) => {
            warn!("读取 qt-config.ini 失败: {}", e);
            None
        }
    }
}

/// 解码 Yuzu 配置文件中的路径
///
/// Yuzu 配置文件中的路径可能包含 Unicode 转义序列，如 \x65b0 这样的格式
/// 需要将其转换为正常的 Unicode 字符
fn decode_yuzu_path(raw_path: &str) -> String {
    // 使用正则表达式将 \x 替换为 \u
    let re = regex::Regex::new(r"\\x([0-9a-fA-F]{4})").unwrap();
    let converted = re.replace_all(raw_path, r"\u$1");

    // 解码 unicode-escape
    // Rust 中处理 unicode-escape 需要手动解析
    // 简化处理：直接尝试解析 \uXXXX 格式
    let mut result = String::new();
    let mut chars = converted.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(&next_ch) = chars.peek() {
                if next_ch == 'u' {
                    chars.next(); // 跳过 'u'

                    // 读取 4 位十六进制数字
                    let hex: String = chars.by_ref().take(4).collect();

                    if hex.len() == 4 {
                        if let Ok(code) = u32::from_str_radix(&hex, 16) {
                            if let Some(unicode_char) = char::from_u32(code) {
                                result.push(unicode_char);
                                continue;
                            }
                        }
                    }

                    // 如果解析失败，保留原样
                    result.push('\\');
                    result.push('u');
                    result.push_str(&hex);
                } else {
                    result.push(ch);
                }
            } else {
                result.push(ch);
            }
        } else {
            result.push(ch);
        }
    }

    result
}

/// 获取 Yuzu NAND 路径
pub fn get_yuzu_nand_path() -> PathBuf {
    let user_path = get_yuzu_user_path();
    let mut nand_path = user_path.join("nand");

    // 尝试从 qt-config.ini 读取自定义路径
    if let Some(config) = get_yuzu_data_storage_config(&user_path) {
        if let Some(path_str) = config.get("nand_directory") {
            let decoded_path = decode_yuzu_path(path_str);
            nand_path = PathBuf::from(decoded_path);
            info!("从配置文件读取到 NAND 路径：{}", nand_path.display());
        }
    }

    nand_path
}

/// 获取 Yuzu load 路径（用于 mods/cheats）
pub fn get_yuzu_load_path() -> PathBuf {
    let user_path = get_yuzu_user_path();
    let mut load_path = user_path.join("load");

    // 尝试从 qt-config.ini 读取自定义路径
    if let Some(config) = get_yuzu_data_storage_config(&user_path) {
        if let Some(path_str) = config.get("load_directory") {
            // 检查是否包含 Unicode 转义序列
            let decoded_path = if path_str.contains("\\u") || path_str.contains("\\x") {
                decode_yuzu_path(path_str)
            } else {
                path_str.to_string()
            };
            load_path = PathBuf::from(decoded_path);
            info!("从配置文件读取到 Load 路径：{}", load_path.display());
        }
    }

    load_path
}

/// 更新 Yuzu 安装路径
pub fn update_yuzu_path(new_yuzu_path: &str) -> AppResult<()> {
    use crate::models::storage::{add_yuzu_history, STORAGE};

    let new_path = PathBuf::from(new_yuzu_path);

    // 创建目录
    if !new_path.exists() {
        info!("创建目录: {}", new_path.display());
        std::fs::create_dir_all(&new_path)?;
    }

    let _path_guard = INSTALL_PATH_LOCK.lock();
    let config = get_config();
    let old_path = PathBuf::from(&config.yuzu.yuzu_path);

    // 检查是否相同
    if new_path == old_path {
        info!("路径相同，跳过更新");
        return Ok(());
    }

    // 保存旧配置到历史记录
    add_yuzu_history(config.yuzu.clone(), true)?;
    info!("已保存旧 Yuzu 配置到历史记录: {}", old_path.display());

    // 从历史记录中获取新路径的配置，如果不存在则使用当前配置
    let new_config = {
        let storage = STORAGE.read();
        if let Some(historical_config) = storage.yuzu_at(&new_path) {
            info!("从历史记录中恢复 Yuzu 配置");
            let mut cfg = historical_config.clone();
            cfg.yuzu_path = new_path.clone();
            cfg
        } else {
            info!("历史记录中没有该路径，使用默认配置");
            let mut cfg = crate::config::YuzuConfig::default();
            cfg.yuzu_path = new_path.clone();
            cfg
        }
    };

    // 更新配置
    {
        let mut cfg = CONFIG.write();
        let mut updated = cfg.clone();
        updated.yuzu = new_config.clone();
        updated.save()?;
        cfg.yuzu = updated.yuzu;
    }

    // 如果新路径不在历史记录中，保存到历史记录
    {
        let storage = STORAGE.read();
        if storage.yuzu_at(&new_path).is_none() {
            drop(storage); // 释放读锁
            add_yuzu_history(new_config, true)?;
            info!("已保存新 Yuzu 配置到历史记录");
        }
    }

    info!("Yuzu 路径已更新为：{}", new_path.display());
    Ok(())
}

pub async fn get_yuzu_change_logs_for_branch(branch: &str) -> AppResult<String> {
    let branch = require_downloadable_yuzu_branch(branch)?;
    let changelog = get_latest_change_log(branch).await?;
    Ok(changelog)
}

/// 获取变更日志
pub async fn get_yuzu_change_logs() -> AppResult<String> {
    // 直接获取配置的克隆
    let config_branch = get_config().yuzu.branch.clone();
    get_yuzu_change_logs_for_branch(&config_branch).await
}

/// 安装固件到 Yuzu
///
/// # 参数
/// * `firmware_version` - 固件版本，None 表示最新版本
/// * `on_event` - 事件回调
pub async fn install_firmware_to_yuzu<F>(
    firmware_version: Option<&str>,
    on_event: F,
) -> AppResult<()>
where
    F: Fn(ProgressEvent) + Send + Sync + 'static + Clone,
{
    let config = get_config();

    // 检查是否已安装此版本
    if let Some(ref version) = firmware_version {
        if let Some(ref current_firmware) = config.yuzu.yuzu_firmware {
            if current_firmware == version {
                info!("固件已是版本 {}，跳过安装", version);

                // 发送 Started 事件
                let steps = vec![ProgressStep {
                    id: "check_firmware".to_string(),
                    title: format!("当前固件已是版本 {}, 跳过安装", version),
                    status: ProgressStatus::Success,
                    step_type: "normal".to_string(),
                    progress: 0.0,
                    download_speed: "".to_string(),
                    eta: "".to_string(),
                    downloaded_size: None,
                    total_size: None,
                    error: None,
                    download_source: None,
                }];
                on_event(ProgressEvent::Started {
                    steps: steps.clone(),
                });
                on_event(ProgressEvent::StepUpdate {
                    step: steps[0].clone(),
                });
                return Ok(());
            }
        }
    }

    // 获取固件路径
    let firmware_path = crate::services::firmware::get_yuzu_firmware_path();

    info!("开始向 Yuzu 安装固件，路径：{}", firmware_path.display());

    // 发送 Started 事件,包含所有步骤
    let steps = vec![
        ProgressStep {
            id: "fetch_firmware_info".to_string(),
            title: "获取固件信息".to_string(),
            status: ProgressStatus::Pending,
            step_type: "normal".to_string(),
            progress: 0.0,
            download_speed: "".to_string(),
            eta: "".to_string(),
            downloaded_size: None,
            total_size: None,
            error: None,
            download_source: None,
        },
        ProgressStep {
            id: "download_firmware".to_string(),
            title: "下载固件".to_string(),
            status: ProgressStatus::Pending,
            step_type: "download".to_string(),
            progress: 0.0,
            download_speed: "".to_string(),
            eta: "".to_string(),
            downloaded_size: None,
            total_size: None,
            error: None,
            download_source: None,
        },
        ProgressStep {
            id: "extract_firmware".to_string(),
            title: "解压固件".to_string(),
            status: ProgressStatus::Pending,
            step_type: "normal".to_string(),
            progress: 0.0,
            download_speed: "".to_string(),
            eta: "".to_string(),
            downloaded_size: None,
            total_size: None,
            error: None,
            download_source: None,
        },
    ];

    on_event(ProgressEvent::Started { steps });

    // 调用固件服务进行安装
    let new_version = crate::services::firmware::install_firmware_version(
        firmware_version,
        &firmware_path,
        on_event.clone(),
    )
    .await?;

    // 更新配置
    {
        let mut cfg = CONFIG.write();
        cfg.yuzu.yuzu_firmware = Some(new_version.clone());
        cfg.save()?;
    }

    info!("固件 {} 已成功安装到 Yuzu", new_version);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn citron_rust_download_uses_one_connection_and_respects_the_release_host() {
        for (branch, url, uses_mirror) in [
            (
                CITRON_STABLE_BRANCH,
                "https://git.mythrax-rs.org/package.zip",
                false,
            ),
            (
                CITRON_NIGHTLY_BRANCH,
                "https://github.com/citron-neo/CI/package.zip",
                true,
            ),
        ] {
            for backend in [
                DownloadBackend::Auto,
                DownloadBackend::Rust,
                DownloadBackend::Bytehaul,
            ] {
                let options =
                    yuzu_download_options(url, branch, backend).apply_adaptive_parallelism(false);
                assert_eq!((options.split, options.max_connection_per_server), (1, 1));
                assert_eq!(options.use_github_mirror, uses_mirror);
            }
            let options = yuzu_download_options(url, branch, DownloadBackend::Aria2);
            assert_eq!(options.split, DownloadOptions::default().split);
        }
        let options = yuzu_download_options(
            "https://git.eden-emu.dev/package.zip",
            EDEN_BRANCH,
            DownloadBackend::Rust,
        );
        assert_eq!(options.split, DownloadOptions::default().split);
    }

    #[tokio::test]
    async fn installation_fetches_release_once_and_keeps_fetch_and_download_errors_distinct() {
        for branch in [
            EDEN_BRANCH,
            EDEN_NIGHTLY_BRANCH,
            CITRON_STABLE_BRANCH,
            CITRON_NIGHTLY_BRANCH,
        ] {
            for (tag, expected_step, count) in
                [("", STEP_FETCH_VERSION, 2), ("0237a9b", STEP_DOWNLOAD, 4)]
            {
                let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
                let recorded = events.clone();
                let on_event = move |event| recorded.lock().unwrap().push(event);
                let calls = std::cell::Cell::new(0);
                let result = get_yuzu_install_package(
                    "0237a9b",
                    branch,
                    DownloadBackend::Rust,
                    &on_event,
                    |requested_version, requested_branch| {
                        calls.set(calls.get() + 1);
                        assert_eq!(requested_version, "0237a9b");
                        assert_eq!(requested_branch, branch);
                        std::future::ready(Ok(serde_json::from_value(serde_json::json!({
                            "name": "fixture",
                            "tag_name": tag,
                        }))
                        .unwrap()))
                    },
                )
                .await;
                assert!(result.is_err());
                assert_eq!(calls.get(), 1);
                let events = events.lock().unwrap();
                assert_eq!(events.len(), count);
                assert!(
                    matches!(events.last().unwrap(), ProgressEvent::StepUpdate { step }
                    if step.id == expected_step && step.status == ProgressStatus::Error)
                );
            }
        }
    }

    #[test]
    fn install_result_follows_the_original_directory_across_path_switches() {
        const FIXTURE: &str = "NS_EMU_INSTALL_PATH_TEST_FIXTURE";
        const TEST: &str = "services::yuzu::tests::install_result_follows_the_original_directory_across_path_switches";
        if let Some(fixture) = std::env::var_os(FIXTURE) {
            let fixture = PathBuf::from(fixture);
            let first = fixture.join("first");
            let second = fixture.join("second");
            let config_file = fixture.join("config.json");
            std::fs::create_dir(&first).unwrap();
            let initial = {
                let mut config = CONFIG.write();
                config.yuzu.yuzu_path = first.clone();
                config.yuzu.branch = EDEN_BRANCH.to_string();
                config.yuzu.yuzu_version = Some("old".to_string());
                config.yuzu.yuzu_firmware = Some("firmware".to_string());
                config.save().unwrap();
                config.yuzu.clone()
            };
            let captured = install_root(&first);

            update_yuzu_path(second.to_str().unwrap()).unwrap();
            let second_config = get_config().yuzu;
            let history_file = fixture.join("storage.json");
            let old_history = std::fs::read(&history_file).unwrap();
            std::fs::remove_file(&history_file).unwrap();
            std::fs::create_dir(&history_file).unwrap();
            assert!(save_yuzu_install_result(&initial, &captured, "new", EDEN_BRANCH).is_err());
            assert_eq!(yuzu_config_for_install(&initial, &captured), initial);
            std::fs::remove_dir(&history_file).unwrap();
            std::fs::write(history_file, old_history).unwrap();

            save_yuzu_install_result(&initial, &captured, "new", EDEN_BRANCH).unwrap();
            assert_eq!(get_config().yuzu, second_config);
            update_yuzu_path(first.to_str().unwrap()).unwrap();
            let restored = get_config().yuzu;
            assert_eq!(restored.yuzu_version.as_deref(), Some("new"));
            assert_eq!(restored.yuzu_firmware, initial.yuzu_firmware);

            std::fs::remove_file(&config_file).unwrap();
            std::fs::create_dir(&config_file).unwrap();
            assert!(save_yuzu_install_result(&initial, &captured, "newer", EDEN_BRANCH).is_err());
            assert_eq!(get_config().yuzu, restored);
            return;
        }

        let fixture = tempfile::tempdir().unwrap();
        let current = std::env::current_exe().unwrap();
        let test = fixture.path().join(current.file_name().unwrap());
        std::fs::copy(current, &test).unwrap();
        std::fs::write(fixture.path().join("config.json"), "{}").unwrap();
        let output = Command::new(test)
            .env(FIXTURE, fixture.path())
            .args(["--exact", TEST])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[tokio::test]
    async fn yuzu_bad_or_incomplete_packages_leave_the_installed_program_intact() {
        use std::io::Write;

        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("emulators");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("eden.exe"), "old Eden").unwrap();
        std::fs::write(root.join("citron.exe"), "old Citron").unwrap();
        let bad_zip = fixture.path().join("bad.zip");
        std::fs::write(&bad_zip, "bad zip").unwrap();
        let incomplete_zip = fixture.path().join("incomplete.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&incomplete_zip).unwrap());
        zip.start_file("citron.exe", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"wrong branch").unwrap();
        zip.finish().unwrap();

        for package in [bad_zip, incomplete_zip] {
            let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let reporter = events.clone();
            let result = install_yuzu_package(&package, &root, EDEN_BRANCH, false, move |event| {
                reporter.lock().unwrap().push(event);
            })
            .await;
            assert!(result.is_err());
            let events = events.lock().unwrap();
            assert_eq!(events.len(), 2);
            assert!(matches!(&events[1], ProgressEvent::StepUpdate { step }
                if step.id == STEP_EXTRACT && step.status == ProgressStatus::Error));
            assert_eq!(std::fs::read(root.join("eden.exe")).unwrap(), b"old Eden");
            assert_eq!(
                std::fs::read(root.join("citron.exe")).unwrap(),
                b"old Citron"
            );
            assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2);
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[tokio::test]
    async fn yuzu_auto_hdr_renames_the_new_program_and_preserves_unidentified_cemu() {
        use std::io::Write;

        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("emulators");
        let package = fixture.path().join("eden.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&package).unwrap());
        zip.start_file("eden.exe", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"new Eden").unwrap();
        zip.finish().unwrap();

        std::fs::create_dir(&root).unwrap();
        let cemu = root.join("cemu.exe");
        std::fs::write(&cemu, "unidentified Cemu").unwrap();
        let exe = install_yuzu_package(&package, &root, EDEN_BRANCH, true, |_| {})
            .await
            .unwrap();
        assert_eq!(exe, root.join("eden.exe"));
        assert_eq!(std::fs::read(&cemu).unwrap(), b"unidentified Cemu");

        std::fs::remove_file(&cemu).unwrap();
        let exe = install_yuzu_package(&package, &root, EDEN_BRANCH, true, |_| {})
            .await
            .unwrap();
        assert_eq!(exe, cemu);
        std::fs::write(&cemu, "old Eden").unwrap();
        record_yuzu_install(&root, &cemu, "old", EDEN_BRANCH).unwrap();
        assert_eq!(
            install_yuzu_package(&package, &root, EDEN_BRANCH, true, |_| {})
                .await
                .unwrap(),
            cemu
        );
        assert_eq!(std::fs::read(&cemu).unwrap(), b"new Eden");
    }
    use crate::models::release::{ReleaseAsset, ReleaseInfo};
    use tempfile::tempdir;

    #[test]
    fn test_get_emu_name() {
        assert_eq!(get_emu_name("eden"), "Eden");
        assert_eq!(get_emu_name(EDEN_NIGHTLY_BRANCH), "Eden Nightly");
        assert_eq!(get_emu_name("citron"), "Citron Stable");
        assert_eq!(get_emu_name(CITRON_STABLE_BRANCH), "Citron Stable");
        assert_eq!(get_emu_name(CITRON_NIGHTLY_BRANCH), "Citron Nightly");
        assert_eq!(get_emu_name("unknown"), "Yuzu");
    }

    #[test]
    fn test_citron_legacy_branch_normalizes_to_stable() {
        assert_eq!(
            require_downloadable_yuzu_branch("citron").unwrap(),
            CITRON_STABLE_BRANCH
        );
        assert_eq!(
            require_downloadable_yuzu_branch(CITRON_NIGHTLY_BRANCH).unwrap(),
            CITRON_NIGHTLY_BRANCH
        );
        assert_eq!(
            normalize_yuzu_branch_for_config("citron"),
            CITRON_STABLE_BRANCH
        );
    }

    #[test]
    fn test_get_yuzu_exe_path() {
        // 测试需要配置环境
        // 这里只是确保函数不会 panic
        let _path = get_yuzu_exe_path();
    }

    #[test]
    fn test_detect_yuzu_version_from_ascii_strings_for_eden() {
        let strings = vec![
            "8e373eb714".to_string(),
            "v0.2.0-rc1".to_string(),
            "Eden".to_string(),
            "2026-02-15T03:33:38Z".to_string(),
            "Eden v0.2.0-rc1 ".to_string(),
            "MSVC 19.44.35222.0".to_string(),
        ];

        let detected = detect_yuzu_version_from_ascii_strings(&strings);
        assert_eq!(
            detected,
            Some(("v0.2.0-rc1".to_string(), Some(EDEN_BRANCH.to_string())))
        );
    }

    #[test]
    fn test_eden_nightly_build_name_takes_precedence_over_stable_update_markers() {
        let strings = [
            "Eden | v0.2.1",
            "eden-emu/eden",
            "d3550c4571",
            "master",
            "d3550c4571-master",
            "Eden Nightly",
            "2026-10-01T22:15:11Z",
            "Eden Nightly d3550c4571-master ",
            "nightly.eden-emu.dev",
            "eden-ci/nightly",
            "eden-emu/eden",
        ]
        .map(str::to_string);
        assert_eq!(
            detect_yuzu_version_from_ascii_strings(&strings),
            Some((
                "d3550c4571-master".to_string(),
                Some(EDEN_NIGHTLY_BRANCH.to_string())
            ))
        );
    }

    #[test]
    fn test_eden_nightly_window_title_and_alphabetic_commit() {
        for version in ["d3550c4571-master", "abcdefabcd-master", "abcdefabcd"] {
            let strings = vec![format!("Eden Nightly | {version} | Clang 22.1.4")];
            assert_eq!(
                detect_yuzu_version_from_ascii_strings(&strings),
                Some((version.to_string(), Some(EDEN_NIGHTLY_BRANCH.to_string())))
            );
        }
    }

    #[test]
    fn test_eden_nightly_update_source_identifies_legacy_build_name() {
        for marker in ["eden-ci/nightly", "nightly.eden-emu.dev"] {
            let strings = ["Eden | v0.2.1", "eden-emu/eden", marker].map(str::to_string);
            assert_eq!(
                detect_yuzu_version_from_ascii_strings(&strings),
                Some(("v0.2.1".to_string(), Some(EDEN_NIGHTLY_BRANCH.to_string())))
            );
        }
    }

    #[test]
    fn test_eden_nightly_context_fallback_preserves_commit_version() {
        let strings = [
            "abcdefabcd",
            "master",
            "abcdefabcd-master",
            "Eden Nightly",
            "2026-10-01T22:15:11Z",
            "eden-emu/eden",
        ]
        .map(str::to_string);
        assert_eq!(
            detect_yuzu_version_from_ascii_strings(&strings),
            Some((
                "abcdefabcd-master".to_string(),
                Some(EDEN_NIGHTLY_BRANCH.to_string())
            ))
        );
    }

    #[test]
    fn test_eden_stable_does_not_use_nightly_mentions_or_commit_shape_as_channel() {
        let strings = [
            "Nightly",
            "https://nightly.eden-emu.dev/latest/release.json",
            "Eden-Windows-nightly-d3550c4571-amd64-msvc-standard.zip",
            "Eden v0.2.1 ",
            "eden-emu/eden",
        ]
        .map(str::to_string);
        assert_eq!(
            detect_yuzu_version_from_ascii_strings(&strings),
            Some(("v0.2.1".to_string(), Some(EDEN_BRANCH.to_string())))
        );
        assert_eq!(
            detect_yuzu_version_from_ascii_strings(&["Eden abcdefabcd-master ".to_string()]),
            Some((
                "abcdefabcd-master".to_string(),
                Some(EDEN_BRANCH.to_string())
            ))
        );
    }

    #[test]
    #[ignore = "requires official Windows packages in EDEN_BINARY_SAMPLE_DIR"]
    fn test_eden_version_detection_from_official_binary_samples() {
        let sample_root = PathBuf::from(
            std::env::var_os("EDEN_BINARY_SAMPLE_DIR").expect("set EDEN_BINARY_SAMPLE_DIR"),
        );
        for (directory, version, branch) in [
            ("stable-msvc", "v0.2.1", EDEN_BRANCH),
            ("nightly-msvc", "d3550c4571-master", EDEN_NIGHTLY_BRANCH),
            ("nightly-clang", "d3550c4571-master", EDEN_NIGHTLY_BRANCH),
            ("nightly-older", "9ace6742d7-master", EDEN_NIGHTLY_BRANCH),
        ] {
            let exe_path = sample_root.join(directory).join("eden.exe");
            assert_eq!(
                detect_yuzu_version_from_binary(&exe_path),
                Some((version.to_string(), Some(branch.to_string()))),
                "{}",
                exe_path.display()
            );
        }
    }

    #[test]
    fn test_detect_yuzu_version_from_ascii_strings_with_context_fallback() {
        let strings = vec![
            "Random text".to_string(),
            "Citron".to_string(),
            "stable-01c042048".to_string(),
            "MSVC 19.44.35222.0".to_string(),
        ];

        let detected = detect_yuzu_version_from_ascii_strings(&strings);
        assert_eq!(
            detected,
            Some((
                "stable-01c042048".to_string(),
                Some(CITRON_STABLE_BRANCH.to_string())
            ))
        );
    }

    #[test]
    fn test_citron_nightly_asset_name_does_not_change_detected_branch() {
        let strings = vec![
            "Random text".to_string(),
            "Citron".to_string(),
            "Citron-windows-nightly-0237a9b88-x64-msvc.zip".to_string(),
            "2026-04-27".to_string(),
            "stable-0237a9b88".to_string(),
        ];

        let detected = detect_yuzu_version_from_ascii_strings(&strings);
        assert_eq!(detected.unwrap().1, Some(CITRON_STABLE_BRANCH.to_string()));
    }

    #[test]
    fn test_detect_yuzu_version_from_ascii_strings_for_yuzu_ea() {
        let strings = vec![
            "Something else".to_string(),
            "yuzu Early Access 4176".to_string(),
        ];

        let detected = detect_yuzu_version_from_ascii_strings(&strings);
        assert_eq!(
            detected,
            Some(("4176".to_string(), Some(YUZU_EA_BRANCH.to_string())))
        );
    }

    #[test]
    fn test_detect_yuzu_version_from_install_metadata() {
        let dir = tempdir().unwrap();
        let exe_path = dir.path().join("citron.exe");
        std::fs::write(&exe_path, b"citron nightly executable").unwrap();

        write_yuzu_install_metadata(dir.path(), "0237a9b", CITRON_NIGHTLY_BRANCH).unwrap();

        let detected = detect_yuzu_version_from_install_metadata(&exe_path);
        assert_eq!(
            detected,
            Some((
                "0237a9b".to_string(),
                Some(CITRON_NIGHTLY_BRANCH.to_string())
            ))
        );
    }

    #[test]
    fn test_install_metadata_is_ignored_when_executable_changes() {
        let dir = tempdir().unwrap();
        let exe_path = dir.path().join("citron.exe");
        std::fs::write(&exe_path, b"old citron executable").unwrap();

        write_yuzu_install_metadata(dir.path(), "0237a9b", CITRON_NIGHTLY_BRANCH).unwrap();
        std::fs::write(&exe_path, b"new citron executable with a different size").unwrap();

        let detected = detect_yuzu_version_from_install_metadata(&exe_path);
        assert_eq!(detected, None);
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn test_eden_nightly_install_record_overrides_embedded_stable_version() {
        let dir = tempdir().unwrap();
        let exe_path = dir.path().join("eden.exe");
        std::fs::write(&exe_path, b"Eden | v0.2.1\0").unwrap();
        let version = "v1790892656.d3550c4571";
        write_yuzu_install_metadata(dir.path(), version, EDEN_NIGHTLY_BRANCH).unwrap();
        assert_eq!(
            detect_yuzu_version_from_installed_executable(&exe_path),
            Some((version.to_string(), Some(EDEN_NIGHTLY_BRANCH.to_string())))
        );

        std::fs::write(&exe_path, b"replacement Eden | v0.3.0\0Eden | v0.3.0\0").unwrap();
        assert_eq!(
            detect_yuzu_version_from_installed_executable(&exe_path),
            Some(("v0.3.0".to_string(), Some(EDEN_BRANCH.to_string())))
        );
    }

    #[test]
    fn test_eden_nightly_asset_selection_matches_architecture() {
        let mut release = ReleaseInfo {
            name: "Eden Nightly".to_string(),
            tag_name: "v1790892656.d3550c4571".to_string(),
            description: String::new(),
            published_at: None,
            prerelease: false,
            html_url: None,
            assets: [
                "Eden-Windows-d3550c4571-rog-ally-clang-pgo.zip",
                "Eden-Windows-d3550c4571-arm64-clang-pgo.zip",
                "Eden-Windows-d3550c4571-amd64-clang-pgo.zip",
                "Eden-Windows-d3550c4571-amd64-msvc-standard.zip",
                "Eden-macOS-d3550c4571.dmg",
            ]
            .into_iter()
            .map(|name| ReleaseAsset {
                name: name.to_string(),
                download_url: format!("https://nightly.eden-emu.dev/{name}"),
                size: 0,
                content_type: None,
            })
            .collect(),
        };
        assert!(select_eden_nightly_windows_asset(&release, "x86_64")
            .unwrap()
            .ends_with("-amd64-clang-pgo.zip"));
        assert!(select_eden_nightly_windows_asset(&release, "aarch64")
            .unwrap()
            .ends_with("-arm64-clang-pgo.zip"));
        assert!(select_macos_asset(&release, EDEN_NIGHTLY_BRANCH)
            .unwrap()
            .ends_with(".dmg"));
        release
            .assets
            .retain(|asset| !asset.name.contains("-amd64-"));
        assert_eq!(select_eden_nightly_windows_asset(&release, "x86_64"), None);
    }

    #[test]
    fn test_select_macos_asset_eden() {
        let release = ReleaseInfo {
            name: "v0.0.4-rc3".to_string(),
            tag_name: "v0.0.4-rc3".to_string(),
            description: "".to_string(),
            published_at: None,
            prerelease: false,
            html_url: None,
            assets: vec![
                ReleaseAsset {
                    name: "Eden-Windows-v0.0.4-rc3-amd64-msvc-standard.zip".to_string(),
                    download_url: "https://example.com/windows.zip".to_string(),
                    size: 0,
                    content_type: None,
                },
                ReleaseAsset {
                    name: "Eden-macOS-v0.0.4-rc3.tar.gz".to_string(),
                    download_url: "https://example.com/macos.tar.gz".to_string(),
                    size: 0,
                    content_type: None,
                },
                ReleaseAsset {
                    name: "Eden-Linux-v0.0.4-rc3-x86_64.AppImage".to_string(),
                    download_url: "https://example.com/linux.AppImage".to_string(),
                    size: 0,
                    content_type: None,
                },
            ],
        };

        let url = select_macos_asset(&release, "eden");
        assert_eq!(url, Some("https://example.com/macos.tar.gz".to_string()));
    }

    #[test]
    fn test_select_windows_asset_citron_prefers_msvc() {
        let release = ReleaseInfo {
            name: "2026-04-27".to_string(),
            tag_name: "2026-04-27".to_string(),
            description: "".to_string(),
            published_at: None,
            prerelease: false,
            html_url: None,
            assets: vec![
                ReleaseAsset {
                    name: "Citron-windows-nightly-0237a9b88-x64-clangtron.zip".to_string(),
                    download_url: "https://example.com/clangtron.zip".to_string(),
                    size: 0,
                    content_type: None,
                },
                ReleaseAsset {
                    name: "Citron-windows-nightly-0237a9b88-x64-msvc.zip".to_string(),
                    download_url: "https://example.com/msvc.zip".to_string(),
                    size: 0,
                    content_type: None,
                },
            ],
        };

        let url = select_windows_asset(&release, CITRON_STABLE_BRANCH);
        assert_eq!(url, Some("https://example.com/msvc.zip".to_string()));
    }

    #[test]
    fn test_select_windows_asset_citron_falls_back_to_clangtron() {
        let release = ReleaseInfo {
            name: "2026-04-27".to_string(),
            tag_name: "2026-04-27".to_string(),
            description: "".to_string(),
            published_at: None,
            prerelease: false,
            html_url: None,
            assets: vec![ReleaseAsset {
                name: "Citron-windows-nightly-0237a9b88-x64-clangtron.zip".to_string(),
                download_url: "https://example.com/clangtron.zip".to_string(),
                size: 0,
                content_type: None,
            }],
        };

        let url = select_windows_asset(&release, CITRON_NIGHTLY_BRANCH);
        assert_eq!(url, Some("https://example.com/clangtron.zip".to_string()));
    }

    #[test]
    fn test_select_macos_asset_citron_dmg() {
        let release = ReleaseInfo {
            name: "2026-04-27".to_string(),
            tag_name: "2026-04-27".to_string(),
            description: "".to_string(),
            published_at: None,
            prerelease: false,
            html_url: None,
            assets: vec![
                ReleaseAsset {
                    name: "citron_nightly-0237a9b88-linux-x86_64.AppImage".to_string(),
                    download_url: "https://example.com/linux.AppImage".to_string(),
                    size: 0,
                    content_type: None,
                },
                ReleaseAsset {
                    name: "Citron-Android-nightly-0237a9b88.apk".to_string(),
                    download_url: "https://example.com/android.apk".to_string(),
                    size: 0,
                    content_type: None,
                },
                ReleaseAsset {
                    name: "Citron-windows-nightly-0237a9b88-x64-msvc.zip".to_string(),
                    download_url: "https://example.com/windows.zip".to_string(),
                    size: 0,
                    content_type: None,
                },
                ReleaseAsset {
                    name: "Citron-macOS-nightly-0237a9b88.dmg.zsync".to_string(),
                    download_url: "https://example.com/macos.dmg.zsync".to_string(),
                    size: 0,
                    content_type: None,
                },
                ReleaseAsset {
                    name: "Source code (zip)".to_string(),
                    download_url: "https://example.com/source.zip".to_string(),
                    size: 0,
                    content_type: None,
                },
                ReleaseAsset {
                    name: "Citron-macOS-nightly-0237a9b88.dmg".to_string(),
                    download_url: "https://example.com/macos.dmg".to_string(),
                    size: 0,
                    content_type: None,
                },
            ],
        };

        let url = select_macos_asset(&release, CITRON_STABLE_BRANCH);
        assert_eq!(url, Some("https://example.com/macos.dmg".to_string()));
    }

    #[test]
    fn test_find_existing_yuzu_user_dir_prefers_requested_branch() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        std::fs::create_dir_all(base.join("eden")).unwrap();
        std::fs::create_dir_all(base.join("citron")).unwrap();
        std::fs::create_dir_all(base.join("yuzu")).unwrap();

        assert_eq!(
            find_existing_yuzu_user_dir(base, "eden"),
            Some(base.join("eden"))
        );
        assert_eq!(
            find_existing_yuzu_user_dir(base, "citron"),
            Some(base.join("citron"))
        );
        assert_eq!(
            find_existing_yuzu_user_dir(base, CITRON_NIGHTLY_BRANCH),
            Some(base.join("citron"))
        );
        assert_eq!(
            find_existing_yuzu_user_dir(base, "mainline"),
            Some(base.join("yuzu"))
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_resolve_existing_macos_bundle_prefers_current_branch() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Eden.app")).unwrap();
        std::fs::create_dir_all(dir.path().join("yuzu.app")).unwrap();

        let app_path = resolve_existing_macos_bundle(dir.path(), "eden").unwrap();
        assert_eq!(app_path.file_name().unwrap().to_string_lossy(), "Eden.app");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_detect_yuzu_version_from_bundle_metadata_for_eden() {
        let dir = tempdir().unwrap();
        let app_path = dir.path().join("Eden.app");
        let contents_dir = app_path.join("Contents");
        let macos_dir = contents_dir.join("MacOS");
        std::fs::create_dir_all(&macos_dir).unwrap();
        std::fs::write(
            contents_dir.join("Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key>
  <string>Eden</string>
  <key>CFBundleShortVersionString</key>
  <string>v0.2.0-rc1</string>
  <key>CFBundleName</key>
  <string>Eden</string>
</dict>
</plist>"#,
        )
        .unwrap();
        let exe_path = macos_dir.join("Eden");
        std::fs::write(&exe_path, b"").unwrap();

        let detected = detect_yuzu_version_from_bundle_metadata(&exe_path);
        assert_eq!(
            detected,
            Some(("v0.2.0-rc1".to_string(), Some(EDEN_BRANCH.to_string())))
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn test_download_yuzu_rejects_citron_linux_before_network() {
        let error = download_yuzu("stable", "citron", |_| {}).await.unwrap_err();
        assert!(matches!(error, AppError::Unsupported(_)));
        assert!(error.to_string().contains("AppImage"));
    }

    #[test]
    fn test_select_macos_asset_citron_dmg_is_not_selected_for_eden() {
        let release = ReleaseInfo {
            name: "stable".to_string(),
            tag_name: "stable-01c042048".to_string(),
            description: "".to_string(),
            published_at: None,
            prerelease: false,
            html_url: None,
            assets: vec![
                ReleaseAsset {
                    name: "Citron-windows-stable-01c042048-x64.zip".to_string(),
                    download_url: "https://example.com/windows.zip".to_string(),
                    size: 0,
                    content_type: None,
                },
                ReleaseAsset {
                    name: "Citron-macOS-stable-01c042048.dmg".to_string(),
                    download_url: "https://example.com/macos.dmg".to_string(),
                    size: 0,
                    content_type: None,
                },
                ReleaseAsset {
                    name: "citron_stable-01c042048-linux-x86_64.AppImage".to_string(),
                    download_url: "https://example.com/linux.AppImage".to_string(),
                    size: 0,
                    content_type: None,
                },
            ],
        };

        let url = select_macos_asset(&release, "eden");
        assert_eq!(url, None);
    }

    #[test]
    fn test_normalize_citron_bundle_name_accepts_expected_name() {
        let dir = tempdir().unwrap();
        let citron_app = dir.path().join("Citron.app");
        std::fs::create_dir_all(&citron_app).unwrap();

        let normalized = normalize_citron_bundle_name(&citron_app).unwrap();
        assert_eq!(normalized, citron_app);
    }

    #[test]
    fn test_normalize_citron_bundle_name_renames_case_mismatch() {
        let dir = tempdir().unwrap();
        let lower_case_app = dir.path().join("citron.app");
        let normalized_app = dir.path().join("Citron.app");
        std::fs::create_dir_all(&lower_case_app).unwrap();

        let normalized = normalize_citron_bundle_name(&lower_case_app).unwrap();
        assert_eq!(normalized, normalized_app);
        assert!(normalized.exists());

        let mut entries = std::fs::read_dir(dir.path()).unwrap();
        let installed_name = entries.next().unwrap().unwrap().file_name();
        assert_eq!(installed_name.to_string_lossy(), "Citron.app");
        assert!(entries.next().is_none());
    }

    #[test]
    fn test_normalize_citron_bundle_name_rejects_wrong_app() {
        let dir = tempdir().unwrap();
        let wrong_app = dir.path().join("Eden.app");
        std::fs::create_dir_all(&wrong_app).unwrap();

        let error = normalize_citron_bundle_name(&wrong_app).unwrap_err();
        assert!(matches!(error, AppError::Extract(_)));
        assert!(error.to_string().contains("Citron.app"));
    }

    #[test]
    fn test_citron_linux_unsupported_message_mentions_appimage() {
        let error = unsupported_citron_linux_error();
        assert!(matches!(error, AppError::Unsupported(_)));
        assert!(error.to_string().contains("AppImage"));
    }

    #[test]
    fn test_select_macos_asset_no_macos_build() {
        let release = ReleaseInfo {
            name: "old-version".to_string(),
            tag_name: "v0.0.1".to_string(),
            description: "".to_string(),
            published_at: None,
            prerelease: false,
            html_url: None,
            assets: vec![
                ReleaseAsset {
                    name: "Eden-Windows-v0.0.1.zip".to_string(),
                    download_url: "https://example.com/windows.zip".to_string(),
                    size: 0,
                    content_type: None,
                },
                ReleaseAsset {
                    name: "Eden-Linux-v0.0.1.AppImage".to_string(),
                    download_url: "https://example.com/linux.AppImage".to_string(),
                    size: 0,
                    content_type: None,
                },
            ],
        };

        let url = select_macos_asset(&release, "eden");
        assert_eq!(url, None);
    }

    #[test]
    fn test_select_macos_asset_excludes_other_platforms() {
        let release = ReleaseInfo {
            name: "test".to_string(),
            tag_name: "test".to_string(),
            description: "".to_string(),
            published_at: None,
            prerelease: false,
            html_url: None,
            assets: vec![
                ReleaseAsset {
                    name: "Eden-Windows-test.zip".to_string(),
                    download_url: "https://example.com/windows.zip".to_string(),
                    size: 0,
                    content_type: None,
                },
                ReleaseAsset {
                    name: "Eden-Linux-test.AppImage".to_string(),
                    download_url: "https://example.com/linux.AppImage".to_string(),
                    size: 0,
                    content_type: None,
                },
                ReleaseAsset {
                    name: "Eden-Android-test.apk".to_string(),
                    download_url: "https://example.com/android.apk".to_string(),
                    size: 0,
                    content_type: None,
                },
                ReleaseAsset {
                    name: "Eden-macOS-test.tar.gz".to_string(),
                    download_url: "https://example.com/macos.tar.gz".to_string(),
                    size: 0,
                    content_type: None,
                },
            ],
        };

        let url = select_macos_asset(&release, "eden");
        // 应该只选择 macOS 版本，排除其他平台
        assert_eq!(url, Some("https://example.com/macos.tar.gz".to_string()));
    }
}
