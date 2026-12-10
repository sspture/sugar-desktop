use std::{
    collections::BTreeMap,
    net::IpAddr,
    path::{Path, PathBuf},
    process::Output,
    time::Duration,
};

use serde::Deserialize;

use crate::{DriverError, DriverResult};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstanceInfo {
    pub id: u32,
    pub name: String,
    pub android_version: String,
    pub adb_host_ip: Option<IpAddr>,
    pub adb_port: Option<u16>,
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
}

impl MuMuInstallation {
    /// Look up the vendor's installation path through its registry entry, or use an explicit root.
    pub fn discover() -> DriverResult<Self> {
        #[cfg(windows)]
        {
            if let Some(root) = std::env::var_os("SUGAR_MUMU_HOME") {
                return Self::discover_at(root);
            }
            const KEYS: &[&str] = &[
                r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\MuMuPlayer",
                r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\MuMuPlayer",
            ];
            use std::os::windows::process::CommandExt;
            for key in KEYS {
                for view in ["/reg:64", "/reg:32"] {
                    let output = std::process::Command::new("reg.exe")
                        .args(["query", key, "/v", "InstallLocation", view])
                        .creation_flags(0x0800_0000)
                        .output();
                    if let Ok(result) = output
                        && result.status.success()
                        && let Some(root) =
                            registry_location(&String::from_utf8_lossy(&result.stdout))
                        && let Ok(installation) = Self::discover_at(root)
                    {
                        return Ok(installation);
                    }
                }
            }
            for variable in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
                if let Some(parent) = std::env::var_os(variable)
                    && let Ok(found) =
                        Self::discover_at(PathBuf::from(parent).join("Netease").join("MuMu"))
                {
                    return Ok(found);
                }
            }
        }
        Err(DriverError::BackendUnavailable("MuMu installation"))
    }

    pub fn discover_at(root: impl AsRef<Path>) -> DriverResult<Self> {
        let root = root
            .as_ref()
            .canonicalize()
            .map_err(|_| DriverError::BackendUnavailable("MuMu installation directory"))?;
        let cli = ["nx_main/mumu-cli.exe", "shell/mumu-cli.exe", "mumu-cli.exe"]
            .into_iter()
            .map(|path| root.join(path))
            .find(|path| path.is_file())
            .ok_or(DriverError::BackendUnavailable("mumu-cli.exe"))?;
        Ok(Self { root, cli })
    }

    pub fn root(&self) -> &Path {
        &self.root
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
fn registry_location(raw: &str) -> Option<&str> {
    raw.lines().find_map(|line| {
        let (_, value) = line.trim().split_once("REG_SZ")?;
        let value = value.trim();
        (!value.is_empty()).then_some(value)
    })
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
    fn registry_path_keeps_spaces() {
        assert_eq!(
            registry_location(
                "  InstallLocation    REG_SZ    D:\\Program Files\\Netease\\MuMu\r\n"
            ),
            Some(r"D:\Program Files\Netease\MuMu")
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
