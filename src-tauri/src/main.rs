//! NS Emu Tools - 应用程序入口
//!
//! Nintendo Switch 模拟器管理工具

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use ns_emu_tools_lib::{commands, logging};
use tauri::{Emitter, Manager, WebviewWindow, WindowEvent};
use tracing::info;

fn logical_window_size(size: tauri::PhysicalSize<u32>, scale_factor: f64) -> (u32, u32) {
    let logical = size.to_logical::<u32>(scale_factor);
    ns_emu_tools_lib::config::clamp_window_size(logical.width, logical.height)
}

/// 设置窗口大小并监听窗口变化事件
fn setup_window(window: &WebviewWindow) {
    // 从配置读取窗口大小
    let config = ns_emu_tools_lib::config::get_config();
    let saved_size = tauri::PhysicalSize::new(config.setting.ui.width, config.setting.ui.height);
    let (width, height) = if config.setting.ui.window_size_is_logical {
        ns_emu_tools_lib::config::clamp_window_size(saved_size.width, saved_size.height)
    } else {
        // 旧版本把 Resized 的物理像素直接写入了配置，启动时迁移一次。
        let scale_factor = window.scale_factor().unwrap_or_else(|error| {
            tracing::warn!(
                "failed to get window scale factor for size migration: {}",
                error
            );
            1.0
        });
        logical_window_size(saved_size, scale_factor)
    };

    if let Err(e) = window.set_min_size(Some(tauri::Size::Logical(tauri::LogicalSize::new(
        ns_emu_tools_lib::config::MIN_WINDOW_WIDTH as f64,
        ns_emu_tools_lib::config::MIN_WINDOW_HEIGHT as f64,
    )))) {
        tracing::warn!("failed to set minimum window size: {}", e);
    }

    if (width, height) != (config.setting.ui.width, config.setting.ui.height)
        || !config.setting.ui.window_size_is_logical
    {
        if let Err(e) = ns_emu_tools_lib::config::update_window_size(width, height) {
            tracing::warn!("failed to persist normalized window size: {}", e);
        }
    }

    // 设置窗口大小
    if let Err(e) = window.set_size(tauri::Size::Logical(tauri::LogicalSize::new(
        width as f64,
        height as f64,
    ))) {
        tracing::warn!("设置窗口大小失败: {}", e);
    }

    // 监听窗口大小变化事件
    let resize_window = window.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::Resized(size) => match resize_window.scale_factor() {
            Ok(scale_factor) => {
                let (width, height) = logical_window_size(*size, scale_factor);
                if let Err(e) = ns_emu_tools_lib::config::update_window_size(width, height) {
                    tracing::warn!("保存窗口大小失败: {}", e);
                }
            }
            Err(e) => tracing::warn!("failed to get window scale factor on resize: {}", e),
        },
        WindowEvent::ScaleFactorChanged {
            scale_factor,
            new_inner_size,
            ..
        } => {
            let (width, height) = logical_window_size(*new_inner_size, *scale_factor);
            if let Err(e) = ns_emu_tools_lib::config::update_window_size(width, height) {
                tracing::warn!("保存窗口大小失败: {}", e);
            }
        }
        WindowEvent::CloseRequested { .. } => {
            if let Err(e) = ns_emu_tools_lib::config::flush_pending_config_save() {
                tracing::warn!("退出前刷新配置失败: {}", e);
            }
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_size_is_stable_across_display_scale_factors() {
        assert_eq!(
            logical_window_size(tauri::PhysicalSize::new(1300, 850), 1.0),
            (1300, 850)
        );
        assert_eq!(
            logical_window_size(tauri::PhysicalSize::new(1950, 1275), 1.5),
            (1300, 850)
        );
        assert_eq!(
            logical_window_size(tauri::PhysicalSize::new(2600, 1700), 2.0),
            (1300, 850)
        );
    }
}

fn main() {
    // 初始化日志系统
    // 使用 Box::leak 确保 WorkerGuard 在整个程序运行期间保持活跃
    // 这样日志可以持续写入文件
    let _guard = Box::leak(Box::new(logging::init()));

    info!("启动 NS Emu Tools v{}", ns_emu_tools_lib::CURRENT_VERSION);

    // 检查并安装 WebView2 运行时
    // 如果未安装，会提示用户并自动下载安装
    // 如果用户取消或安装失败，程序将退出
    if let Err(e) = ns_emu_tools_lib::utils::webview::check_and_install_on_startup() {
        tracing::error!("WebView2 检查/安装失败: {}", e);
        std::process::exit(1);
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            // 全局 panic 处理：记录日志，并尽最大努力通知前端展示错误
            // 注意：panic 后进程可能处于不稳定状态，这里只做 best-effort。
            {
                let app_handle = app.handle().clone();
                std::panic::set_hook(Box::new(move |panic_info| {
                    let payload = if let Some(s) = panic_info.payload().downcast_ref::<&str>() {
                        (*s).to_string()
                    } else if let Some(s) = panic_info.payload().downcast_ref::<String>() {
                        s.clone()
                    } else {
                        "非字符串类型的 panic 信息".to_string()
                    };

                    let location = panic_info
                        .location()
                        .map(|l| format!("{}:{}", l.file(), l.line()))
                        .unwrap_or_else(|| "未知位置".to_string());

                    let msg = format!("程序发生 panic，位置：{}，详情：{}", location, payload);

                    tracing::error!("{}", msg);

                    // 前端展示：notify-message
                    let _ = app_handle.emit(
                        ns_emu_tools_lib::services::notifier::events::NOTIFY_MESSAGE,
                        ns_emu_tools_lib::models::response::NotifyMessage::error(format!(
                            "程序发生严重错误：{}",
                            msg
                        )),
                    );

                    // 同时也发一条 log-message，方便控制台查看
                    let _ = app_handle.emit(
                        ns_emu_tools_lib::services::notifier::events::LOG_MESSAGE,
                        format!("[严重错误] {}", msg),
                    );
                }));
            }

            // 获取主窗口
            if let Some(window) = app.get_webview_window("main") {
                setup_window(&window);
            }

            tauri::async_runtime::spawn(async {
                if let Err(e) =
                    ns_emu_tools_lib::services::network::warmup_github_mirror_cache().await
                {
                    tracing::warn!("预热 GitHub 镜像缓存失败: {}", e);
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::graphics_components::validate_nr_preset,
            commands::graphics_components::nr_preset_environment,
            commands::graphics_components::list_graphics_component_targets,
            commands::graphics_components::get_graphics_gpu_capabilities,
            commands::graphics_components::get_xess_component,
            commands::graphics_components::install_xess_component,
            commands::graphics_components::uninstall_xess_component,
            commands::graphics_components::save_xess_settings,
            commands::graphics_components::launch_xess,
            commands::graphics_components::live_xess,
            commands::graphics_components::detect_streamline_fg,
            commands::graphics_components::live_streamline_fg,
            commands::graphics_components::get_native_nr_component,
            commands::graphics_components::install_native_nr_runtime,
            commands::graphics_components::uninstall_native_nr_runtime,
            commands::graphics_components::install_streamline_fg,
            commands::graphics_components::launch_streamline_fg,
            commands::graphics_components::uninstall_streamline_fg,
            // Common commands
            commands::common::get_config,
            commands::common::save_config,
            commands::common::get_storage,
            commands::common::get_app_version,
            commands::common::get_platform,
            commands::common::open_folder,
            commands::common::open_config_folder,
            commands::common::open_url,
            commands::common::update_setting,
            commands::common::update_last_open_emu_page,
            commands::common::update_dark_state,
            commands::common::update_window_size,
            commands::common::delete_history_path,
            commands::common::delete_path,
            commands::common::check_update,
            commands::common::load_change_log,
            commands::common::get_github_mirrors,
            commands::common::refresh_github_mirrors,
            commands::common::take_pending_github_mirror_fallback_notice,
            commands::common::get_game_data,
            commands::common::get_available_firmware_infos,
            commands::common::load_history_path,
            commands::common::detect_firmware_version,
            commands::common::download_app_update,
            commands::common::install_app_update,
            commands::common::update_self_by_tag,
            commands::common::cancel_download_command,
            // Yuzu commands
            commands::yuzu::get_all_yuzu_versions,
            commands::ns2::get_ns2_status,
            commands::ns2::update_ns2_install_parent,
            commands::ns2::get_ns2_versions,
            commands::ns2::get_ns2_changelog,
            commands::ns2::install_ns2_version,
            commands::ns2::start_ns2,
            commands::yuzu::install_yuzu_by_version,
            commands::yuzu::detect_yuzu_version_command,
            commands::yuzu::start_yuzu_command,
            commands::yuzu::get_yuzu_exe_path_command,
            commands::yuzu::open_yuzu_keys_folder_command,
            commands::yuzu::get_yuzu_user_path_command,
            commands::yuzu::get_yuzu_nand_path_command,
            commands::yuzu::get_yuzu_load_path_command,
            commands::yuzu::update_yuzu_path_command,
            commands::yuzu::get_yuzu_change_logs_command,
            commands::yuzu::install_firmware_to_yuzu_command,
            commands::yuzu::switch_yuzu_branch,
            // Ryujinx commands
            commands::ryujinx::get_all_ryujinx_versions_command,
            commands::ryujinx::install_ryujinx_by_version_command,
            commands::ryujinx::start_ryujinx_command,
            commands::ryujinx::open_ryujinx_keys_folder_command,
            commands::ryujinx::get_ryujinx_user_folder_command,
            commands::ryujinx::update_ryujinx_path_command,
            commands::ryujinx::get_ryujinx_change_logs_command,
            commands::ryujinx::install_firmware_to_ryujinx_command,
            commands::ryujinx::detect_ryujinx_branch_command,
            commands::ryujinx::ask_and_update_ryujinx_path_command,
            commands::ryujinx::detect_ryujinx_version_command,
            // Cheats commands
            commands::cheats::scan_all_cheats_folder,
            commands::cheats::list_all_cheat_files_from_folder,
            commands::cheats::load_cheat_chunk_info,
            commands::cheats::update_current_cheats,
            commands::cheats::open_cheat_mod_folder,
            // Save manager commands
            commands::save_manager::get_users_in_save_cmd,
            commands::save_manager::list_all_games_by_user_folder_cmd,
            commands::save_manager::backup_yuzu_save_folder_cmd,
            commands::save_manager::get_yuzu_save_backup_folder_cmd,
            commands::save_manager::update_yuzu_save_backup_folder_cmd,
            commands::save_manager::list_all_yuzu_backups_cmd,
            commands::save_manager::restore_yuzu_save_from_backup_cmd,
            commands::save_manager::open_yuzu_save_backup_folder_cmd,
        ])
        .run(tauri::generate_context!("tauri.conf.json"))
        .expect("运行 Tauri 应用程序时出错");
}
