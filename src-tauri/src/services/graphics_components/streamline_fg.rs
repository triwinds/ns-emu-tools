//! Read-only preflight for the pinned downloadable graphics package.
//! Deliberately separate target identity from GPU support and live session state.
use super::streamline_install;
use crate::models::graphics_components::GraphicsApi;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

#[path = "../../../crates/streamline-target-policy.rs"]
pub(super) mod target_policy;
use target_policy::{
    build_test, classify, validate_executable, BuildTest, Compatibility, TargetFamily,
};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CheckStatus {
    Passed,
    Blocked,
    Pending,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightCheck {
    id: &'static str,
    label: &'static str,
    status: CheckStatus,
    detail: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FgPreflight {
    executable: PathBuf,
    checked_at: String,
    target_version: Option<&'static str>,
    target_family: &'static str,
    build_test: Option<BuildTest>,
    compatibility: &'static str,
    requires_trial_confirmation: bool,
    target_sha256: Option<String>,
    checks: Vec<PreflightCheck>,
    package_available: bool,
    package_message: String,
    component_update_pending: bool,
    planned_destination: PathBuf,
    /// File installation state is separate from live frame-generation state.
    installation_state: &'static str,
    runtime_state: &'static str,
    vfg_runtime_ready: bool,
    vfg_component_ready: bool,
}

pub(super) fn file_digest(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("无法读取主程序：{e}"))?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("所选路径不是普通文件".into());
    }
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        let size = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if size == 0 {
            break;
        }
        digest.update(&buffer[..size]);
    }
    Ok(format!("{:x}", digest.finalize()))
}
pub async fn detect_online(
    executable: PathBuf,
    graphics_api: GraphicsApi,
) -> Result<FgPreflight, String> {
    let started = std::time::Instant::now();
    let (local, update) = tokio::join!(
        tauri::async_runtime::spawn_blocking(move || detect(executable, graphics_api)),
        super::streamline_update::check(),
    );
    let mut report = local.map_err(|e| e.to_string())??;
    report.apply_update(update);
    tracing::info!(
        elapsed_ms = started.elapsed().as_millis(),
        "画面增强组件前台检查已完成"
    );
    Ok(report)
}
impl FgPreflight {
    fn apply_update(&mut self, update: super::streamline_update::Update) {
        self.component_update_pending = update.refreshing;
        let installed = streamline_install::installed_package(&self.executable).ok();
        if let Some(latest) = update
            .package
            .as_ref()
            .filter(|p| p.common_version.is_some())
        {
            let current = installed.as_ref().is_some_and(|p| {
                p.version == latest.version && super::streamline_update::same_files(p, latest)
            });
            if self.installation_state == "installed" && !current {
                self.installation_state = "outdated";
            }
            self.package_available = super::streamline_download::available();
            let detail = if self.installation_state == "installed" && current {
                "公共程序和 NVIDIA 运行库已安装并通过校验。".to_owned()
            } else if super::distribution::local_ready("nvidia") {
                "公共程序和 NVIDIA 运行库已就绪，可离线安装；XeSS 运行库按需单独安装。".into()
            } else {
                "安装时自动下载并校验公共程序和 NVIDIA 运行库；已有分包缓存会复用。".into()
            };
            self.package_message = detail.clone();
            self.checks.push(PreflightCheck {
                id: "component-version",
                label: "图形组件版本",
                status: if self.installation_state == "installed" && current {
                    CheckStatus::Passed
                } else {
                    CheckStatus::Pending
                },
                detail,
            });
            return;
        }
        let verified_latest = update.fresh
            && update.package.as_ref().is_some_and(|latest| {
                installed.as_ref().is_some_and(|current| {
                    current.version == latest.version
                        && super::streamline_update::same_files(current, latest)
                })
            });
        let local_bundle = update
            .package
            .as_ref()
            .is_some_and(|p| !p.online() && p.version.starts_with("local-"));
        // Local availability was established by detect() through full file hashes.
        // A known manifest alone must not claim that its accompanying files exist.
        let verified_local_bundle = local_bundle && self.package_available;
        let detail = match update.package {
            Some(latest) => {
                self.package_available = !local_bundle || verified_local_bundle;
                self.planned_destination =
                    streamline_install::planned_package(&self.executable, &latest);
                let current = installed
                    .as_ref()
                    .map(|p| p.version.as_str())
                    .unwrap_or("未知");
                if self.installation_state == "installed"
                    && current == latest.version
                    && installed
                        .as_ref()
                        .is_some_and(|p| !super::streamline_update::same_files(p, &latest))
                {
                    format!(
                        "同版本组件的校验值发生变化：{}。请使用新版本清单；当前安装保持可用。",
                        latest.version
                    )
                } else if self.installation_state == "installed" && current != latest.version {
                    self.installation_state = "outdated";
                    if local_bundle {
                        format!("可更新到随程序附带的本地组件：{current} → {}。请先关闭使用画面增强的模拟器，再安装全部组件；共享目录将替换为新版本。", latest.version)
                    } else {
                        format!("发现组件小包更新：{current} → {}。请先关闭使用画面增强的模拟器，再下载并安装全部组件；稳定包缓存将复用。", latest.version)
                    }
                } else if self.installation_state == "outdated" && current == latest.version {
                    "当前模拟器需要重新登记或迁移旧安装布局。点击安装全部组件，校验后使用共享 runtime 目录。".into()
                } else if self.installation_state == "installed" && update.fresh {
                    if local_bundle {
                        format!("已安装本地配套组件：{}。文件校验已通过。", latest.version)
                    } else {
                        format!("已安装最新组件小包：{}。文件校验已通过。", latest.version)
                    }
                } else if self.installation_state == "installed" {
                    format!("已安装组件小包：{}。{}", latest.version, update.message)
                } else {
                    if local_bundle {
                        if verified_local_bundle {
                            format!(
                                "本地组件包 {} 已通过完整文件校验；点击安装全部组件即可使用共享运行库并登记当前模拟器，无需下载组件。",
                                latest.version
                            )
                        } else {
                            format!(
                                "本地组件包 {} 不可用。{} 请恢复程序旁的配套 streamline-fg-package 目录后重新检查。",
                                latest.version, self.package_message
                            )
                        }
                    } else {
                        format!(
                            "可安装组件小包：{}。自动下载并校验小包和配套稳定包。",
                            latest.version
                        )
                    }
                }
            }
            None => format!("{} {}", self.package_message, update.message),
        };
        self.package_message = detail.clone();
        self.checks.push(PreflightCheck {
            id: "component-version",
            label: if local_bundle {
                "本地组件包可用性"
            } else {
                "组件小包版本"
            },
            status: if verified_local_bundle
                || (self.installation_state == "installed" && verified_latest)
            {
                CheckStatus::Passed
            } else if local_bundle {
                CheckStatus::Blocked
            } else {
                CheckStatus::Pending
            },
            detail,
        });
    }
}

pub fn detect(executable: PathBuf, graphics_api: GraphicsApi) -> Result<FgPreflight, String> {
    let executable = executable
        .canonicalize()
        .map_err(|e| format!("无法访问模拟器：{e}"))?;
    let mut checks = Vec::new();
    let mut check = |id, label, status, detail| {
        checks.push(PreflightCheck {
            id,
            label,
            status,
            detail,
        })
    };
    check(
        "host",
        "操作系统",
        if cfg!(all(windows, target_arch = "x86_64")) {
            CheckStatus::Passed
        } else {
            CheckStatus::Blocked
        },
        "首版支持 Windows x64".into(),
    );
    let hash = file_digest(&executable)?;
    let family = TargetFamily::detect(&executable, &hash);
    let validation = validate_executable(&executable);
    let compatibility = classify(&executable, &hash, validation.is_ok());
    let build_test = validation.is_ok().then(|| build_test(&hash)).flatten();
    let requires_trial_confirmation =
        compatibility == Compatibility::Unverified && compatibility.authorize(false).is_err();
    check(
        "target",
        "模拟器适配",
        match compatibility {
            Compatibility::Verified | Compatibility::Adapted => CheckStatus::Passed,
            Compatibility::Unverified => CheckStatus::Pending,
            Compatibility::Incompatible => CheckStatus::Blocked,
        },
        match compatibility {
            Compatibility::Verified | Compatibility::Adapted => format!(
                "已适配 {} 系列的画面增强启动。版本更新无需匹配实测哈希；启动时仍检查显卡、Vulkan 和运行条件。",
                if family == TargetFamily::Yuzu { "Eden / Citron / yuzu" } else { "Ryujinx" }
            ),
            Compatibility::Unverified => {
                "未识别为已适配的模拟器。可明确选择尝试，启动时仍需通过显卡能力和运行条件检查".into()
            }
            Compatibility::Incompatible => validation.unwrap_err(),
        },
    );
    if matches!(
        compatibility,
        Compatibility::Verified | Compatibility::Adapted
    ) {
        check(
            "build-test",
            "具体版本实测记录",
            if build_test.is_some() {
                CheckStatus::Passed
            } else {
                CheckStatus::Pending
            },
            match &build_test {
                Some(record) => format!("本版本实测通过：{}。{}", record.version, record.detail),
                None => "当前版本尚无实测记录；已适配的通用增强路径可直接安装和启动。".into(),
            },
        );
    }
    check(
        "api",
        "图形接口",
        if graphics_api == GraphicsApi::Vulkan {
            CheckStatus::Passed
        } else {
            CheckStatus::Blocked
        },
        if family == TargetFamily::Yuzu {
            "需要在 Eden / Citron / yuzu 系列的全局和游戏专属设置中选择 Vulkan；专用启动不会改写配置。请关闭模拟器内置插帧，避免与 FG 重复处理".into()
        } else {
            "需要 Vulkan；此处按页面选择检查，启动前仍需核对模拟器设置".into()
        },
    );
    let (gpu_status, gpu_detail) = match super::gpu::detect() {
        Ok(gpu) if gpu.has_nvidia => (CheckStatus::Passed, gpu.preflight_detail()),
        Ok(_) => (
            CheckStatus::Blocked,
            "未检测到 NVIDIA 硬件显卡，无法使用画面增强。".into(),
        ),
        Err(error) => (
            CheckStatus::Pending,
            format!("本机显卡检测未完成：{error}。请重新检查。"),
        ),
    };
    check("gpu", "显卡型号初筛", gpu_status, gpu_detail);
    let package = streamline_install::availability();
    Ok(FgPreflight {
        planned_destination: streamline_install::planned(&executable),
        installation_state: streamline_install::state(&executable),
        vfg_runtime_ready: streamline_install::vfg_runtime().is_ok(),
        vfg_component_ready: streamline_install::vfg_component(&executable),
        executable,
        checked_at: chrono::Utc::now().to_rfc3339(),
        target_version: build_test.as_ref().map(|record| record.version),
        target_family: family.as_str(),
        build_test,
        compatibility: compatibility.as_str(),
        requires_trial_confirmation,
        target_sha256: Some(hash),
        checks,
        package_available: package.is_ok() || super::streamline_download::available(),
        package_message: match package {
            Ok(()) => "画面增强组件已缓存并通过完整校验。普通游戏不设帧数上限；失焦时暂停、回到前台可恢复；窗口操作或运行条件不满足仍可能停用 FG。".into(),
            Err(_) if super::streamline_download::available() => "安装时自动从 runtimes 仓库下载并校验 NR、SR / DLAA、FG 与配套图层，无需手动寻找 DLL。".into(),
            Err(error) => error,
        },
        runtime_state: "unknown",
        component_update_pending: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg(all(windows, target_arch = "x86_64"))]
    #[ignore = "Read-only preflight and authorization of actual EXEs from FG_SUPPORT_TARGETS"]
    fn local_adapted_target_reports() {
        let targets = std::env::var_os("FG_SUPPORT_TARGETS").expect("FG_SUPPORT_TARGETS");
        for target in std::env::split_paths(&targets) {
            let report = detect(target, GraphicsApi::Vulkan).unwrap();
            assert!(matches!(report.compatibility, "verified" | "adapted"));
            assert!(!report.requires_trial_confirmation);
            streamline_install::authorize(
                &report.executable,
                GraphicsApi::Vulkan,
                false,
                report.target_sha256.as_deref().unwrap(),
            )
            .unwrap();
            println!("{}", serde_json::to_string_pretty(&report).unwrap());
        }
    }
    #[tokio::test]
    #[ignore = "Read-only preflight timing using FG_CHECK_TARGET and optional FG_CHECK_CONFIG"]
    async fn local_preflight_timing() {
        if let Some(path) = std::env::var_os("FG_CHECK_CONFIG") {
            let config: crate::config::Config =
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            crate::config::CONFIG.write().setting.network = config.setting.network;
        }
        let target = PathBuf::from(std::env::var_os("FG_CHECK_TARGET").expect("FG_CHECK_TARGET"));
        let started = std::time::Instant::now();
        let report = detect_online(target.clone(), GraphicsApi::Vulkan)
            .await
            .unwrap();
        println!(
            "First preflight: {:?}; {}",
            started.elapsed(),
            report
                .checks
                .iter()
                .find(|c| c.id == "component-version")
                .unwrap()
                .detail
        );
        tokio::time::sleep(std::time::Duration::from_secs(8)).await;
        let started = std::time::Instant::now();
        let report = detect_online(target, GraphicsApi::Vulkan).await.unwrap();
        println!(
            "Cached preflight: {:?}; {}",
            started.elapsed(),
            report
                .checks
                .iter()
                .find(|c| c.id == "component-version")
                .unwrap()
                .detail
        );
    }
    #[test]
    fn remote_update_exposes_install_action_while_offline_report_retains_installed_state() {
        let make_report = || FgPreflight {
            executable: std::env::temp_dir().join("unused-preflight-test.exe"),
            checked_at: String::new(),
            target_version: None,
            target_family: "ryujinx",
            build_test: None,
            compatibility: "verified",
            requires_trial_confirmation: false,
            target_sha256: None,
            checks: vec![],
            package_available: false,
            package_message: String::new(),
            planned_destination: PathBuf::new(),
            installation_state: "installed",
            runtime_state: "unknown",
            vfg_runtime_ready: false,
            vfg_component_ready: false,
            component_update_pending: false,
        };
        let latest = super::super::streamline_update::tests::fixture();
        let mut report = make_report();
        report.apply_update(super::super::streamline_update::Update {
            package: Some(latest),
            message: String::new(),
            fresh: true,
            refreshing: false,
        });
        assert_eq!(report.installation_state, "outdated");
        assert!(report.package_available && report.package_message.contains("发现组件小包更新"));
        assert!(matches!(
            report.checks.last().unwrap().status,
            CheckStatus::Pending
        ));
        let mut report = make_report();
        report.apply_update(super::super::streamline_update::Update {
            package: None,
            message: "未能检查远端组件更新".into(),
            fresh: false,
            refreshing: false,
        });
        assert_eq!(report.installation_state, "installed");
        assert!(matches!(
            report.checks.last().unwrap().status,
            CheckStatus::Pending
        ));
    }
    #[test]
    fn unknown_x64_program_needs_confirmation_but_dll_and_x86_are_incompatible() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("other.exe");
        let mut bytes = vec![0u8; 512];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[60..64].copy_from_slice(&64u32.to_le_bytes());
        bytes[64..68].copy_from_slice(b"PE\0\0");
        bytes[68..70].copy_from_slice(&0x8664u16.to_le_bytes());
        bytes[70..72].copy_from_slice(&1u16.to_le_bytes());
        bytes[84..86].copy_from_slice(&112u16.to_le_bytes());
        bytes[86..88].copy_from_slice(&2u16.to_le_bytes());
        bytes[88..90].copy_from_slice(&0x20bu16.to_le_bytes());
        std::fs::write(&exe, &bytes).unwrap();
        let result = detect(exe.clone(), GraphicsApi::Vulkan).unwrap();
        assert_eq!(result.compatibility, "unverified");
        assert!(result.requires_trial_confirmation);
        assert!(result.target_version.is_none());
        assert!(matches!(
            result
                .checks
                .iter()
                .find(|c| c.id == "target")
                .unwrap()
                .status,
            CheckStatus::Pending
        ));
        bytes[86..88].copy_from_slice(&0x2002u16.to_le_bytes());
        std::fs::write(&exe, &bytes).unwrap();
        assert_eq!(
            detect(exe.clone(), GraphicsApi::Vulkan)
                .unwrap()
                .compatibility,
            "incompatible"
        );
        bytes[86..88].copy_from_slice(&2u16.to_le_bytes());
        bytes[68..70].copy_from_slice(&0x14cu16.to_le_bytes());
        std::fs::write(&exe, &bytes).unwrap();
        assert_eq!(
            detect(exe, GraphicsApi::Vulkan).unwrap().compatibility,
            "incompatible"
        );
    }
    #[test]
    fn rejects_missing_target() {
        let dir = tempfile::tempdir().unwrap();
        assert!(detect(dir.path().join("missing.exe"), GraphicsApi::Vulkan).is_err());
    }
    #[test]
    fn adapted_builds_do_not_claim_version_tests_or_runtime_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["eden.exe", "citron.exe", "Ryujinx.exe"] {
            let exe = dir.path().join(name);
            std::fs::write(&exe, super::super::tests::pe(0x8664, 0x20b)).unwrap();
            let report = detect(exe, GraphicsApi::Vulkan).unwrap();
            assert_eq!(report.compatibility, "adapted");
            assert!(!report.requires_trial_confirmation);
            assert!(report.target_version.is_none());
            assert!(report.build_test.is_none());
            assert!(matches!(
                report
                    .checks
                    .iter()
                    .find(|c| c.id == "target")
                    .unwrap()
                    .status,
                CheckStatus::Passed
            ));
            assert!(matches!(
                report
                    .checks
                    .iter()
                    .find(|c| c.id == "build-test")
                    .unwrap()
                    .status,
                CheckStatus::Pending
            ));
            assert_eq!(report.runtime_state, "unknown");
            if name == "Ryujinx.exe" {
                continue;
            }
            assert!(report
                .checks
                .iter()
                .find(|c| c.id == "api")
                .unwrap()
                .detail
                .contains("游戏专属设置"));
        }
    }
    #[test]
    fn unknown_executable_cannot_pass_identity_or_claim_runtime_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("Ryujinx.exe");
        std::fs::write(&exe, b"not the frozen executable").unwrap();
        std::fs::write(dir.path().join("ReShade64.dll"), b"user file").unwrap();
        let result = detect(exe, GraphicsApi::OpenGl).unwrap();
        assert!(matches!(
            result
                .checks
                .iter()
                .find(|c| c.id == "target")
                .unwrap()
                .status,
            CheckStatus::Blocked
        ));
        assert!(matches!(
            result.checks.iter().find(|c| c.id == "api").unwrap().status,
            CheckStatus::Blocked
        ));
        assert_eq!(result.runtime_state, "unknown");
        assert_eq!(
            std::fs::read(dir.path().join("ReShade64.dll")).unwrap(),
            b"user file"
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
