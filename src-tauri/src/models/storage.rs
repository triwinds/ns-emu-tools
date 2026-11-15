//! 存储模型
//!
//! 用于持久化存储历史记录等数据

use crate::config::{effective_config_dir, RyujinxConfig, YuzuConfig};
use crate::error::AppResult;
use crate::utils::write_string_atomic;
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
#[cfg(windows)]
use std::path::{Component, Prefix};
use std::path::{Path, PathBuf};
use tracing::{debug, info, warn};

/// 全局存储实例
pub static STORAGE: Lazy<RwLock<Storage>> = Lazy::new(|| {
    RwLock::new(Storage::load().unwrap_or_else(|e| {
        warn!("加载存储失败，使用默认存储: {}", e);
        Storage::default()
    }))
});

static STORAGE_LAST_SAVED: Lazy<RwLock<Option<Storage>>> = Lazy::new(|| RwLock::new(None));

/// 获取存储文件路径
pub fn storage_path() -> PathBuf {
    let dir = effective_config_dir();

    if let Err(e) = std::fs::create_dir_all(&dir) {
        warn!("创建存储目录失败：{}", e);
    }

    dir.join("storage.json")
}

/// 持久化存储
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct Storage {
    /// Yuzu 历史配置
    #[serde(default)]
    pub yuzu_history: HashMap<String, YuzuConfig>,
    /// Ryujinx 历史配置
    #[serde(default)]
    pub ryujinx_history: HashMap<String, RyujinxConfig>,
    /// Yuzu 存档备份路径
    #[serde(default = "default_yuzu_save_backup_path")]
    pub yuzu_save_backup_path: PathBuf,
}

fn default_yuzu_save_backup_path() -> PathBuf {
    directories::UserDirs::new()
        .and_then(|dirs| {
            dirs.document_dir()
                .map(|path| path.join("yuzu_save_backup"))
        })
        .unwrap_or_else(|| PathBuf::from("yuzu_save_backup"))
}

fn history_path_key(path: &Path) -> String {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    #[cfg(windows)]
    {
        let mut parts = path.components();
        if let Some(Component::Prefix(prefix)) = parts.next() {
            match prefix.kind() {
                Prefix::VerbatimDisk(drive) => {
                    return format!("{}:{}", drive as char, parts.as_path().display());
                }
                Prefix::VerbatimUNC(server, share) => {
                    return format!(
                        r"\\{}\{}{}",
                        server.to_string_lossy(),
                        share.to_string_lossy(),
                        parts.as_path().display(),
                    )
                    .trim_end_matches('\\')
                    .to_string();
                }
                _ => {}
            }
        }
    }
    path.to_string_lossy().into_owned()
}

fn equivalent_history_keys(left: &str, right: &str) -> bool {
    if cfg!(windows) {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

#[cfg(windows)]
fn legacy_unc_key_matches(stored_key: &str, key: &str) -> bool {
    // Older versions stripped the verbatim prefix and lost the UNC prefix.
    key.strip_prefix(r"\\").is_some_and(|unc| {
        stored_key
            .strip_prefix(r"UNC\")
            .is_some_and(|old| old.eq_ignore_ascii_case(unc.trim_end_matches('\\')))
    })
}

fn matching_history_keys<'a, T>(
    history: &'a HashMap<String, T>,
    key: &'a str,
    path_of: impl Fn(&T) -> &Path + 'a,
) -> impl Iterator<Item = &'a String> {
    history.iter().filter_map(move |(stored_key, config)| {
        let stored_matches = equivalent_history_keys(&history_path_key(Path::new(stored_key)), key);
        #[cfg(windows)]
        let stored_matches = stored_matches || legacy_unc_key_matches(stored_key, key);
        (stored_matches && equivalent_history_keys(&history_path_key(path_of(config)), key))
            .then_some(stored_key)
    })
}

fn find_history<'a, T>(
    history: &'a HashMap<String, T>,
    path: &Path,
    path_of: impl Copy + Fn(&T) -> &Path,
) -> Option<&'a T> {
    let key = history_path_key(path);
    if let Some(config) = history.get(&key) {
        if equivalent_history_keys(&history_path_key(path_of(config)), &key) {
            return Some(config);
        }
    }
    matching_history_keys(history, &key, path_of)
        .min()
        .and_then(|stored_key| history.get(stored_key))
}

fn replace_history<T>(
    history: &mut HashMap<String, T>,
    config: T,
    path_of: impl Copy + Fn(&T) -> &Path,
) {
    let key = history_path_key(path_of(&config));
    let aliases: Vec<_> = matching_history_keys(history, &key, path_of)
        .cloned()
        .collect();
    for alias in aliases {
        history.remove(&alias);
    }
    history.insert(key, config);
}

fn remove_history<T>(
    history: &mut HashMap<String, T>,
    path: &Path,
    path_of: impl Copy + Fn(&T) -> &Path,
) -> bool {
    let input = path.to_string_lossy();
    let key = history_path_key(path);
    #[cfg(windows)]
    let key = history
        .get(input.as_ref())
        .map(|config| history_path_key(path_of(config)))
        .filter(|canonical| legacy_unc_key_matches(&input, canonical))
        .unwrap_or(key);
    let aliases: Vec<_> = matching_history_keys(history, &key, path_of)
        .cloned()
        .collect();
    let removed = history.remove(input.as_ref()).is_some() || !aliases.is_empty();
    for alias in aliases {
        history.remove(&alias);
    }
    removed
}

#[cfg(windows)]
fn fix_legacy_unc_keys<T>(history: &mut HashMap<String, T>, path_of: impl Fn(&T) -> &Path) {
    let aliases: Vec<_> = history
        .iter()
        .filter(|(key, _)| key.starts_with(r"UNC\"))
        .filter_map(|(key, config)| {
            let canonical = history_path_key(path_of(config));
            legacy_unc_key_matches(key, &canonical).then(|| (key.clone(), canonical))
        })
        .collect();
    for (alias, canonical) in aliases {
        if let Some(config) = history.remove(&alias) {
            history.entry(canonical).or_insert(config);
        }
    }
}

impl Storage {
    pub(crate) fn yuzu_at(&self, path: &Path) -> Option<&YuzuConfig> {
        find_history(&self.yuzu_history, path, |config| &config.yuzu_path)
    }

    pub(crate) fn ryujinx_at(&self, path: &Path) -> Option<&RyujinxConfig> {
        find_history(&self.ryujinx_history, path, |config| &config.path)
    }

    /// 从文件加载存储
    pub fn load() -> AppResult<Self> {
        let path = storage_path();
        if path.exists() {
            info!("从 {} 加载存储", path.display());
            let content = std::fs::read_to_string(&path)?;
            let storage: Storage = serde_json::from_str(&content)?;
            *STORAGE_LAST_SAVED.write() = Some(storage.clone());
            #[cfg(windows)]
            let storage = {
                let mut storage = storage;
                fix_legacy_unc_keys(&mut storage.yuzu_history, |config| &config.yuzu_path);
                fix_legacy_unc_keys(&mut storage.ryujinx_history, |config| &config.path);
                storage
            };
            debug!("存储加载成功");
            Ok(storage)
        } else {
            info!("存储文件不存在，使用默认存储");
            let storage = Self::default();
            storage.save()?;
            Ok(storage)
        }
    }

    /// 保存存储到文件
    pub fn save(&self) -> AppResult<()> {
        if STORAGE_LAST_SAVED.read().as_ref() == Some(self) {
            debug!("存储未变化，跳过写盘");
            return Ok(());
        }

        let path = storage_path();
        info!("保存存储到 {}", path.display());
        let content = serde_json::to_string_pretty(self)?;
        write_string_atomic(&path, &content)?;
        *STORAGE_LAST_SAVED.write() = Some(self.clone());
        debug!("存储保存成功");
        Ok(())
    }
}

/// 添加 Yuzu 历史记录
pub fn add_yuzu_history(config: YuzuConfig, dump: bool) -> AppResult<()> {
    update_history(dump, move |storage| {
        replace_history(&mut storage.yuzu_history, config, |config| {
            &config.yuzu_path
        });
        true
    })
}

/// 添加 Ryujinx 历史记录
pub fn add_ryujinx_history(config: RyujinxConfig, dump: bool) -> AppResult<()> {
    update_history(dump, move |storage| {
        replace_history(&mut storage.ryujinx_history, config, |config| &config.path);
        true
    })
}

fn update_history(dump: bool, update: impl FnOnce(&mut Storage) -> bool) -> AppResult<()> {
    let mut storage = STORAGE.write();
    let mut updated = storage.clone();
    if update(&mut updated) {
        if dump {
            updated.save()?;
        }
        *storage = updated;
    }
    Ok(())
}

/// 删除历史记录路径
pub fn delete_history_path(emu_type: &str, path_to_delete: &str) -> AppResult<()> {
    let path = Path::new(path_to_delete);
    update_history(true, |storage| {
        if emu_type == "yuzu" {
            remove_history(&mut storage.yuzu_history, path, |config| &config.yuzu_path)
        } else {
            remove_history(&mut storage.ryujinx_history, path, |config| &config.path)
        }
    })
}

/// 获取当前存储的克隆
pub fn get_storage() -> Storage {
    STORAGE.read().clone()
}

/// 加载历史路径列表
pub fn load_history_path(emu_type: &str) -> AppResult<Vec<String>> {
    use crate::config::CONFIG;

    let storage = STORAGE.read();
    let config = CONFIG.read();

    let mut paths: std::collections::HashSet<String> = if emu_type == "yuzu" {
        storage.yuzu_history.keys().cloned().collect()
    } else {
        storage.ryujinx_history.keys().cloned().collect()
    };

    // 添加当前配置的路径
    let current_path = if emu_type == "yuzu" {
        config.yuzu.yuzu_path.to_string_lossy().to_string()
    } else {
        config.ryujinx.path.to_string_lossy().to_string()
    };

    if !current_path.is_empty() {
        paths.insert(current_path);
    }

    let mut result: Vec<String> = paths.into_iter().collect();
    result.sort();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_roundtrip_restores_only_the_same_directory_and_deduplicates_aliases() {
        let base = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let relative = PathBuf::from(base.path().file_name().unwrap());
        let path = relative.join("emu");
        let other = relative.join("other");
        std::fs::create_dir(&path).unwrap();
        std::fs::create_dir(&other).unwrap();
        let physical = path.canonicalize().unwrap();
        let config = YuzuConfig {
            yuzu_path: path.clone(),
            yuzu_version: Some("installed".into()),
            yuzu_firmware: Some("firmware".into()),
            branch: "citron-nightly".into(),
        };
        let mut before = Storage::default();
        before
            .yuzu_history
            .insert(path.to_string_lossy().into_owned(), config.clone());
        before
            .yuzu_history
            .insert(other.to_string_lossy().into_owned(), config.clone());
        let mut loaded: Storage =
            serde_json::from_str(&serde_json::to_string(&before).unwrap()).unwrap();
        assert_eq!(loaded.yuzu_at(&physical), Some(&config));
        assert!(loaded.yuzu_at(&other).is_none());

        let mut updated = config.clone();
        updated.yuzu_version = Some("updated".into());
        replace_history(&mut loaded.yuzu_history, updated.clone(), |config| {
            &config.yuzu_path
        });
        assert_eq!(loaded.yuzu_at(&physical), Some(&updated));
        assert_eq!(loaded.yuzu_history.len(), 2);
        assert!(remove_history(
            &mut loaded.yuzu_history,
            &physical,
            |config| &config.yuzu_path
        ));
        assert!(loaded.yuzu_at(&physical).is_none());
        assert!(loaded
            .yuzu_history
            .contains_key(other.to_string_lossy().as_ref()));
    }

    #[cfg(windows)]
    #[test]
    fn windows_history_handles_verbatim_disk_and_unc_keys() {
        assert_eq!(
            history_path_key(Path::new(r"\\?\Q:\emulators\ryujinx")),
            r"Q:\emulators\ryujinx"
        );
        let legacy = r"UNC\0.0.0.0\invalid-name\emu";
        let config = RyujinxConfig {
            path: PathBuf::from(r"\\?\UNC\0.0.0.0\invalid-name\emu"),
            version: Some("1.2.3".into()),
            firmware: Some("23.4.5".into()),
            branch: "nextendo".into(),
        };
        let plain = Path::new(r"\\0.0.0.0\invalid-name\emu");
        assert_eq!(history_path_key(&config.path), plain.to_string_lossy());
        let mut storage = Storage::default();
        storage
            .ryujinx_history
            .insert(legacy.to_string(), config.clone());
        assert_eq!(storage.ryujinx_at(plain), Some(&config));
        assert!(storage.ryujinx_at(Path::new(legacy)).is_none());
        let mut fixed = storage.clone();
        fix_legacy_unc_keys(&mut fixed.ryujinx_history, |config| &config.path);
        assert_eq!(
            fixed.ryujinx_history.keys().next().unwrap(),
            plain.to_string_lossy().as_ref()
        );
        assert_eq!(fixed.ryujinx_at(plain), Some(&config));
        assert!(remove_history(
            &mut storage.ryujinx_history,
            Path::new(legacy),
            |config| &config.path
        ));
        assert!(storage.ryujinx_history.is_empty());
    }

    #[test]
    fn test_default_storage() {
        let storage = Storage::default();
        assert!(storage.yuzu_history.is_empty());
        assert!(storage.ryujinx_history.is_empty());
    }

    #[test]
    fn test_storage_serialization() {
        let storage = Storage::default();
        let json = serde_json::to_string_pretty(&storage).unwrap();
        let parsed: Storage = serde_json::from_str(&json).unwrap();
        assert_eq!(storage.yuzu_save_backup_path, parsed.yuzu_save_backup_path);
    }

    #[test]
    fn test_storage_path_uses_config_directory() {
        let storage_path = storage_path();
        let config_path = crate::config::config_path();

        assert_eq!(storage_path.file_name().unwrap(), "storage.json");
        assert_eq!(storage_path.parent(), config_path.parent());
    }
}
