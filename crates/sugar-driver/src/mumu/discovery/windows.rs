use std::path::{Path, PathBuf};

use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_SUBKEY_WOW6432KEY, RRF_SUBKEY_WOW6464KEY,
};

use crate::windows::{process_images, registry_location, signed_by};

pub(super) fn process_roots() -> Vec<PathBuf> {
    process_images(&[
        "MuMuNxMain.exe",
        "MuMuNxLauncher.exe",
        "MuMuNxDevice.exe",
        "NemuShell.exe",
    ])
    .iter()
    .filter_map(|image| super::process_root(image).map(Path::to_owned))
    .collect()
}

pub(super) fn is_netease_signed(tool: &Path) -> bool {
    signed_by(tool, "NetEase (Hangzhou) Network Co., Ltd")
}

pub(super) fn registry_roots() -> impl Iterator<Item = PathBuf> {
    [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER]
        .into_iter()
        .flat_map(|hive| {
            [RRF_SUBKEY_WOW6464KEY, RRF_SUBKEY_WOW6432KEY]
                .into_iter()
                .filter_map(move |view| {
                    registry_location(
                        hive,
                        view,
                        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\MuMuPlayer",
                        "InstallLocation",
                    )
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_registry_data_points_to_a_real_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("中文 安装目录");
        let tool = root.join("nx_main/mumu-cli.exe");
        std::fs::create_dir_all(tool.parent().unwrap()).unwrap();
        std::fs::write(&tool, b"test").unwrap();
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<_> = root.as_os_str().encode_wide().chain([0]).collect();
        let decoded = crate::windows::path_from_registry(&wide).unwrap();
        let installation = super::super::MuMuInstallation::discover_at(decoded).unwrap();
        assert_eq!(installation.root(), root.canonicalize().unwrap());
    }

    #[tokio::test]
    #[ignore = "requires the local MuMu GUI and installation"]
    async fn mumu_live_process_and_registry_match_the_actual_installation() {
        use super::super::{MuMuInstallation, MuMuSource};
        let root = PathBuf::from(std::env::var_os("SUGAR_TEST_MUMU_ROOT").unwrap())
            .canonicalize()
            .unwrap();
        assert!(
            registry_roots()
                .filter_map(|path| path.canonicalize().ok())
                .any(|path| path == root)
        );
        let found = MuMuInstallation::discover().unwrap();
        assert_eq!(found.root(), root);
        assert_eq!(found.source(), MuMuSource::Process);
        assert!(found.is_current());
        let instances = found
            .instances(std::time::Duration::from_secs(5))
            .await
            .unwrap();
        assert!(!instances.is_empty());
        println!(
            "live MuMu: {} listed, {} running",
            instances.len(),
            instances.iter().filter(|row| row.running).count()
        );
    }
}
