use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::Duration,
};

use crate::{AdbDriver, DriverAccess, adb::read_stdout};
use crate::{DriverError, DriverResult};

#[cfg(windows)]
const DEVICE_CHANGED: DriverError = DriverError::BackendUnavailable("LDPlayer connection changed");
#[cfg(any(windows, test))]
const DEVICE_CONFLICT: DriverError =
    DriverError::BackendUnavailable("LDPlayer ADB ownership conflict");
#[cfg(any(windows, test))]
const ADB_OFFLINE: DriverError = DriverError::BackendUnavailable("LDPlayer ADB offline");
#[cfg(any(windows, test))]
const ADB_SERVER: DriverError = DriverError::BackendUnavailable("LDPlayer local ADB server");
const ADB_PORT: u16 = 5037;

/// One running Windows instance and one already registered ADB transport.
#[derive(Clone)]
pub struct LdAdbBinding {
    adb: PathBuf,
    serial: String,
    transport: u64,
    #[cfg(windows)]
    processes: std::sync::Arc<[std::os::windows::io::OwnedHandle]>,
}

impl LdAdbBinding {
    pub fn driver(&self, access: DriverAccess) -> DriverResult<AdbDriver> {
        let driver = match access {
            DriverAccess::ReadOnly => AdbDriver::read_only(&self.adb, &self.serial),
            DriverAccess::InputEnabled => AdbDriver::new(&self.adb, &self.serial),
        }?;
        Ok(driver.with_ld_binding(self.clone()))
    }

    pub(crate) fn command(&self) -> DriverResult<tokio::process::Command> {
        #[cfg(windows)]
        if !self.processes.iter().all(crate::windows::process_alive) {
            return Err(DEVICE_CHANGED);
        }
        let mut command = tokio::process::Command::new(&self.adb);
        // The transport ID cannot migrate to another serial within this ADB daemon.
        command.args([
            "-H",
            "127.0.0.1",
            "-P",
            &ADB_PORT.to_string(),
            "-t",
            &self.transport.to_string(),
        ]);
        command.kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        Ok(command)
    }

    pub async fn recovery_shell(&self, arguments: &[&str]) -> DriverResult<String> {
        let mut command = self.command()?;
        command.args(["shell", "-T"]).args(arguments);
        let output = read_stdout(command, 4 * 1024 * 1024).await?;
        Ok(String::from_utf8_lossy(&output).into_owned())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LdInstallation {
    root: PathBuf,
    managers: Vec<PathBuf>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LdInstance {
    pub id: u32,
    pub name: String,
    pub running: bool,
    pub pid: Option<u32>,
    pub backend_pid: Option<u32>,
    pub size: Option<[u32; 2]>,
    pub dpi: Option<u32>,
}

impl LdInstallation {
    pub fn discover(manual: Option<&Path>) -> DriverResult<Self> {
        if let Some(root) = manual {
            return Self::at(root);
        }
        #[cfg(windows)]
        {
            let mut missing_manager = false;
            for (roots, from_process) in [
                (running_roots(), true),
                (registry_roots().collect(), false),
                (default_roots().collect(), false),
            ] {
                if let Some(install) = Self::choose(roots, &mut missing_manager, |manager| {
                    !from_process || crate::windows::signed_by(manager, "JUST OKAY LIMITED")
                })? {
                    return Ok(install);
                }
            }
            if missing_manager {
                return Err(DriverError::BackendUnavailable("LDPlayer manager"));
            }
        }
        Err(DriverError::BackendUnavailable("LDPlayer installation"))
    }

    fn at(root: &Path) -> DriverResult<Self> {
        if !root.is_absolute() {
            return Err(DriverError::BackendUnavailable(
                "LDPlayer installation directory",
            ));
        }
        let root = root
            .canonicalize()
            .ok()
            .filter(|path| path.is_dir())
            .ok_or(DriverError::BackendUnavailable(
                "LDPlayer installation directory",
            ))?;
        if owned_file(&root, "dnplayer.exe").is_none() {
            return Err(DriverError::BackendUnavailable(
                "LDPlayer installation directory",
            ));
        }
        let managers: Vec<_> = ["ldconsole.exe", "dnconsole.exe"]
            .into_iter()
            .filter_map(|name| owned_file(&root, name))
            .collect();
        if managers.is_empty() {
            return Err(DriverError::BackendUnavailable("LDPlayer manager"));
        }
        Ok(Self { root, managers })
    }

    #[cfg(any(windows, test))]
    fn choose(
        roots: Vec<PathBuf>,
        missing_manager: &mut bool,
        trusted: impl Fn(&Path) -> bool,
    ) -> DriverResult<Option<Self>> {
        let mut selected = None;
        let mut seen = BTreeSet::new();
        for root in roots {
            let mut install = match Self::at(&root) {
                Ok(install) => install,
                Err(DriverError::BackendUnavailable("LDPlayer manager")) => {
                    *missing_manager = true;
                    continue;
                }
                Err(_) => continue,
            };
            if !seen.insert(install.root.clone()) {
                continue;
            }
            install.managers.retain(|path| trusted(path));
            if install.managers.is_empty() {
                continue;
            }
            if selected.replace(install).is_some() {
                return Err(DriverError::BackendUnavailable(
                    "multiple LDPlayer installations",
                ));
            }
        }
        Ok(selected)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn adb(&self) -> Option<PathBuf> {
        owned_file(&self.root, "adb.exe")
    }

    pub async fn bind_adb(
        &self,
        instance: &LdInstance,
        configured_adb: &Path,
        access: DriverAccess,
        timeout: Duration,
    ) -> DriverResult<LdAdbBinding> {
        #[cfg(windows)]
        {
            tokio::time::timeout(
                timeout,
                self.bind_windows(instance, configured_adb, access, timeout),
            )
            .await
            .map_err(|_| DriverError::DeadlineExceeded)?
        }
        #[cfg(not(windows))]
        {
            let _ = (instance, configured_adb, access, timeout);
            Err(DriverError::BackendUnavailable("LDPlayer requires Windows"))
        }
    }

    #[cfg(windows)]
    async fn bind_windows(
        &self,
        instance: &LdInstance,
        configured_adb: &Path,
        access: DriverAccess,
        timeout: Duration,
    ) -> DriverResult<LdAdbBinding> {
        use crate::windows::{ipv4_tcp_table, process_image, watch_process};
        use windows_sys::Win32::NetworkManagement::IpHelper::MIB_TCP_STATE_ESTAB;

        let pid = instance
            .pid
            .filter(|_| instance.running)
            .ok_or(ADB_OFFLINE)?;
        let player = watch_process(pid).ok_or(DEVICE_CHANGED)?;
        let executable = owned_file(&self.root, "dnplayer.exe").ok_or(DEVICE_CHANGED)?;
        if process_image(pid)
            .and_then(|path| path.canonicalize().ok())
            .as_ref()
            != Some(&executable)
        {
            return Err(DEVICE_CONFLICT);
        }
        // An install can be chosen explicitly even while another install is open.
        let others: BTreeSet<_> = running_roots()
            .into_iter()
            .filter_map(|path| path.canonicalize().ok())
            .filter(|path| path != &self.root)
            .collect();
        for root in others {
            let other = Self::choose(vec![root], &mut false, |manager| {
                crate::windows::signed_by(manager, "JUST OKAY LIMITED")
            })?
            .ok_or(DEVICE_CONFLICT)?;
            if other
                .instances(timeout)
                .await?
                .iter()
                .any(|row| row.id == instance.id && row.pid.is_some())
            {
                return Err(DEVICE_CONFLICT);
            }
        }

        let port = adb_port(instance.id).ok_or(DEVICE_CONFLICT)?;
        let sockets = ipv4_tcp_table().ok_or(DEVICE_CONFLICT)?;
        let listener = listen_owner(&sockets, port)?.ok_or(ADB_OFFLINE)?;
        if listener != pid && Some(listener) != instance.backend_pid {
            // LD14's per-instance port is forwarded by VirtualBox NAT, a sibling
            // of the backend reported by list2. An unrelated listener is unsafe.
            let backend = instance
                .backend_pid
                .and_then(process_image)
                .ok_or(DEVICE_CONFLICT)?;
            let nat = process_image(listener).ok_or(DEVICE_CONFLICT)?;
            if nat.parent() != backend.parent()
                || !nat
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case("VBoxNetNAT.exe"))
            {
                return Err(DEVICE_CONFLICT);
            }
        }
        let forwarder = watch_process(listener).ok_or(DEVICE_CHANGED)?;
        let adb = configured_adb_path(configured_adb)
            .or_else(|| self.adb())
            .or_else(|| path_adb("adb.exe"))
            .ok_or(DriverError::BackendUnavailable("LDPlayer adb.exe"))?;

        let mut version = tokio::process::Command::new(&adb);
        version.arg("version").creation_flags(0x0800_0000);
        let version = read_stdout(version, 4096).await?;
        let client_version = std::str::from_utf8(&version)
            .ok()
            .and_then(|text| text.lines().next())
            .and_then(|line| {
                line.trim()
                    .strip_prefix("Android Debug Bridge version 1.0.")
            })
            .and_then(|number| number.parse::<u32>().ok())
            .ok_or(ADB_SERVER)?;
        let instance_is_current = || {
            if !crate::windows::process_alive(&player) || !crate::windows::process_alive(&forwarder)
            {
                return Err(DEVICE_CHANGED);
            }
            let sockets = ipv4_tcp_table().ok_or(DEVICE_CONFLICT)?;
            if listen_owner(&sockets, port)? != Some(listener) {
                return Err(DEVICE_CHANGED);
            }
            Ok(())
        };
        instance_is_current()?;
        let server = local_server(&adb, access, instance_is_current).await?;
        let daemon = watch_process(server).ok_or(ADB_SERVER)?;
        let version = adb_host("host:version").await?;
        if std::str::from_utf8(&version)
            .ok()
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            != Some(client_version)
        {
            // Some adb clients kill a daemon with an incompatible version.
            return Err(DriverError::BackendUnavailable(
                "LDPlayer incompatible ADB server",
            ));
        }
        let (serial, transport) = registered_transport(port, access, adb_host, || {
            if !crate::windows::process_alive(&daemon) {
                return Err(DEVICE_CHANGED);
            }
            instance_is_current()
        })
        .await?;
        let sockets = ipv4_tcp_table().ok_or(DEVICE_CONFLICT)?;
        let established =
            |row: &windows_sys::Win32::NetworkManagement::IpHelper::MIB_TCPROW_OWNER_PID| {
                row.dwState == MIB_TCP_STATE_ESTAB as u32
            };
        let linked = sockets
            .iter()
            .filter(|row| {
                established(row)
                    && row.dwOwningPid == server
                    && is_loopback(row.dwRemoteAddr)
                    && tcp_port(row.dwRemotePort) == port
            })
            .any(|client| {
                sockets.iter().any(|peer| {
                    established(peer)
                        && peer.dwOwningPid == listener
                        && peer.dwLocalAddr == client.dwRemoteAddr
                        && peer.dwLocalPort == client.dwRemotePort
                        && peer.dwRemoteAddr == client.dwLocalAddr
                        && peer.dwRemotePort == client.dwLocalPort
                })
            });
        if !linked
            || listen_owner(&sockets, port)? != Some(listener)
            || listen_owner(&sockets, ADB_PORT)? != Some(server)
        {
            return Err(DEVICE_CONFLICT);
        }
        let binding = LdAdbBinding {
            adb,
            serial,
            transport,
            processes: [player, forwarder, daemon].into(),
        };
        binding
            .driver(DriverAccess::ReadOnly)?
            .verify_device()
            .await?;
        Ok(binding)
    }

    pub async fn instances(&self, timeout: Duration) -> DriverResult<Vec<LdInstance>> {
        tokio::time::timeout(timeout, async {
            let mut last_error = DriverError::Transport("LDPlayer instance query failed");
            for manager in &self.managers {
                let mut command = tokio::process::Command::new(manager);
                command
                    .arg("list2")
                    .current_dir(&self.root)
                    .kill_on_drop(true);
                #[cfg(windows)]
                command.creation_flags(0x0800_0000);
                if let Ok(output) = command.output().await
                    && output.status.success()
                {
                    match parse_output(&output.stdout) {
                        Ok(instances) => return Ok(instances),
                        Err(error) => last_error = error,
                    }
                }
            }
            Err(last_error)
        })
        .await
        .map_err(|_| DriverError::DeadlineExceeded)?
    }
}

#[cfg(windows)]
async fn local_server(
    adb: &Path,
    access: DriverAccess,
    instance_is_current: impl Fn() -> DriverResult<()>,
) -> DriverResult<u32> {
    use crate::windows::ipv4_tcp_table;

    let owner = || listen_owner(&ipv4_tcp_table().ok_or(DEVICE_CONFLICT)?, ADB_PORT);
    if let Some(pid) = owner()? {
        return Ok(pid);
    }
    if access == DriverAccess::ReadOnly {
        return Err(ADB_SERVER);
    }
    instance_is_current()?;
    if let Some(pid) = owner()? {
        return Ok(pid);
    }
    // A direct bind fails when another service wins the port. The adb client
    // command "start-server" can kill a daemon when its version differs.
    let mut child = tokio::process::Command::new(adb)
        .args(["-L", "tcp:localhost:5037", "server", "nodaemon"])
        .creation_flags(0x0800_0000)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|_| ADB_SERVER)?;
    loop {
        instance_is_current()?;
        if let Some(pid) = owner()? {
            return Ok(pid);
        }
        if child.try_wait().map_err(|_| ADB_SERVER)?.is_some() {
            return Err(ADB_SERVER);
        }
        tokio::time::sleep(CONNECT_RECHECK).await;
    }
}

#[cfg(any(windows, test))]
const CONNECT_RECHECK: Duration = Duration::from_millis(75);

#[cfg(any(windows, test))]
async fn registered_transport(
    port: u16,
    access: DriverAccess,
    mut query: impl AsyncFnMut(&str) -> DriverResult<Vec<u8>>,
    instance_is_current: impl Fn() -> DriverResult<()>,
) -> DriverResult<(String, u64)> {
    if let Some(device) = select_transport(&query("host:devices-l").await?, port)? {
        return Ok(device);
    }
    if access == DriverAccess::ReadOnly {
        return Err(ADB_OFFLINE);
    }
    instance_is_current()?;
    let _ = query(&format!("host:connect:127.0.0.1:{port}")).await?;
    // The caller's connection deadline bounds both this recheck and cold start.
    loop {
        instance_is_current()?;
        if let Some(device) = select_transport(&query("host:devices-l").await?, port)? {
            return Ok(device);
        }
        tokio::time::sleep(CONNECT_RECHECK).await;
    }
}

#[cfg(any(windows, test))]
fn adb_port(id: u32) -> Option<u16> {
    u16::try_from(5555_u32.checked_add(id.checked_mul(2)?)?).ok()
}

#[cfg(any(windows, test))]
fn select_transport(bytes: &[u8], port: u16) -> DriverResult<Option<(String, u64)>> {
    let text = std::str::from_utf8(bytes).map_err(|_| ADB_SERVER)?;
    for serial in [
        format!("emulator-{}", port - 1),
        format!("127.0.0.1:{port}"),
    ] {
        let mut matching = text.lines().filter_map(|row| {
            let mut fields = row.split_ascii_whitespace();
            (fields.next()? == serial).then_some(fields)
        });
        let Some(mut fields) = matching.next() else {
            continue;
        };
        if matching.next().is_some() {
            return Err(DEVICE_CONFLICT);
        }
        if fields.next() == Some("device") {
            let transport = fields
                .find_map(|item| item.strip_prefix("transport_id:"))
                .and_then(|id| id.parse::<u64>().ok())
                .filter(|id| *id != 0)
                .ok_or(DEVICE_CONFLICT)?;
            return Ok(Some((serial, transport)));
        }
    }
    Ok(None)
}

#[cfg(windows)]
fn path_adb(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find_map(|path| path.canonicalize().ok().filter(|path| path.is_file()))
}

#[cfg(windows)]
fn configured_adb_path(path: &Path) -> Option<PathBuf> {
    if path.is_absolute() {
        return path.canonicalize().ok().filter(|path| path.is_file());
    }
    if path.components().count() == 1 && path != Path::new("adb") {
        return path_adb(path.to_str()?);
    }
    None
}

#[cfg(windows)]
async fn adb_host(service: &str) -> DriverResult<Vec<u8>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let command = format!("{:04x}{service}", service.len());
    let query = async {
        let mut stream =
            tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, ADB_PORT)).await?;
        stream.write_all(command.as_bytes()).await?;
        let mut status = [0; 4];
        stream.read_exact(&mut status).await?;
        if &status != b"OKAY" {
            return Err(std::io::Error::other("ADB rejected host query"));
        }
        let mut len = [0; 4];
        stream.read_exact(&mut len).await?;
        let len = std::str::from_utf8(&len)
            .ok()
            .and_then(|hex| usize::from_str_radix(hex, 16).ok())
            .ok_or_else(|| std::io::Error::other("invalid ADB response length"))?;
        let mut output = vec![0; len];
        stream.read_exact(&mut output).await?;
        Ok(output)
    };
    query.await.map_err(|_| ADB_SERVER)
}

#[cfg(windows)]
fn tcp_port(value: u32) -> u16 {
    u16::from_be(value as u16)
}

#[cfg(windows)]
fn is_loopback(value: u32) -> bool {
    std::net::Ipv4Addr::from(value.to_ne_bytes()).is_loopback()
}

#[cfg(windows)]
fn listen_owner(
    rows: &[windows_sys::Win32::NetworkManagement::IpHelper::MIB_TCPROW_OWNER_PID],
    port: u16,
) -> DriverResult<Option<u32>> {
    use windows_sys::Win32::NetworkManagement::IpHelper::MIB_TCP_STATE_LISTEN;
    let owners: BTreeSet<_> = rows
        .iter()
        .filter(|row| {
            row.dwState == MIB_TCP_STATE_LISTEN as u32
                && tcp_port(row.dwLocalPort) == port
                && (row.dwLocalAddr == 0 || is_loopback(row.dwLocalAddr))
        })
        .map(|row| row.dwOwningPid)
        .collect();
    if owners.len() > 1 {
        return Err(DEVICE_CONFLICT);
    }
    Ok(owners.first().copied())
}

fn owned_file(root: &Path, name: &str) -> Option<PathBuf> {
    root.join(name)
        .canonicalize()
        .ok()
        .filter(|path| path.starts_with(root) && path.is_file())
}

#[cfg(windows)]
fn running_roots() -> Vec<PathBuf> {
    crate::windows::process_images(&["dnplayer.exe"])
        .iter()
        .filter_map(|path| path.parent().map(Path::to_owned))
        .collect()
}

#[cfg(windows)]
fn registry_roots() -> impl Iterator<Item = PathBuf> {
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_SUBKEY_WOW6432KEY, RRF_SUBKEY_WOW6464KEY,
    };
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .flat_map(|hive| {
            [RRF_SUBKEY_WOW6464KEY, RRF_SUBKEY_WOW6432KEY]
                .into_iter()
                .flat_map(move |view| {
                    [
                        r"SOFTWARE\leidian\LDPlayer14",
                        r"SOFTWARE\leidian\LDPlayer9",
                    ]
                    .into_iter()
                    .filter_map(move |key| {
                        crate::windows::registry_location(hive, view, key, "InstallDir")
                    })
                })
        })
}

#[cfg(windows)]
fn default_roots() -> impl Iterator<Item = PathBuf> {
    ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(std::env::var_os)
        .flat_map(|root| {
            let root = PathBuf::from(root);
            [
                "leidian/LDPlayer14",
                "leidian/LDPlayer9",
                "LDPlayer14",
                "LDPlayer9",
            ]
            .map(|name| root.join(name))
        })
}

fn parse_output(bytes: &[u8]) -> DriverResult<Vec<LdInstance>> {
    let malformed = DriverError::Transport("invalid LDPlayer instance list");
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => std::borrow::Cow::Borrowed(text),
        #[cfg(windows)]
        Err(_) => std::borrow::Cow::Owned(decode_gbk(bytes).ok_or_else(|| malformed.clone())?),
        #[cfg(not(windows))]
        Err(_) => return Err(malformed),
    };
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    for line in text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        let instance = parse_row(line).ok_or_else(|| malformed.clone())?;
        if !seen.insert(instance.id) {
            return Err(malformed);
        }
        result.push(instance);
    }
    result.sort_by_key(|instance| instance.id);
    Ok(result)
}

fn parse_row(line: &str) -> Option<LdInstance> {
    let (id, rest) = line.split_once(',')?;
    let id = id.parse().ok()?;
    // list2 has two handles, state and two PIDs. Versions may omit width, height or DPI.
    // Split from the right so a comma in the instance name stays part of the name.
    for tail in (5..=8).rev() {
        let mut split = rest.rsplitn(tail + 1, ',');
        let mut fields: Vec<_> = split.by_ref().take(tail).collect();
        let Some(name) = split.next().filter(|name| !name.is_empty()) else {
            continue;
        };
        fields.reverse();
        let Ok(numbers) = fields
            .iter()
            .map(|field| field.trim().parse::<i64>())
            .collect::<Result<Vec<_>, _>>()
        else {
            continue;
        };
        let [top, bound, state, pid, backend, dimensions @ ..] = numbers.as_slice() else {
            continue;
        };
        if *top < 0
            || *bound < 0
            || !matches!(state, 0 | 1)
            || !(-1..=i64::from(u32::MAX)).contains(pid)
            || !(-1..=i64::from(u32::MAX)).contains(backend)
            || (*state == 1 && *pid <= 0)
            || dimensions
                .iter()
                .any(|value| !(0..=i64::from(u32::MAX)).contains(value))
        {
            continue;
        }
        let positive = |value| u32::try_from(value).ok().filter(|value| *value != 0);
        let size = match dimensions {
            [width, height, ..] => positive(*width).zip(positive(*height)).map(|(w, h)| [w, h]),
            _ => None,
        };
        return Some(LdInstance {
            id,
            name: name.to_owned(),
            running: *state == 1,
            pid: positive(*pid),
            backend_pid: positive(*backend),
            size,
            dpi: dimensions.get(2).and_then(|dpi| positive(*dpi)),
        });
    }
    None
}

#[cfg(windows)]
fn decode_gbk(bytes: &[u8]) -> Option<String> {
    use windows_sys::Win32::Globalization::{MB_ERR_INVALID_CHARS, MultiByteToWideChar};
    let size = i32::try_from(bytes.len()).ok()?;
    let needed = unsafe {
        MultiByteToWideChar(
            936,
            MB_ERR_INVALID_CHARS,
            bytes.as_ptr(),
            size,
            std::ptr::null_mut(),
            0,
        )
    };
    if needed <= 0 {
        return None;
    }
    let mut wide = vec![0; needed as usize];
    let written = unsafe {
        MultiByteToWideChar(
            936,
            MB_ERR_INVALID_CHARS,
            bytes.as_ptr(),
            size,
            wide.as_mut_ptr(),
            needed,
        )
    };
    (written == needed)
        .then(|| String::from_utf16(&wide).ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn online_and_read_only_connections_do_not_trigger_tcp_connect() {
        for (access, online) in [
            (DriverAccess::InputEnabled, true),
            (DriverAccess::ReadOnly, false),
        ] {
            let selected = registered_transport(
                5555,
                access,
                async |service: &str| {
                    assert_eq!(service, "host:devices-l");
                    Ok(if online {
                        b"emulator-5554 device transport_id:7".to_vec()
                    } else {
                        Vec::new()
                    })
                },
                || panic!("online and read-only paths need no fallback"),
            )
            .await;
            if online {
                assert_eq!(selected.unwrap(), ("emulator-5554".into(), 7));
            } else {
                assert_eq!(selected, Err(ADB_OFFLINE));
            }
        }
    }

    #[tokio::test]
    async fn tcp_connect_is_sent_once_and_waits_for_the_selected_device() {
        for outcome in ["online", "stays offline", "instance closed"] {
            use std::cell::Cell;
            let reads = Cell::new(0);
            let requests = Cell::new(0);
            let result = tokio::time::timeout(
                Duration::from_millis(450),
                registered_transport(
                    5555,
                    DriverAccess::InputEnabled,
                    async |service: &str| {
                        if service == "host:connect:127.0.0.1:5555" {
                            requests.set(requests.get() + 1);
                            return Ok(Vec::new());
                        }
                        assert_eq!(service, "host:devices-l");
                        reads.set(reads.get() + 1);
                        let state = if reads.get() == 4 && outcome == "online" {
                            "device"
                        } else { "offline" };
                        Ok(format!("127.0.0.1:5555 {state} transport_id:8\nemulator-5556 device transport_id:9").into_bytes())
                    },
                    || {
                        if outcome == "instance closed" && reads.get() >= 2 {
                            Err(DriverError::EndOfReplay)
                        } else { Ok(()) }
                    }
                )
            ).await;
            assert_eq!(requests.get(), 1);
            match outcome {
                "online" => assert_eq!(result.unwrap().unwrap(), ("127.0.0.1:5555".into(), 8)),
                "instance closed" => assert_eq!(result.unwrap(), Err(DriverError::EndOfReplay)),
                _ => assert!(result.is_err()),
            }
        }
    }

    #[test]
    fn adb_binding_matches_only_the_selected_index_and_online_transport() {
        assert_eq!(adb_port(0), Some(5555));
        assert_eq!(adb_port(8), Some(5571));
        assert_eq!(adb_port(u32::MAX), None);
        let devices = b"emulator-5554 device transport_id:2\n127.0.0.1:5557 device transport_id:5\nemulator-5556 device transport_id:4\n192.168.1.3:5559 device transport_id:8";
        assert_eq!(
            select_transport(devices, 5557).unwrap(),
            Some(("emulator-5556".into(), 4))
        );
        assert_eq!(select_transport(devices, 5559).unwrap(), None);
        let offline = b"emulator-5556 offline transport_id:3\n127.0.0.1:5557 device transport_id:5";
        assert_eq!(
            select_transport(offline, 5557).unwrap(),
            Some(("127.0.0.1:5557".into(), 5))
        );
        assert!(select_transport(b"emulator-5556 device", 5557).is_err());
        assert!(
            select_transport(
                b"emulator-5556 device transport_id:3\nemulator-5556 device transport_id:4",
                5557
            )
            .is_err()
        );
    }

    #[test]
    fn list2_preserves_commas_nonconsecutive_ids_and_legacy_rows() {
        let rows = parse_output(
            "9,旧实例,0,0,0,-1,-1\r\n2,雷电,刷档,123,456,1,12,34,720,1280,320\r\n".as_bytes(),
        )
        .unwrap();
        assert_eq!((rows[0].id, rows[0].name.as_str()), (2, "雷电,刷档"));
        assert_eq!((rows[0].pid, rows[0].backend_pid), (Some(12), Some(34)));
        assert_eq!((rows[0].size, rows[0].dpi), (Some([720, 1280]), Some(320)));
        assert!(rows[0].running);
        assert_eq!(rows[1].id, 9);
        assert!(!rows[1].running);
        assert_eq!(rows[1].size, None);
        assert!(parse_output(b" \r\n").unwrap().is_empty());
        assert!(parse_output(b"manager unavailable\r\n").is_err());
        assert!(parse_output(b"1,A,0,0,0,-1,-1\n1,B,0,0,0,-1,-1").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn list2_decodes_gbk() {
        let rows = parse_output(
            b"0,\xc0\xd7\xb5\xe7\xc4\xa3\xc4\xe2\xc6\xf7,0,0,0,-1,-1,720,1280,320\r\n",
        )
        .unwrap();
        assert_eq!(rows[0].name, "雷电模拟器");
    }

    #[test]
    fn manual_unicode_root_and_automatic_deduplication() {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("雷电 安装路径");
        let b = temp.path().join("第二个安装");
        for root in [&a, &b] {
            std::fs::create_dir(root).unwrap();
            std::fs::write(root.join("dnplayer.exe"), []).unwrap();
            std::fs::write(root.join("dnconsole.exe"), []).unwrap();
        }
        let stale = temp.path().join("已卸载");
        let mut missing = false;
        assert!(LdInstallation::discover(Some(&stale)).is_err());
        let install = LdInstallation::discover(Some(&a)).unwrap();
        assert_eq!(install.root(), a.canonicalize().unwrap());
        assert_eq!(install.managers[0].file_name().unwrap(), "dnconsole.exe");
        assert_eq!(
            LdInstallation::choose(vec![stale, a.clone(), a.clone()], &mut missing, |_| true)
                .unwrap(),
            Some(install)
        );
        assert!(LdInstallation::choose(vec![a, b], &mut missing, |_| true).is_err());
    }
}
