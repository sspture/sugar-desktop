use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use sugar_core::Recovery;
use sugar_driver::{AdbDriver, DriverAccess, LdAdbBinding, TimedDriver};
use sugar_runner::{CN_GAME_PACKAGE, RecoveryFuture};
use tokio::{process::Command, sync::oneshot};

use super::{io::EventSink, model::RuntimeEvent};

const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(4);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const REFRESH_TIMEOUT: Duration = Duration::from_secs(3);
const START_TIMEOUT: Duration = Duration::from_secs(10);
const VERIFY_START_TIMEOUT: Duration = Duration::from_secs(2);

/// A game restart keeps the device selected for the active run.
#[derive(Clone)]
pub(super) enum RestartGame {
    Serial { adb: PathBuf, serial: String },
    LdPlayer(LdAdbBinding),
}

impl RestartGame {
    pub fn new(adb: PathBuf, serial: String) -> Self {
        Self::Serial { adb, serial }
    }

    pub fn ldplayer(binding: LdAdbBinding) -> Self {
        Self::LdPlayer(binding)
    }

    pub fn restart(
        &self,
        reason: Recovery,
        events: EventSink,
        closed: oneshot::Sender<()>,
    ) -> RecoveryFuture {
        let target = self.clone();
        Box::pin(async move {
            if !matches!(
                reason,
                Recovery::Watchdog | Recovery::StaticUnknown | Recovery::RepeatedPageLoop
            ) {
                return false;
            }
            let result = match AdbSession::new(&target) {
                Ok(mut device) => restart_checked(&mut device, &events, closed).await,
                Err(error) => Err(error),
            };
            match result {
                Ok(()) => true,
                Err(error) => {
                    events.emit(RuntimeEvent::new(
                        "error",
                        format!("恢复未完成 {error}"),
                        serde_json::json!({"stage": "recovery"}),
                    ));
                    false
                }
            }
        })
    }
}

trait RecoveryDevice {
    async fn foreground(&mut self) -> Result<Option<String>, String>;
    async fn shell(&mut self, arguments: &[&str]) -> Result<String, String>;
}

struct AdbSession<'a> {
    target: &'a RestartGame,
    probe: TimedDriver<AdbDriver>,
}

impl<'a> AdbSession<'a> {
    fn new(target: &'a RestartGame) -> Result<Self, String> {
        let probe = match target {
            RestartGame::Serial { adb, serial } => AdbDriver::read_only(adb, serial)
                .map(AdbDriver::with_loopback_reconnect)
                .map_err(|error| format!("{error:?}")),
            RestartGame::LdPlayer(binding) => binding
                .driver(DriverAccess::ReadOnly)
                .map_err(super::display_driver_error),
        }?;
        Ok(Self {
            target,
            probe: TimedDriver::new(probe, super::DRIVER_TIMEOUT),
        })
    }
}

impl RecoveryDevice for AdbSession<'_> {
    async fn foreground(&mut self) -> Result<Option<String>, String> {
        self.probe
            .foreground_package()
            .await
            .map_err(|error| format!("{error:?}"))
    }

    async fn shell(&mut self, arguments: &[&str]) -> Result<String, String> {
        match self.target {
            RestartGame::Serial { adb, serial } => adb_shell(adb, serial, arguments).await,
            RestartGame::LdPlayer(binding) => binding
                .recovery_shell(arguments)
                .await
                .map_err(super::display_driver_error),
        }
    }
}

async fn phase<T>(
    events: &EventSink,
    name: &'static str,
    label: &'static str,
    budget: Duration,
    work: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    let since = tokio::time::Instant::now();
    let (status, result) = match tokio::time::timeout(budget, work).await {
        Ok(Ok(value)) => ("ok", Ok(value)),
        Ok(Err(error)) => ("failed", Err(error)),
        Err(_) => ("timeout", Err("超时".to_owned())),
    };
    let detail = match &result {
        Ok(_) => format!("{label}完成"),
        Err(error) => format!("{label}未确认 · {error}"),
    };
    events.emit(RuntimeEvent::new(
        "watchdog",
        detail,
        serde_json::json!({
            "stage":"recovery", "phase":name, "status":status,
            "elapsedMs":since.elapsed().as_millis(), "budgetMs":budget.as_millis()
        }),
    ));
    result.map_err(|error| format!("{label} · {error}"))
}

async fn restart_checked(
    device: &mut impl RecoveryDevice,
    events: &EventSink,
    closed: oneshot::Sender<()>,
) -> Result<(), String> {
    let (activity, plan) = phase(
        events,
        "preflight",
        "核对前台和游戏入口",
        PREFLIGHT_TIMEOUT,
        prepare_restart(device),
    )
    .await?;
    if plan == RestartPlan::RestartGame {
        // A missing adb reply does not mean the game is still running. Never
        // send another stop to resolve uncertainty; inspect the new foreground.
        let stopped = phase(
            events,
            "stop",
            "停止游戏",
            STOP_TIMEOUT,
            device.shell(&["am", "force-stop", CN_GAME_PACKAGE]),
        )
        .await;
        // Keep proof of a completed stop even if the launch future is cancelled.
        let mut closed = Some(closed);
        let label = if stopped.is_ok() {
            if let Some(signal) = closed.take() {
                let _ = signal.send(());
            }
            "核对停止后的前台"
        } else {
            "停止回报不明，复查前台"
        };
        phase(
            events,
            "checkAfterStop",
            label,
            REFRESH_TIMEOUT,
            wait_for_desktop(device),
        )
        .await?;
        // A lost stop reply can also be resolved by the verified game -> home transition.
        if let Some(signal) = closed {
            let _ = signal.send(());
        }
    }
    let started = phase(events, "start", "启动游戏", START_TIMEOUT, async {
        let output = device
            .shell(&["am", "start", "-W", "-n", &activity])
            .await?;
        start_acknowledged(&output)
            .then_some(())
            .ok_or_else(|| "未收到启动成功回报".to_owned())
    })
    .await;
    if started.is_err() {
        // Unity may already be visible despite a late or lost am start -W reply.
        phase(
            events,
            "checkAfterStart",
            "复查游戏是否已回到前台",
            VERIFY_START_TIMEOUT,
            async {
                while device.foreground().await?.as_deref() != Some(CN_GAME_PACKAGE) {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
                Ok(())
            },
        )
        .await?;
    }
    Ok(())
}

async fn prepare_restart(
    device: &mut impl RecoveryDevice,
) -> Result<(String, RestartPlan), String> {
    let foreground = device.foreground().await?.ok_or("无法确认当前前台应用")?;
    let resolved = device
        .shell(&[
            "cmd",
            "package",
            "resolve-activity",
            "--brief",
            "-a",
            "android.intent.action.MAIN",
            "-c",
            "android.intent.category.LAUNCHER",
            CN_GAME_PACKAGE,
        ])
        .await?;
    let activity = launcher(CN_GAME_PACKAGE, &resolved).ok_or("无法核实国服启动入口")?;
    let plan = verify_foreground(device, &foreground).await?;
    Ok((activity.to_owned(), plan))
}

async fn wait_for_desktop(device: &mut impl RecoveryDevice) -> Result<(), String> {
    loop {
        match device.foreground().await?.as_deref() {
            // Android can report the old window or a null focus during teardown.
            None | Some(CN_GAME_PACKAGE) => tokio::time::sleep(Duration::from_millis(150)).await,
            Some(package) => {
                return match verify_foreground(device, package).await? {
                    RestartPlan::OpenGame => Ok(()),
                    RestartPlan::RestartGame => Err("游戏仍在前台".into()),
                };
            }
        }
    }
}

async fn verify_foreground(
    device: &mut impl RecoveryDevice,
    foreground: &str,
) -> Result<RestartPlan, String> {
    let home = if plan_restart(foreground, None).is_none() {
        let resolved = device
            .shell(&[
                "cmd",
                "package",
                "resolve-activity",
                "--brief",
                "-a",
                "android.intent.action.MAIN",
                "-c",
                "android.intent.category.HOME",
            ])
            .await?;
        component(&resolved).and_then(|activity| {
            activity
                .split_once('/')
                .map(|(package, _)| package.to_owned())
        })
    } else {
        None
    };
    if device.foreground().await?.as_deref() != Some(foreground) {
        return Err("前台已变化，等待重新核对".into());
    }
    plan_restart(foreground, home.as_deref())
        .ok_or_else(|| "前台有其他应用，等待可恢复的画面".into())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RestartPlan {
    RestartGame,
    OpenGame,
}

fn plan_restart(foreground: &str, home: Option<&str>) -> Option<RestartPlan> {
    if foreground == CN_GAME_PACKAGE {
        Some(RestartPlan::RestartGame)
    } else if !matches!(foreground, "android" | "com.android.systemui") && home == Some(foreground)
    {
        Some(RestartPlan::OpenGame)
    } else {
        None
    }
}

fn start_acknowledged(started: &str) -> bool {
    started.lines().any(|line| line.trim() == "Status: ok")
        && !started.lines().any(|line| line.trim().starts_with("Error"))
}

fn launcher<'a>(package: &str, resolved: &'a str) -> Option<&'a str> {
    let activity = component(resolved)?;
    (activity.split_once('/')?.0 == package).then_some(activity)
}

fn component(resolved: &str) -> Option<&str> {
    let activity = resolved
        .lines()
        .map(str::trim)
        .rev()
        .find(|line| line.contains('/'))?;
    let (actual, class) = activity.split_once('/')?;
    let class = class.strip_prefix('.').unwrap_or(class);
    (!actual.is_empty()
        && actual.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        })
        && !class.is_empty()
        && class.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$')
        }))
    .then_some(activity)
}

async fn adb_shell(adb: &Path, serial: &str, arguments: &[&str]) -> Result<String, String> {
    let mut command = Command::new(adb);
    command
        .args(["-s", serial, "shell", "-T"])
        .args(arguments)
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let output = command.output().await.map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err("ADB 恢复命令失败".into())
    }
}

#[cfg(test)]
mod replay;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_wait_has_its_own_budget_within_the_runner_deadline() {
        assert_eq!(START_TIMEOUT, Duration::from_secs(10));
        let stages = PREFLIGHT_TIMEOUT
            + STOP_TIMEOUT
            + REFRESH_TIMEOUT
            + START_TIMEOUT
            + VERIFY_START_TIMEOUT;
        assert!(stages < sugar_runner::HOST_RECOVERY_TIMEOUT);
        assert!(
            sugar_runner::HOST_RECOVERY_TIMEOUT + super::super::DRIVER_TIMEOUT
                < Duration::from_millis(sugar_core::RECOVERY_TIMEOUT_MS)
        );
    }

    #[test]
    fn launcher_requires_the_same_package_and_safe_component() {
        let resolved = "priority=0 preferredOrder=0\ncom.tencent.czn/.LaunchActivity\n";
        assert_eq!(
            launcher(CN_GAME_PACKAGE, resolved),
            Some("com.tencent.czn/.LaunchActivity")
        );
        assert_eq!(
            launcher("com.smilegate.chaoszero.stove.google", resolved),
            None
        );
        assert_eq!(launcher(CN_GAME_PACKAGE, "com.tencent.czn/.a;whoami"), None);
        assert_eq!(launcher(CN_GAME_PACKAGE, "com.tencent.czn/..Launch"), None);
    }

    #[test]
    fn closed_game_can_open_from_home_without_stopping_the_foreground_package() {
        assert_eq!(
            plan_restart(CN_GAME_PACKAGE, None),
            Some(RestartPlan::RestartGame)
        );
        assert_eq!(
            plan_restart("com.example.home", Some("com.example.home")),
            Some(RestartPlan::OpenGame)
        );
        assert_eq!(plan_restart("com.android.systemui", None), None);
        assert_eq!(
            plan_restart("com.example.other", Some("com.example.home")),
            None
        );
        assert_eq!(
            plan_restart("com.smilegate.chaoszero.stove.google", None),
            None
        );
    }

    #[test]
    fn launch_requires_android_success_status() {
        assert!(start_acknowledged("Starting: Intent { ... }\nStatus: ok\n"));
        assert!(!start_acknowledged(
            "Starting: Intent { ... }\nStatus: timeout\n"
        ));
        assert!(!start_acknowledged("Error type 3\nStatus: ok\n"));
    }
}
