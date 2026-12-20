use std::{
    collections::BTreeMap,
    net::IpAddr,
    path::{Path, PathBuf},
    process::Output,
    time::Duration,
};

use serde::Deserialize;

use crate::{DriverError, DriverResult};

#[cfg(windows)]
mod windows;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstanceInfo {
    pub id: u32,
    pub name: String,
    pub android_version: String,
    pub adb_host_ip: Option<IpAddr>,
    pub adb_port: Option<u16>,
    pub process_started: bool,
    pub running: bool,
    pub pid: Option<u32>,
}

impl InstanceInfo {
    pub fn adb_serial(&self) -> Option<String> {
        Some(std::net::SocketAddr::new(self.adb_host_ip?, self.adb_port?).to_string())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MuMuInstallation {
    root: PathBuf,
    cli: PathBuf,
    source: MuMuSource,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MuMuSource {
    Environment,
    Manual,
    Process,
    Registry,
    Default,
}

impl MuMuSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Environment => "环境变量",
            Self::Manual => "手动",
            Self::Process => "运行进程",
            Self::Registry => "注册表",
            Self::Default => "默认目录",
        }
    }
}

impl MuMuInstallation {
    fn default_roots() -> impl Iterator<Item = PathBuf> {
        ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(std::env::var_os)
            .flat_map(|parent| {
                let netease = PathBuf::from(parent).join("Netease");
                ["MuMu", "MuMu Player 12", "MuMuPlayer-12.0"].map(|folder| netease.join(folder))
            })
    }

    /// A manually supplied serial does not require a working instance manager.
    pub fn local_adb(manual: Option<&Path>) -> Option<PathBuf> {
        Self::discover_with_preference(manual)
            .ok()
            .and_then(|install| install.adb())
            .or_else(|| manual.and_then(Self::adb_at))
            .or_else(|| Self::default_roots().find_map(|root| Self::adb_at(&root)))
    }

    fn adb_at(root: &Path) -> Option<PathBuf> {
        ["nx_main/adb.exe", "shell/adb.exe"]
            .into_iter()
            .map(|path| root.join(path))
            .find(|path| path.is_file())
    }

    pub fn adb(&self) -> Option<PathBuf> {
        Self::adb_at(&self.root)
    }

    /// Look up the vendor's installation path through its registry entry, or use an explicit root.
    pub fn discover() -> DriverResult<Self> {
        Self::discover_with_preference(None)
    }

    pub fn discover_with_preference(manual: Option<&Path>) -> DriverResult<Self> {
        if let Some(root) = std::env::var_os("SUGAR_MUMU_HOME") {
            return Self::from_source(root, MuMuSource::Environment);
        }
        if let Some(root) = manual {
            return Self::discover_at(root);
        }
        #[cfg(windows)]
        {
            let mut missing_tool = false;
            for source in [
                MuMuSource::Process,
                MuMuSource::Registry,
                MuMuSource::Default,
            ] {
                let roots = match source {
                    MuMuSource::Process => windows::process_roots(),
                    MuMuSource::Registry => windows::registry_roots().collect(),
                    _ => Self::default_roots().collect(),
                };
                if let Some(install) =
                    choose_installation(source, roots, &mut missing_tool, |tool| {
                        source != MuMuSource::Process || windows::is_netease_signed(tool)
                    })?
                {
                    return Ok(install);
                }
            }
            if missing_tool {
                return Err(DriverError::BackendUnavailable("mumu-cli.exe"));
            }
        }
        Err(DriverError::BackendUnavailable("MuMu installation"))
    }

    pub fn discover_at(root: impl AsRef<Path>) -> DriverResult<Self> {
        Self::from_source(root, MuMuSource::Manual)
    }

    fn from_source(root: impl AsRef<Path>, source: MuMuSource) -> DriverResult<Self> {
        let mut root = root
            .as_ref()
            .canonicalize()
            .map_err(|_| DriverError::BackendUnavailable("MuMu installation directory"))?;
        if !root.is_dir() {
            return Err(DriverError::BackendUnavailable(
                "MuMu installation directory",
            ));
        }
        if root.file_name().is_some_and(|name| {
            name.eq_ignore_ascii_case("nx_main") || name.eq_ignore_ascii_case("shell")
        }) {
            root.pop();
        }
        let cli = [
            "nx_main/mumu-cli.exe",
            "shell/mumu-cli.exe",
            "mumu-cli.exe",
            "shell/MuMuManager.exe",
            "nx_main/MuMuManager.exe",
        ]
        .into_iter()
        .map(|path| root.join(path))
        .filter_map(|path| path.canonicalize().ok())
        .find(|path| path.starts_with(&root) && path.is_file())
        .ok_or(DriverError::BackendUnavailable("mumu-cli.exe"))?;
        Ok(Self { root, cli, source })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn source(&self) -> MuMuSource {
        self.source
    }

    pub fn manager_name(&self) -> &'static str {
        if self
            .cli
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("MuMuManager.exe"))
        {
            "MuMuManager.exe"
        } else {
            "mumu-cli.exe"
        }
    }

    pub fn is_current(&self) -> bool {
        Self::from_source(&self.root, self.source).is_ok_and(|current| current == *self)
            && self.trusted_manager()
    }

    fn trusted_manager(&self) -> bool {
        #[cfg(windows)]
        if self.source == MuMuSource::Process {
            return windows::is_netease_signed(&self.cli);
        }
        true
    }

    /// Vendor discovery queries the existing player list and never starts a VM.
    pub async fn instances(&self, timeout: Duration) -> DriverResult<Vec<InstanceInfo>> {
        let mut command = tokio::process::Command::new(&self.cli);
        command
            .args(["info", "--vmindex", "all"])
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let output = tokio::time::timeout(timeout, command.output())
            .await
            .map_err(|_| DriverError::DeadlineExceeded)?
            .map_err(|_| DriverError::BackendUnavailable("MuMu manager command"))?;
        parse_output(output)
    }

    #[cfg(windows)]
    pub(super) fn library(&self, android_version: &str) -> DriverResult<PathBuf> {
        let mut known = Vec::with_capacity(3);
        if !android_version.is_empty()
            && android_version
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b'.')
            && android_version
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_digit)
            && android_version
                .as_bytes()
                .last()
                .is_some_and(u8::is_ascii_digit)
        {
            known.push(
                self.root
                    .join("nx_device")
                    .join(android_version)
                    .join("shell/sdk/external_renderer_ipc.dll"),
            );
        }
        known.push(self.root.join("shell/sdk/external_renderer_ipc.dll"));
        known.push(self.root.join("nx_main/sdk/external_renderer_ipc.dll"));
        known
            .into_iter()
            .find(|path| path.is_file())
            .ok_or(DriverError::BackendUnavailable("external_renderer_ipc.dll"))
    }
}

#[cfg(any(windows, test))]
fn choose_installation(
    source: MuMuSource,
    roots: Vec<PathBuf>,
    missing_tool: &mut bool,
    trusted: impl Fn(&Path) -> bool,
) -> DriverResult<Option<MuMuInstallation>> {
    let mut seen = std::collections::BTreeSet::new();
    let mut selected = None;
    for root in roots {
        let install = match MuMuInstallation::from_source(root, source) {
            Ok(install) => install,
            Err(DriverError::BackendUnavailable("mumu-cli.exe")) => {
                *missing_tool = true;
                continue;
            }
            Err(_) => continue,
        };
        if seen.insert(install.root.clone()) && trusted(&install.cli) {
            if selected.is_some() {
                return Err(DriverError::BackendUnavailable(
                    "multiple MuMu installations",
                ));
            }
            selected = Some(install);
        }
    }
    Ok(selected)
}

#[cfg(any(windows, test))]
fn process_root(image: &Path) -> Option<&Path> {
    let name = image.file_name()?;
    let parent = image.parent()?;
    let folder = parent.file_name()?;
    if folder.eq_ignore_ascii_case("nx_main")
        && ["MuMuNxMain.exe", "MuMuNxLauncher.exe"]
            .iter()
            .any(|candidate| name.eq_ignore_ascii_case(candidate))
        || folder.eq_ignore_ascii_case("shell") && name.eq_ignore_ascii_case("NemuShell.exe")
    {
        return parent.parent();
    }
    if folder.eq_ignore_ascii_case("shell") && name.eq_ignore_ascii_case("MuMuNxDevice.exe") {
        let version = parent.parent()?;
        let engines = version.parent()?;
        if engines.file_name()?.eq_ignore_ascii_case("nx_device") {
            return engines.parent();
        }
    }
    None
}

#[derive(Deserialize)]
struct VendorInstance {
    index: String,
    name: String,
    #[serde(default)]
    android_version: String,
    adb_host_ip: Option<IpAddr>,
    adb_port: Option<u16>,
    #[serde(default)]
    is_process_started: bool,
    #[serde(default)]
    is_android_started: bool,
    pid: Option<u32>,
}

fn parse_output(output: Output) -> DriverResult<Vec<InstanceInfo>> {
    if !output.status.success() {
        return Err(DriverError::Transport("MuMu instance query failed"));
    }
    parse_instances(&output.stdout)
}

fn parse_instances(bytes: &[u8]) -> DriverResult<Vec<InstanceInfo>> {
    let rows: BTreeMap<String, VendorInstance> = serde_json::from_slice(bytes)
        .map_err(|_| DriverError::Transport("invalid MuMu instance JSON"))?;
    let mut instances = rows
        .into_iter()
        .map(|(key, row)| {
            let id = row
                .index
                .parse::<u32>()
                .map_err(|_| DriverError::Transport("invalid MuMu instance ID"))?;
            if key.parse::<u32>().ok() != Some(id) {
                return Err(DriverError::Transport("mismatched MuMu instance ID"));
            }
            Ok(InstanceInfo {
                id,
                name: row.name,
                android_version: row.android_version,
                adb_host_ip: row.adb_host_ip,
                adb_port: row.adb_port.filter(|p| *p != 0),
                process_started: row.is_process_started,
                running: row.is_process_started && row.is_android_started,
                pid: row.pid,
            })
        })
        .collect::<DriverResult<Vec<_>>>()?;
    instances.sort_by_key(|row| row.id);
    if instances.windows(2).any(|pair| pair[0].id == pair[1].id) {
        return Err(DriverError::Transport("duplicate MuMu instance ID"));
    }
    Ok(instances)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_adb_uses_the_saved_unicode_installation() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("自定义 模拟器位置");
        let tools = root.join("nx_main");
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::write(tools.join("mumu-cli.exe"), []).unwrap();
        let adb = tools.join("adb.exe");
        std::fs::write(&adb, []).unwrap();
        assert_eq!(
            MuMuInstallation::local_adb(Some(&root))
                .unwrap()
                .canonicalize()
                .unwrap(),
            adb.canonicalize().unwrap()
        );
    }

    #[test]
    fn installation_checks_unicode_paths_and_both_tool_layouts() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("模拟器 路径");
        for (directory, manager) in [("nx_main", "mumu-cli.exe"), ("shell", "MuMuManager.exe")] {
            let child = root.join(directory);
            std::fs::create_dir_all(&child).unwrap();
            let manager = child.join(manager);
            std::fs::write(&manager, b"test").unwrap();
            let install = MuMuInstallation::discover_at(&child).unwrap();
            assert_eq!(install.root(), root.canonicalize().unwrap());
            assert_eq!(install.cli, manager.canonicalize().unwrap());
            std::fs::remove_file(manager).unwrap();
        }
        assert!(MuMuInstallation::discover_at(root).is_err());
    }

    #[test]
    fn running_process_must_use_a_supported_image_and_layout() {
        let root = Path::new("安装盘/MuMu 游戏");
        for image in [
            "nx_main/MuMuNxMain.exe",
            "nx_main/MuMuNxLauncher.exe",
            "nx_device/12.0/shell/MuMuNxDevice.exe",
            "shell/NemuShell.exe",
        ] {
            assert_eq!(process_root(&root.join(image)), Some(root));
        }
        for image in [
            "nx_main/MuMuNxService.exe",
            "nx_main/MuMuRemoteService.exe",
            "nx_main/MuMuNxUpdater.exe",
            "download/MuMuNxMain.exe",
            "temporary/12.0/shell/MuMuNxDevice.exe",
        ] {
            assert_eq!(process_root(&root.join(image)), None);
        }
    }

    #[test]
    fn duplicate_roots_are_checked_once_and_multiple_valid_roots_are_ambiguous() {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("版本 A");
        let b = temp.path().join("版本 B");
        for root in [&a, &b] {
            std::fs::create_dir_all(root.join("nx_main")).unwrap();
            std::fs::write(root.join("nx_main/mumu-cli.exe"), []).unwrap();
        }
        let stale = temp.path().join("已卸载");
        let calls = std::cell::Cell::new(0);
        let verify = |_: &Path| {
            calls.set(calls.get() + 1);
            true
        };
        let mut missing_tool = false;
        let install = choose_installation(
            MuMuSource::Process,
            vec![stale, a.clone(), a.join("nx_main")],
            &mut missing_tool,
            verify,
        )
        .unwrap()
        .unwrap();
        assert_eq!(install.root(), a.canonicalize().unwrap());
        assert_eq!(calls.get(), 1);
        assert!(
            choose_installation(MuMuSource::Process, vec![a, b], &mut missing_tool, verify)
                .is_err()
        );
    }

    #[test]
    fn parses_running_and_stopped_without_guessing_a_port() {
        let info = parse_instances(
            br#"{
            "1":{"index":"1","name":"main","android_version":"12.0",
              "adb_host_ip":"127.0.0.1","adb_port":16416,"is_android_started":true,
              "is_process_started":true,"pid":42},
            "0":{"index":"0","name":"second","is_process_started":true}
        }"#,
        )
        .unwrap();
        assert_eq!(
            (info[0].id, info[0].running, info[0].adb_serial()),
            (0, false, None)
        );
        assert_eq!(info[1].adb_serial().as_deref(), Some("127.0.0.1:16416"));
        assert!(info[1].running);
        assert!(parse_instances(br#"{"3":{"index":"2","name":"bad"}}"#).is_err());
    }
}
