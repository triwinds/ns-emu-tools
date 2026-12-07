use crate::error::{AppError, AppResult};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use tempfile::{Builder, TempDir};
use tracing::warn;

// Downloads use a shared cache and the two families can share an install directory.
pub(crate) static INSTALL_FLOW_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
pub(super) static INSTALL_PATH_LOCK: parking_lot::Mutex<()> = parking_lot::const_mutex(());

pub(crate) fn install_root(path: &Path) -> PathBuf {
    path.canonicalize()
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

pub(super) fn same_install_root(left: &Path, right: &Path) -> bool {
    let left = install_root(left);
    let right = install_root(right);
    #[cfg(windows)]
    return left.as_os_str().eq_ignore_ascii_case(right.as_os_str());
    #[cfg(not(windows))]
    return left == right;
}

pub(super) fn staging_dir(root: &Path, prefix: &str) -> AppResult<TempDir> {
    fs::create_dir_all(root)?;
    Ok(Builder::new().prefix(prefix).tempdir_in(root)?)
}

pub(super) fn is_staged_file(staging: &Path, path: &Path) -> bool {
    path.is_file()
        && path.canonicalize().is_ok_and(|path| {
            staging
                .canonicalize()
                .is_ok_and(|staging| path.starts_with(staging))
        })
}

#[cfg(target_os = "macos")]
pub(super) fn bundle_executable(app: &Path, fallback: &str) -> AppResult<PathBuf> {
    let executable = crate::utils::get_macos_bundle_executable_path(app, Some(fallback))?;
    if !executable
        .canonicalize()?
        .starts_with(app.canonicalize()?.join("Contents/MacOS"))
    {
        return Err(AppError::Extract(format!(
            "应用程序入口位于 bundle 外部: {}",
            executable.display()
        )));
    }
    Ok(executable)
}

#[derive(Debug)]
enum Change {
    Displaced {
        original: PathBuf,
        backup: PathBuf,
    },
    Moved {
        source: PathBuf,
        destination: PathBuf,
    },
    #[cfg(not(target_os = "macos"))]
    File(PathBuf),
    #[cfg(not(target_os = "macos"))]
    Directory(PathBuf),
}

/// Keep prior files on the same volume until the entire replacement succeeds.
pub(super) struct Replacement {
    backups: TempDir,
    changes: Vec<Change>,
}

impl Replacement {
    pub(super) fn run<T>(
        root: &Path,
        check_stopped: impl FnOnce() -> AppResult<()>,
        replace: impl FnOnce(&mut Self) -> AppResult<T>,
    ) -> AppResult<T> {
        check_stopped()?;
        let mut replacement = Self {
            backups: staging_dir(root, ".emu-backup-")?,
            changes: Vec::new(),
        };
        let result = replace(&mut replacement);
        if result.is_err() {
            replacement.rollback();
        }
        result
    }

    pub(super) fn displace(&mut self, path: &Path) -> AppResult<()> {
        match fs::symlink_metadata(path) {
            Ok(_) => {
                let backup = self.backups.path().join(self.changes.len().to_string());
                fs::rename(path, &backup)?;
                self.changes.push(Change::Displaced {
                    original: path.to_path_buf(),
                    backup,
                });
                Ok(())
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn rename_new_file(&mut self, source: &Path, destination: &Path) -> AppResult<()> {
        fs::rename(source, destination)?;
        self.changes.push(Change::File(destination.to_path_buf()));
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(super) fn replace_directory(&mut self, source: &Path, destination: &Path) -> AppResult<()> {
        if destination.exists() && !destination.is_dir() {
            return Err(AppError::DirectoryNotFound(
                destination.display().to_string(),
            ));
        }
        self.displace(destination)?;
        self.move_entry(source, destination)?;
        Ok(())
    }

    pub(super) fn move_entry(&mut self, source: &Path, destination: &Path) -> AppResult<()> {
        fs::rename(source, destination)?;
        self.changes.push(Change::Moved {
            source: source.to_path_buf(),
            destination: destination.to_path_buf(),
        });
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn overlay(
        &mut self,
        source: &Path,
        destination: &Path,
        include: impl Fn(&std::ffi::OsStr) -> bool,
    ) -> AppResult<()> {
        self.overlay_filtered(source, destination, |path| {
            path.parent() != Some(destination) || include(path.file_name().unwrap_or_default())
        })
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn overlay_filtered(
        &mut self,
        source: &Path,
        destination: &Path,
        include: impl Fn(&Path) -> bool,
    ) -> AppResult<()> {
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            self.copy_entry(
                &entry.path(),
                &destination.join(entry.file_name()),
                &include,
            )?;
        }
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    fn copy_entry(
        &mut self,
        source: &Path,
        destination: &Path,
        include: &impl Fn(&Path) -> bool,
    ) -> AppResult<()> {
        if !include(destination) {
            return Ok(());
        }
        if source.is_dir() {
            if source.symlink_metadata()?.file_type().is_symlink()
                || destination
                    .symlink_metadata()
                    .is_ok_and(|entry| entry.file_type().is_symlink())
            {
                return Err(AppError::Emulator(format!(
                    "无法覆盖链接目录: {}",
                    destination.display()
                )));
            }
            match fs::create_dir(destination) {
                Ok(()) => self
                    .changes
                    .push(Change::Directory(destination.to_path_buf())),
                Err(error) if error.kind() == ErrorKind::AlreadyExists && destination.is_dir() => {}
                Err(error) => return Err(error.into()),
            }
            for entry in fs::read_dir(source)? {
                let entry = entry?;
                self.copy_entry(&entry.path(), &destination.join(entry.file_name()), include)?;
            }
        } else {
            if destination.is_dir() {
                return Err(AppError::Emulator(format!(
                    "无法覆盖目录: {}",
                    destination.display()
                )));
            }
            self.displace(destination)?;
            // Record the destination before copy since an I/O error can leave a partial file.
            self.changes.push(Change::File(destination.to_path_buf()));
            fs::copy(source, destination)?;
        }
        Ok(())
    }

    fn rollback(&mut self) {
        let mut failed = false;
        while let Some(change) = self.changes.pop() {
            let result = match &change {
                Change::Displaced { original, backup } => fs::rename(backup, original),
                Change::Moved {
                    source,
                    destination,
                } => fs::rename(destination, source),
                #[cfg(not(target_os = "macos"))]
                Change::File(path) => fs::remove_file(path),
                #[cfg(not(target_os = "macos"))]
                Change::Directory(path) => fs::remove_dir_all(path),
            };
            if let Err(error) = result {
                if error.kind() != ErrorKind::NotFound
                    || matches!(&change, Change::Displaced { .. } | Change::Moved { .. })
                {
                    failed = true;
                    warn!("恢复模拟器安装文件失败: {:?}: {}", change, error);
                }
            }
        }
        if failed {
            self.backups.disable_cleanup(true);
            warn!("保留模拟器备份: {}", self.backups.path().display());
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn keep_shared_install_entry(name: &std::ffi::OsStr, target: &str) -> bool {
    let name = name.to_string_lossy();
    if [
        "user",
        "portable",
        "cemu.exe",
        "yuzu.exe",
        "suzu.exe",
        "eden.exe",
        "citron.exe",
        "Eden.app",
        "Citron.app",
        "yuzu.app",
        "Ryujinx.app",
    ]
    .iter()
    .any(|protected| name.eq_ignore_ascii_case(protected))
    {
        return name.eq_ignore_ascii_case(target);
    }
    true
}

#[cfg(not(target_os = "macos"))]
pub(super) fn is_ryujinx_program(name: &std::ffi::OsStr) -> bool {
    #[cfg(target_os = "windows")]
    {
        let name = name.to_string_lossy().to_ascii_lowercase();
        name.starts_with("ryujinx") && name.ends_with(".exe")
    }
    #[cfg(not(target_os = "windows"))]
    {
        name == "Ryujinx.Ava" || name == "Ryujinx"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn concurrent_install_waits_until_the_previous_flow_finishes() {
        let first = INSTALL_FLOW_LOCK.lock().await;
        let second = tokio::spawn(async { INSTALL_FLOW_LOCK.lock().await });
        tokio::task::yield_now().await;
        assert!(!second.is_finished());
        drop(first);
        drop(second.await.unwrap());
    }

    #[test]
    fn process_restarted_after_extraction_blocks_replacement() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("eden.exe");
        fs::write(&old, "old").unwrap();
        let error = Replacement::run(
            root.path(),
            || Err(AppError::Process("running".to_string())),
            |_| -> AppResult<()> { panic!("replacement ran despite process check") },
        )
        .unwrap_err();
        assert!(matches!(error, AppError::Process(_)));
        assert_eq!(fs::read(&old).unwrap(), b"old");
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn replacement_rolls_back_overwritten_new_and_renamed_files() {
        let root = tempfile::tempdir().unwrap();
        let source = staging_dir(root.path(), ".package-").unwrap();
        for (name, content) in [
            ("eden.exe", "old"),
            ("SDL.dll", "old"),
            ("citron.exe", "other"),
        ] {
            fs::write(root.path().join(name), content).unwrap();
        }
        for name in ["eden.exe", "SDL.dll", "added.dll", "citron.exe"] {
            fs::write(source.path().join(name), "new").unwrap();
        }
        fs::create_dir(root.path().join("cannot-copy")).unwrap();
        fs::write(source.path().join("cannot-copy"), "file").unwrap();
        let result = Replacement::run(
            root.path(),
            || Ok(()),
            |replacement| {
                replacement.displace(&root.path().join("eden.exe"))?;
                replacement.overlay(source.path(), root.path(), |name| {
                    name != "cannot-copy" && keep_shared_install_entry(name, "eden.exe")
                })?;
                replacement.rename_new_file(
                    &root.path().join("eden.exe"),
                    &root.path().join("cemu.exe"),
                )?;
                replacement.overlay(source.path(), root.path(), |name| name == "cannot-copy")
            },
        );
        assert!(result.is_err());
        for name in ["eden.exe", "SDL.dll"] {
            assert_eq!(fs::read(root.path().join(name)).unwrap(), b"old");
        }
        assert_eq!(fs::read(root.path().join("citron.exe")).unwrap(), b"other");
        assert!(!root.path().join("added.dll").exists());
        assert!(!root.path().join("cemu.exe").exists());
    }
}
