use super::wait_for_emulator_exit;
use crate::config::get_config;
use crate::models::ns2::Ns2Emulator;
use crate::repositories::ns2::{get_release, release_versions};
use crate::services::downloader::check_and_install_aria2_with_ui;
use crate::services::emulator_install::INSTALL_FLOW_LOCK;
use crate::services::installer::{install_steps, InstallReporter};
use crate::services::notifier::send_notify;
use crate::services::ns2::{self, Ns2Status};
use std::path::Path;
use tauri::Window;

#[tauri::command]
pub fn get_ns2_status(emulator: Ns2Emulator) -> Ns2Status {
    ns2::status(emulator)
}

#[tauri::command]
pub fn update_ns2_install_parent(
    emulator: Ns2Emulator,
    parent: String,
) -> Result<Ns2Status, String> {
    ns2::set_parent(emulator, Path::new(&parent)).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn get_ns2_versions(emulator: Ns2Emulator) -> Result<Vec<String>, String> {
    release_versions(emulator)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn get_ns2_changelog(emulator: Ns2Emulator, version: String) -> Result<String, String> {
    get_release(emulator, &version)
        .await
        .map(|release| release.description)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn install_ns2_version(
    emulator: Ns2Emulator,
    version: String,
    window: Window,
) -> Result<(), String> {
    let config = get_config();
    let root = ns2::configured_root(emulator, &config);
    let _flow = INSTALL_FLOW_LOCK.lock().await;
    ns2::check_destination(&root, emulator).map_err(|error| error.to_string())?;

    let reporter = InstallReporter::from_window(window.clone());
    reporter.start(install_steps(format!("下载 {}", emulator.name())));
    check_and_install_aria2_with_ui(window.clone())
        .await
        .map_err(|error| error.to_string())?;
    if let Err(error) = wait_for_emulator_exit(&window, emulator.name(), || {
        ns2::is_running(&root, emulator)
    })
    .await
    {
        reporter.finish_error(error.clone());
        return Err(error);
    }

    let result = ns2::install(emulator, &version, root, &config, &reporter).await;
    match &result {
        Ok(()) => {
            reporter.finish_success();
            let _ = send_notify(&window, &format!("{} 安装成功", emulator.name()));
        }
        Err(error) => reporter.finish_error(error.clone()),
    }
    result
}

#[tauri::command]
pub fn start_ns2(emulator: Ns2Emulator) -> Result<(), String> {
    ns2::start(emulator).map_err(|error| error.to_string())
}
