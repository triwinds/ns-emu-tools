use crate::error::{AppError, AppResult};
use crate::models::ns2::Ns2Emulator;
use crate::models::release::{ReleaseAsset, ReleaseInfo};
use crate::services::network::request_github_api;

pub(crate) fn package_suffixes(os: &str, arch: &str) -> &'static [&'static str] {
    match (os, arch) {
        ("windows", "x86_64") => &["windows-x86_64-pgo.zip", "windows-x86_64.zip"],
        ("macos", "aarch64") => &["macos-arm64.dmg"],
        ("linux", "x86_64") => &["linux-x86_64-pgo.tar.gz", "linux-x86_64.tar.gz"],
        ("linux", "aarch64") => &["linux-aarch64-pgo.tar.gz", "linux-aarch64.tar.gz"],
        _ => &[],
    }
}

pub(crate) fn platform_supported() -> bool {
    !package_suffixes(std::env::consts::OS, std::env::consts::ARCH).is_empty()
}

pub(crate) fn select_package(
    emulator: Ns2Emulator,
    release: &ReleaseInfo,
) -> Option<&ReleaseAsset> {
    select_package_for(
        emulator,
        release,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

fn select_package_for<'a>(
    emulator: Ns2Emulator,
    release: &'a ReleaseInfo,
    os: &str,
    arch: &str,
) -> Option<&'a ReleaseAsset> {
    let prefix = format!("{}-", emulator.slug());
    package_suffixes(os, arch).iter().find_map(|suffix| {
        release
            .find_asset_by_name(&format!("{prefix}{suffix}"))
            .or_else(|| {
                // Some older builds include a commit SHA between the name and platform.
                release.assets.iter().find(|asset| {
                    asset
                        .name
                        .strip_prefix(&prefix)
                        .and_then(|name| name.strip_suffix(suffix))
                        .and_then(|name| name.strip_suffix('-'))
                        .is_some_and(|sha| {
                            (7..=40).contains(&sha.len())
                                && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
                        })
                })
            })
    })
}

fn releases_api(emulator: Ns2Emulator) -> String {
    format!(
        "https://api.github.com/repos/{}/releases",
        emulator.repository()
    )
}

pub(crate) async fn release_versions(emulator: Ns2Emulator) -> AppResult<Vec<String>> {
    let data = request_github_api(&releases_api(emulator)).await?;
    let entries = data.as_array().ok_or_else(|| {
        AppError::InvalidArgument(format!("无法读取 {} 发布列表", emulator.name()))
    })?;
    Ok(installable_versions(emulator, entries))
}

fn installable_versions(emulator: Ns2Emulator, entries: &[serde_json::Value]) -> Vec<String> {
    let mut releases: Vec<_> = entries
        .iter()
        .filter(|release| release["draft"].as_bool() != Some(true))
        .filter_map(ReleaseInfo::from_github_api)
        .filter(|release| {
            !release.tag_name.is_empty() && select_package(emulator, release).is_some()
        })
        .collect();
    // Daily/branch builds stay selectable, even when published after a tagged release.
    if let Some(index) = releases.iter().position(|release| !release.prerelease) {
        releases[..=index].rotate_right(1);
    }
    releases
        .into_iter()
        .map(|release| release.tag_name)
        .collect()
}

pub(crate) async fn get_release(emulator: Ns2Emulator, version: &str) -> AppResult<ReleaseInfo> {
    let url = format!(
        "{}/tags/{}",
        releases_api(emulator),
        urlencoding::encode(version)
    );
    let data = request_github_api(&url).await?;
    ReleaseInfo::from_github_api(&data)
        .filter(|release| {
            !version.is_empty()
                && release.tag_name == version
                && data["draft"].as_bool() != Some(true)
        })
        .ok_or_else(|| {
            AppError::InvalidArgument(format!("未找到 {} 版本 {}", emulator.name(), version))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn release(tag: &str, prerelease: bool, assets: &[&str]) -> serde_json::Value {
        json!({
            "tag_name": tag, "prerelease": prerelease,
            "assets": assets.iter().map(|name| json!({ "name": name, "browser_download_url": "https://github.com/example" })).collect::<Vec<_>>(),
        })
    }

    #[test]
    fn selects_matching_platform_and_prefers_pgo() {
        let emulator = Ns2Emulator::Eglantine;
        let release = ReleaseInfo::from_github_api(&release(
            "build-129",
            true,
            &[
                "eglantine-windows-x86_64.zip",
                "eglantine-a407703f6d29a5ab73328b4ededb12cf29b2758d-windows-x86_64-pgo.zip",
                "eglantine-linux-aarch64-pgo.tar.gz",
                "eglantine-macos-arm64.dmg",
            ],
        ))
        .unwrap();
        let selection = |os, arch| {
            select_package_for(emulator, &release, os, arch).map(|asset| asset.name.as_str())
        };
        assert!(selection("windows", "x86_64")
            .unwrap()
            .ends_with("-pgo.zip"));
        assert_eq!(
            selection("linux", "aarch64"),
            Some("eglantine-linux-aarch64-pgo.tar.gz")
        );
        assert_eq!(
            selection("macos", "aarch64"),
            Some("eglantine-macos-arm64.dmg")
        );
        assert_eq!(selection("windows", "aarch64"), None);
        assert_eq!(selection("macos", "x86_64"), None);
    }

    #[test]
    fn prefers_tagged_release_and_omits_tooling_artifacts() {
        let packages: Vec<_> = package_suffixes(std::env::consts::OS, std::env::consts::ARCH)
            .iter()
            .map(|suffix| format!("eglantine-{suffix}"))
            .collect();
        if packages.is_empty() {
            return;
        }
        let name = packages[0].as_str();
        let entries = [
            release("ffmpeg-mingw", false, &["ffmpeg.zip"]),
            release("daily-20261114", true, &[name]),
            release("v0.1.0-rc4", false, &[name]),
            release("v0.1.0-rc3", false, &[name]),
        ];
        assert_eq!(
            installable_versions(Ns2Emulator::Eglantine, &entries),
            ["v0.1.0-rc4", "daily-20261114", "v0.1.0-rc3"]
        );
    }
}
