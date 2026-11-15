use super::downloader::{init_download_manager, DownloadBackend, DownloadOptions};
#[cfg(windows)]
use super::downloader::{register_transient_download_manager, BytehaulBackend, DownloadManager};
use super::emulator_install::{is_staged_file, staging_dir, Replacement, INSTALL_PATH_LOCK};
use super::installer::*;
use crate::config::{effective_config_dir, get_config, update_ns2_parent, Config};
use crate::error::{AppError, AppResult};
use crate::models::ns2::Ns2Emulator;
use crate::repositories::ns2::{get_release, platform_supported, select_package};
use crate::utils::is_process_running_at_path;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

const RECEIPT: &str = ".ns-emu-tools-ns2.json";

#[derive(Deserialize, Serialize)]
struct Receipt {
    emulator: String,
    version: String,
    executable_size: u64,
    executable_modified: Option<SystemTime>,
    package_entries: Vec<OsString>,
}

impl Receipt {
    fn matches_program(&self, path: &Path) -> bool {
        path.metadata().is_ok_and(|metadata| {
            self.executable_size == metadata.len()
                && self.executable_modified == metadata.modified().ok()
        })
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Ns2Status {
    path: PathBuf,
    installed: bool,
    installed_version: Option<String>,
    platform_supported: bool,
}

pub(crate) fn configured_root(emulator: Ns2Emulator, config: &Config) -> PathBuf {
    let parent = match emulator {
        Ns2Emulator::Lichii => &config.ns2.lichii_parent,
        Ns2Emulator::Eglantine => &config.ns2.eglantine_parent,
    };
    let parent = parent
        .clone()
        .unwrap_or_else(|| effective_config_dir().join("emulators"));
    parent.join(emulator.name())
}

pub(crate) fn set_parent(emulator: Ns2Emulator, parent: &Path) -> AppResult<Ns2Status> {
    if !parent.is_absolute() || !parent.is_dir() {
        return Err(AppError::DirectoryNotFound(parent.display().to_string()));
    }
    update_ns2_parent(emulator, parent.to_path_buf())?;
    Ok(status(emulator))
}

fn receipt(root: &Path, emulator: Ns2Emulator) -> Option<Receipt> {
    let file = fs::File::open(root.join(RECEIPT)).ok()?;
    let receipt: Receipt = serde_json::from_reader(file).ok()?;
    (receipt.emulator == emulator.slug() && !receipt.version.is_empty()).then_some(receipt)
}

#[cfg(target_os = "macos")]
fn app_bundle(root: &Path, emulator: Ns2Emulator) -> Option<PathBuf> {
    let name = format!("{}.app", emulator.slug());
    fs::read_dir(root)
        .ok()?
        .filter_map(Result::ok)
        .find_map(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .eq_ignore_ascii_case(&name)
                .then(|| entry.path())
        })
}

fn program(root: &Path, emulator: Ns2Emulator) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let program =
        super::emulator_install::bundle_executable(&app_bundle(root, emulator)?, emulator.slug())
            .ok()?;
    #[cfg(not(target_os = "macos"))]
    let program = root.join(format!(
        "{}{}",
        emulator.slug(),
        std::env::consts::EXE_SUFFIX
    ));

    is_staged_file(root, &program).then_some(program)
}

pub(crate) fn status(emulator: Ns2Emulator) -> Ns2Status {
    let _lock = INSTALL_PATH_LOCK.lock();
    let path = configured_root(emulator, &get_config());
    let executable = program(&path, emulator);
    let installed_version = executable.as_deref().and_then(|exe| {
        receipt(&path, emulator)
            .filter(|receipt| receipt.matches_program(exe))
            .map(|receipt| receipt.version)
    });
    Ns2Status {
        path,
        installed: executable.is_some(),
        installed_version,
        platform_supported: platform_supported(),
    }
}

pub(crate) fn is_running(root: &Path, emulator: Ns2Emulator) -> bool {
    program(root, emulator).is_some_and(|exe| is_process_running_at_path(&exe))
}

pub(crate) fn start(emulator: Ns2Emulator) -> AppResult<()> {
    let _lock = INSTALL_PATH_LOCK.lock();
    let root = configured_root(emulator, &get_config());
    let exe = program(&root, emulator)
        .ok_or_else(|| AppError::FileNotFound(root.display().to_string()))?;
    #[cfg(target_os = "macos")]
    {
        let app = exe
            .ancestors()
            .nth(3)
            .ok_or_else(|| AppError::FileNotFound(exe.display().to_string()))?;
        Command::new("open").arg(app).spawn()?;
    }
    #[cfg(not(target_os = "macos"))]
    Command::new(exe).current_dir(&root).spawn()?;
    Ok(())
}

pub(crate) fn check_destination(root: &Path, emulator: Ns2Emulator) -> AppResult<()> {
    if !platform_supported() {
        return Err(AppError::Unsupported(
            "当前系统或架构没有可用的 NS2 安装包".into(),
        ));
    }
    match root.symlink_metadata() {
        Ok(entry) if entry.is_dir() && !entry.file_type().is_symlink() => {
            if receipt(root, emulator).is_some() || fs::read_dir(root)?.next().is_none() {
                return Ok(());
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
        _ => {}
    }
    Err(AppError::Emulator(format!(
        "{} 已被占用，请选择另一个安装位置",
        root.display()
    )))
}

fn extract_package(package: &Path, staging: &Path, emulator: Ns2Emulator) -> AppResult<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let bundle = crate::utils::archive::extract_dmg(package, staging)?;
        let exe = crate::utils::finalize_macos_app_install(&bundle, Some(emulator.slug()))?;
        if !is_staged_file(staging, &exe) || program(staging, emulator).is_none() {
            return Err(AppError::Extract(format!(
                "安装包缺少 {} 应用",
                emulator.name()
            )));
        }
        Ok(staging.to_path_buf())
    }
    #[cfg(not(target_os = "macos"))]
    {
        crate::utils::archive::uncompress(package, staging, true)?;
        // Upstream ships both flat archives and archives with one enclosing folder.
        if program(staging, emulator).is_some() {
            return Ok(staging.to_path_buf());
        }
        let mut candidates = fs::read_dir(staging)?
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .filter(|path| program(path, emulator).is_some());
        match (candidates.next(), candidates.next()) {
            (Some(path), None) => Ok(path),
            _ => Err(AppError::Extract(format!(
                "安装包缺少唯一的 {} 程序入口",
                emulator.name()
            ))),
        }
    }
}

fn program_directory(root: &Path, emulator: Ns2Emulator) -> Option<PathBuf> {
    let exe = program(root, emulator)?.canonicalize().ok()?;
    Some(
        exe.parent()?
            .strip_prefix(root.canonicalize().ok()?)
            .ok()?
            .to_path_buf(),
    )
}

fn replace_package(root: &Path, payload: &Path, emulator: Ns2Emulator) -> AppResult<()> {
    let _lock = INSTALL_PATH_LOCK.lock();
    check_destination(root, emulator)?;
    let parent = root
        .parent()
        .ok_or_else(|| AppError::DirectoryNotFound(root.display().to_string()))?;
    Replacement::run(
        parent,
        || {
            if is_running(root, emulator) {
                return Err(AppError::Process(format!(
                    "{} 正在运行，请关闭后重试",
                    emulator.name()
                )));
            }
            Ok(())
        },
        |replacement| {
            if let Some(old) = receipt(root, emulator) {
                for entry in fs::read_dir(root)? {
                    let entry = entry?;
                    let name = entry.file_name();
                    if name != RECEIPT
                        && name != "user"
                        && name != "portable"
                        && !old.package_entries.contains(&name)
                    {
                        preserve_local_entry(replacement, &entry.path(), &payload.join(&name))?;
                    }
                }
            }
            let old_program_dir = program_directory(root, emulator).unwrap_or_default();
            let new_program_dir = program_directory(payload, emulator).unwrap_or_default();
            for name in ["user", "portable"] {
                if !old_program_dir.as_os_str().is_empty() {
                    let source = root.join(&old_program_dir).join(name);
                    let destination = payload.join(&new_program_dir).join(name);
                    preserve_local_entry(replacement, &source, &destination)?;
                }
                preserve_local_entry(replacement, &root.join(name), &payload.join(name))?;
            }
            replacement.replace_directory(payload, root)
        },
    )
}

fn preserve_local_entry(
    replacement: &mut Replacement,
    source: &Path,
    destination: &Path,
) -> AppResult<()> {
    match source.symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
        Ok(_) => {}
    }
    if destination.symlink_metadata().is_ok() {
        return Err(AppError::Emulator(format!(
            "安装包与本地文件冲突: {}",
            source.display()
        )));
    }
    replacement.move_entry(source, destination)
}

fn write_receipt(payload: &Path, emulator: Ns2Emulator, version: String) -> AppResult<()> {
    let exe = program(payload, emulator)
        .ok_or_else(|| AppError::Extract(format!("安装包缺少 {} 程序入口", emulator.name())))?;
    let metadata = exe.metadata()?;
    let package_entries = fs::read_dir(payload)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<std::io::Result<_>>()?;
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(payload.join(RECEIPT))?;
    serde_json::to_writer(
        file,
        &Receipt {
            emulator: emulator.slug().to_string(),
            version,
            executable_size: metadata.len(),
            executable_modified: metadata.modified().ok(),
            package_entries,
        },
    )?;
    Ok(())
}

pub(crate) async fn install(
    emulator: Ns2Emulator,
    version: &str,
    root: PathBuf,
    config: &Config,
    reporter: &InstallReporter,
) -> Result<(), String> {
    reporter.step(running_step(STEP_FETCH_VERSION, TITLE_FETCH_VERSION));
    let release = get_release(emulator, version)
        .await
        .map_err(|error| error.to_string())?;
    let asset = select_package(emulator, &release)
        .ok_or_else(|| format!("{} {} 没有适用于当前系统的安装包", emulator.name(), version))?;
    reporter.step(success_step(STEP_FETCH_VERSION, TITLE_FETCH_VERSION));

    let title = format!("下载 {}", emulator.name());
    let source = super::network::get_download_source_name(&asset.download_url);
    reporter
        .step(running_download_step(STEP_DOWNLOAD, &title).with_download_source(source.clone()));
    let backend = DownloadBackend::from(config.setting.download.backend.as_str());
    #[cfg(windows)]
    let local_manager = if backend == DownloadBackend::Aria2 {
        None
    } else {
        // A GitHub redirect can stop bytehaul's driver on Windows. Isolate the
        // transfer and stream it without parallel range connections.
        match BytehaulBackend::from_config() {
            Ok(manager) => Some(std::sync::Arc::new(manager)),
            Err(error) if backend == DownloadBackend::Auto => {
                tracing::warn!("无法初始化 NS2 Rust 下载器: {}", error);
                None
            }
            Err(error) => return Err(error.to_string()),
        }
    };
    #[cfg(windows)]
    let _registration = local_manager
        .as_ref()
        .map(|manager| register_transient_download_manager(manager.clone()));
    #[cfg(windows)]
    let manager = match local_manager {
        Some(manager) => manager as std::sync::Arc<dyn DownloadManager>,
        None => init_download_manager(backend)
            .await
            .map_err(|error| error.to_string())?,
    };
    #[cfg(not(windows))]
    let manager = init_download_manager(backend)
        .await
        .map_err(|error| error.to_string())?;
    let progress_reporter = reporter.clone();
    let progress_title = title.clone();
    let options = DownloadOptions {
        // Release tags change while the attachment name stays the same.
        filename: Some(format!("{}-{}", urlencoding::encode(version), asset.name)),
        ..Default::default()
    };
    #[cfg(windows)]
    let options = if backend != DownloadBackend::Aria2 {
        DownloadOptions {
            split: 1,
            max_connection_per_server: 1,
            ..options
        }
    } else {
        options
    };
    let result = manager
        .download_and_wait(
            &asset.download_url,
            options,
            Box::new(move |progress| {
                progress_reporter.step(download_progress_step(
                    STEP_DOWNLOAD,
                    &progress_title,
                    &progress,
                    Some(source.clone()),
                ));
            }),
        )
        .await
        .map_err(|error| error.to_string())?;
    reporter.step(success_download_step(STEP_DOWNLOAD, title));

    let parent = root
        .parent()
        .ok_or_else(|| format!("无效的安装目录 {}", root.display()))?
        .to_path_buf();
    let version = version.to_string();
    let package = result.path.clone();
    let (staging, payload) = reporter
        .run_blocking_step(STEP_EXTRACT, TITLE_EXTRACT, move || {
            let staging =
                staging_dir(&parent, ".ns2-install-").map_err(|error| error.to_string())?;
            let payload = extract_package(&package, &staging.path().join("package"), emulator)
                .map_err(|error| error.to_string())?;
            write_receipt(&payload, emulator, version).map_err(|error| error.to_string())?;
            Ok((staging, payload))
        })
        .await?;

    reporter
        .run_blocking_step(STEP_INSTALL, TITLE_INSTALL, move || {
            let _staging = staging;
            replace_package(&root, &payload, emulator).map_err(|error| error.to_string())
        })
        .await?;

    #[cfg(windows)]
    if matches!(emulator, Ns2Emulator::Lichii) || !asset.name.ends_with("-pgo.zip") {
        reporter.step(running_step(STEP_CHECK_ENV, TITLE_CHECK_ENV));
        super::msvc::check_and_install_msvc()
            .await
            .map_err(|error| error.to_string())?;
    }
    reporter.step(success_step(STEP_CHECK_ENV, TITLE_CHECK_ENV));
    if config.setting.download.auto_delete_after_install {
        let _ = fs::remove_file(result.path);
    }
    Ok(())
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64"))]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn stage_archive(
        parent: &Path,
        emulator: Ns2Emulator,
        version: &str,
        wrapper: &str,
    ) -> PathBuf {
        let archive = parent.join(format!("{version}.zip"));
        let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
        zip.start_file(
            format!("{wrapper}{}.exe", emulator.slug()),
            SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(version.as_bytes()).unwrap();
        zip.start_file(
            format!("{wrapper}{version}.dll"),
            SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"runtime").unwrap();
        zip.finish().unwrap();
        let payload = extract_package(&archive, &parent.join(version), emulator).unwrap();
        write_receipt(&payload, emulator, version.to_string()).unwrap();
        payload
    }

    #[test]
    fn updates_managed_packages_without_replacing_user_files_or_using_stale_libraries() {
        let temp = tempfile::tempdir().unwrap();
        for emulator in [Ns2Emulator::Lichii, Ns2Emulator::Eglantine] {
            let parent = temp.path().join(emulator.slug());
            fs::create_dir(&parent).unwrap();
            let root = parent.join(emulator.name());
            let initial = stage_archive(&parent, emulator, "first", "");
            replace_package(&root, &initial, emulator).unwrap();
            fs::create_dir(root.join("user")).unwrap();
            fs::write(root.join("user/save"), b"save").unwrap();
            fs::write(root.join("notes.txt"), b"notes").unwrap();
            let update = stage_archive(&parent, emulator, "second", "upstream-wrapper/");
            replace_package(&root, &update, emulator).unwrap();
            let executable = program(&root, emulator).unwrap();
            let installed = receipt(&root, emulator).unwrap();
            assert_eq!(installed.version, "second");
            assert!(installed.matches_program(&executable));
            assert!(!root.join("first.dll").exists());
            assert!(root.join("second.dll").is_file());
            assert_eq!(fs::read(root.join("user/save")).unwrap(), b"save");
            assert_eq!(fs::read(root.join("notes.txt")).unwrap(), b"notes");
            fs::write(&executable, b"external update").unwrap();
            assert!(!installed.matches_program(&executable));
        }
    }

    #[test]
    fn leaves_an_existing_unmanaged_destination_in_place() {
        let temp = tempfile::tempdir().unwrap();
        let emulator = Ns2Emulator::Lichii;
        let root = temp.path().join(emulator.name());
        fs::create_dir(&root).unwrap();
        fs::write(root.join("personal.txt"), b"notes").unwrap();
        let stage = stage_archive(temp.path(), emulator, "first", "");
        assert!(replace_package(&root, &stage, emulator).is_err());
        assert_eq!(fs::read(root.join("personal.txt")).unwrap(), b"notes");
        assert!(program(&root, emulator).is_none());
    }
}
