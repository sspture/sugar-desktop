use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use sugar_core::Recovery;
use sugar_driver::{AdbDriver, TimedDriver};
use sugar_runner::{CN_GAME_PACKAGE, RecoveryFuture};
use tokio::process::Command;

use super::{io::EventSink, model::RuntimeEvent};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

/// Created only for an explicitly armed run with the ADB restart policy and a selected serial.
#[derive(Clone)]
pub(super) struct RestartGame {
    adb: PathBuf,
    serial: String,
}

impl RestartGame {
    pub fn new(adb: PathBuf, serial: String) -> Self {
        Self { adb, serial }
    }

    pub fn restart(&self, reason: Recovery, events: EventSink) -> RecoveryFuture {
        let target = self.clone();
        Box::pin(async move {
            if !matches!(
                reason,
                Recovery::Watchdog | Recovery::StaticUnknown | Recovery::RepeatedPageLoop
            ) {
                return false;
            }
            match target.restart_checked().await {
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

    async fn restart_checked(&self) -> Result<(), String> {
        let probe = AdbDriver::read_only(&self.adb, self.serial.clone())
            .map_err(|error| format!("{error:?}"))?
            .with_loopback_reconnect();
        let mut probe = TimedDriver::new(probe, COMMAND_TIMEOUT);
        let foreground = probe
            .foreground_package()
            .await
            .map_err(|error| format!("{error:?}"))?
            .ok_or("无法确认当前前台应用")?;
        let resolved = adb_shell(
            &self.adb,
            &self.serial,
            &[
                "cmd",
                "package",
                "resolve-activity",
                "--brief",
                "-a",
                "android.intent.action.MAIN",
                "-c",
                "android.intent.category.LAUNCHER",
                CN_GAME_PACKAGE,
            ],
        )
        .await?;
        let activity = launcher(CN_GAME_PACKAGE, &resolved).ok_or("无法核实国服启动入口")?;
        let home = if plan_restart(&foreground, None).is_none() {
            let resolved = adb_shell(
                &self.adb,
                &self.serial,
                &[
                    "cmd",
                    "package",
                    "resolve-activity",
                    "--brief",
                    "-a",
                    "android.intent.action.MAIN",
                    "-c",
                    "android.intent.category.HOME",
                ],
            )
            .await?;
            component(&resolved).and_then(|activity| {
                activity
                    .split_once('/')
                    .map(|(package, _)| package.to_owned())
            })
        } else {
            None
        };
        if probe.foreground_package().await.ok().flatten().as_deref() != Some(&foreground) {
            return Err("前台已变化，等待重新核对".into());
        }
        match plan_restart(&foreground, home.as_deref()) {
            Some(RestartPlan::RestartGame) => {
                adb_shell(
                    &self.adb,
                    &self.serial,
                    &["am", "force-stop", CN_GAME_PACKAGE],
                )
                .await?;
            }
            Some(RestartPlan::OpenGame) => {}
            None => return Err("前台有其他应用，等待可恢复的画面".into()),
        }
        let started = adb_shell(
            &self.adb,
            &self.serial,
            &["am", "start", "-W", "-n", activity],
        )
        .await?;
        if !start_acknowledged(&started) {
            return Err("游戏启动未获确认".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RestartPlan {
    RestartGame,
    OpenGame,
}

fn plan_restart(foreground: &str, home: Option<&str>) -> Option<RestartPlan> {
    if foreground == CN_GAME_PACKAGE {
        Some(RestartPlan::RestartGame)
    } else if matches!(foreground, "android" | "com.android.systemui") || home == Some(foreground) {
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
    let output = tokio::time::timeout(COMMAND_TIMEOUT, command.output())
        .await
        .map_err(|_| "ADB 恢复命令超时".to_owned())?
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        String::from_utf8(output.stdout).map_err(|error| error.to_string())
    } else {
        Err("ADB 恢复命令失败".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(
            plan_restart("com.android.systemui", None),
            Some(RestartPlan::OpenGame)
        );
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
