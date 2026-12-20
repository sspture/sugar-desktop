//! PushPlus is opt-in. The webview only receives switches and a credential-presence bit.
use super::{lock, model::pause_label, plan::PlanView};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use sugar_core::{PauseReason, entry::EntryStop};
use sugar_runner::{RunState, RunStatus};

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Options {
    enabled: bool,
    saved: bool,
    complete: bool,
    takeover: bool,
}

#[derive(Serialize, Deserialize)]
struct Config {
    options: Options,
    sealed: Vec<u8>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            options: Options {
                enabled: false,
                saved: true,
                complete: true,
                takeover: true,
            },
            sealed: Vec::new(),
        }
    }
}

#[cfg(windows)]
fn protect(input: &[u8], seal: bool) -> Result<Vec<u8>, &'static str> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};
    let input = CRYPT_INTEGER_BLOB {
        cbData: input.len().try_into().map_err(|_| "凭据过长")?,
        pbData: input.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: DPAPI reads the borrowed bytes synchronously. Copy its owned
    // output before freeing it with the matching Windows allocator.
    unsafe {
        let ok = if seal {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 || output.pbData.is_null() {
            return Err("无法使用 Windows 凭据，请重新输入消息 Token");
        }
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(bytes)
    }
}
#[cfg(not(windows))]
fn protect(_: &[u8], _: bool) -> Result<Vec<u8>, &'static str> {
    Err("仅 Windows 支持本机凭据保护")
}

impl Config {
    fn view(&self) -> Value {
        json!({"options":self.options,"hasToken":!self.sealed.is_empty()})
    }
    fn token(&self) -> Result<String, &'static str> {
        if self.sealed.is_empty() {
            return Err("请填写 PushPlus 消息 Token");
        }
        String::from_utf8(protect(&self.sealed, false)?).map_err(|_| "请重新输入消息 Token")
    }
}

pub(crate) struct PushPlus {
    path: PathBuf,
    config: Mutex<Arc<Config>>,
    endpoint: Option<String>,
}

impl PushPlus {
    pub(crate) fn open(path: PathBuf, offline: bool) -> Self {
        let config = std::fs::read(&path)
            .ok()
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or_default();
        Self {
            path,
            config: Mutex::new(Arc::new(config)),
            endpoint: (!offline).then(|| "https://www.pushplus.plus/send".into()),
        }
    }

    fn save(&self, options: Options, token: &str, forget: bool) -> Result<Value, &'static str> {
        let token = token.trim();
        let sealed = if forget {
            Vec::new()
        } else if !token.is_empty() {
            protect(token.as_bytes(), true)?
        } else {
            lock(&self.config).sealed.clone()
        };
        let next = Config { options, sealed };
        if options.enabled {
            next.token()?;
        }
        let bytes = serde_json::to_vec(&next).map_err(|_| "推送设置无效")?;
        crate::settings::write_json_atomic(&self.path, &bytes).map_err(|_| "推送设置保存失败")?;
        let view = next.view();
        *lock(&self.config) = Arc::new(next);
        Ok(view)
    }

    async fn send(&self, config: Arc<Config>, message: Message) -> Result<(), &'static str> {
        let url = self.endpoint.as_deref().ok_or("离线验收模式不发送通知")?;
        if !config.options.enabled || !Arc::ptr_eq(&lock(&self.config), &config) {
            return Err("推送已关闭或设置已更改");
        }
        submit(url, &config.token()?, message, Duration::from_secs(6)).await
    }
}

#[tauri::command]
pub(crate) fn push_settings(state: tauri::State<'_, crate::DesktopState>) -> Value {
    lock(&state.push.config).view()
}

#[tauri::command]
pub(crate) fn push_save(
    state: tauri::State<'_, crate::DesktopState>,
    options: Options,
    token: String,
    forget: bool,
) -> Result<Value, &'static str> {
    state.push.save(options, &token, forget)
}

#[tauri::command]
pub(crate) async fn push_test(
    state: tauri::State<'_, crate::DesktopState>,
) -> Result<(), &'static str> {
    let config = lock(&state.push.config).clone();
    state
        .push
        .send(
            config,
            Message("推送测试", "这是一条来自友纪的测试消息。".into()),
        )
        .await
}

struct Message(&'static str, String);

#[cfg(test)]
mod tests;

async fn submit(
    url: &str,
    token: &str,
    message: Message,
    timeout: Duration,
) -> Result<(), &'static str> {
    let client = reqwest::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| "无法初始化推送连接")?;
    let response = client
        .post(url)
        .json(
            &json!({"token":token,"title":format!("【友纪】{}",message.0),
        "content":message.1,"template":"txt","channel":"wechat"}),
        )
        .send()
        .await
        .map_err(|_| "推送未提交，请检查网络")?;
    if !response.status().is_success() {
        return Err("推送服务暂不可用");
    }
    let value: Value = response.json().await.map_err(|_| "无法确认推送结果")?;
    if value["code"] != 200 {
        return Err("推送未被接受，请检查消息 Token 和推送额度");
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Notices {
    run_start_us: Option<u64>,
    last_page: Option<sugar_core::PageId>,
    event_board: Option<sugar_core::BoardFingerprint>,
    saves: u16,
    completed: bool,
    round: u64,
    takeovers: Vec<PauseReason>,
}

fn clock(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        ms / 3600000,
        ms / 60000 % 60,
        ms / 1000 % 60
    )
}

impl Notices {
    pub(super) fn observe(&mut self, s: &RunStatus, events: &super::EventSink) {
        let Some(service) = &events.push else { return };
        let Some((config, message)) = self.next(s, service) else {
            return;
        };
        let service = service.clone();
        let events = events.clone();
        tokio::spawn(async move {
            if let Err(reason) = service.send(config, message).await {
                // Only local, fixed descriptions may reach the log.
                events.emit(super::RuntimeEvent::new(
                    "status",
                    format!("PushPlus · {reason}"),
                    Value::Null,
                ));
            }
        });
    }

    fn next(&mut self, s: &RunStatus, service: &PushPlus) -> Option<(Arc<Config>, Message)> {
        if matches!(s.state, RunState::Idle | RunState::Stopped) {
            *self = Self::default();
            return None;
        }
        // The watch receiver can miss Idle during a fast stop/start.
        if self.run_start_us != s.run_start_us {
            *self = Self {
                run_start_us: s.run_start_us,
                ..Default::default()
            };
        }
        if self.round != s.ledger.round() {
            self.round = s.ledger.round();
            self.last_page = None;
            self.event_board = None;
            self.takeovers.clear();
        }
        // A refresh-only screenshot can still carry the previous decision.
        let decision = s.diagnosis.as_ref().and_then(|view| {
            view.last_decision
                .as_ref()
                .filter(|d| d.sequence == view.frame.sequence)
        });
        let mut advanced = decision.is_some_and(|d| d.confirmed_receipt);
        if let Some(page) = s.confirmed_run_page {
            advanced |= self
                .last_page
                .replace(page)
                .is_some_and(|prior| prior != page);
            if page != sugar_core::PageId::Event {
                self.event_board = None;
            } else if let Some(board) = decision.and_then(|d| d.verified_event_board) {
                advanced |= self
                    .event_board
                    .replace(board)
                    .is_some_and(|prior| prior != board);
            }
        }
        if advanced && s.state == RunState::Running {
            self.takeovers.clear();
        }
        let done = s.state == RunState::Paused
            && s.pause == Some(PauseReason::RunComplete)
            && !matches!(s.entry_stop, None | Some(EntryStop::DebugLimit(_)));
        let takeover = s.pause.filter(|reason| {
            s.state == RunState::Paused
                && matches!(
                    reason,
                    PauseReason::OctopusTargetFound
                        | PauseReason::S3Qualified
                        | PauseReason::S5QualifiedFinalShop
                        | PauseReason::QualifiedStall
                        | PauseReason::QualifiedCollapse
                )
                && !self.takeovers.contains(reason)
        });
        if s.qualified_saves == self.saves && (!done || self.completed) && takeover.is_none() {
            return None;
        }
        // Settlement is published before the runner releases input and pauses.
        // Report both facts once, only after the actual automatic stop.
        if s.entry_stop.is_some() && s.state == RunState::Running {
            return None;
        }
        let saved = s.qualified_saves > self.saves;
        self.saves = s.qualified_saves;
        if done {
            self.completed = true;
        }
        if let Some(reason) = takeover {
            self.takeovers.push(reason);
        }
        let config = lock(&service.config).clone();
        let flags = config.options;
        if !flags.enabled {
            return None;
        }
        let elapsed = clock(s.statistics.elapsed_ms?);
        let plan = PlanView::from_live(&s.plan, &s.ledger);
        let save = saved.then(|| s.statistics.latest_required_save()).flatten();
        let mut lines = Vec::new();
        if let Some((mode, map, ms)) = save.filter(|_| flags.saved) {
            lines.push(format!(
                "{mode} · {} · {}\n必达目标全部完成，已留档\n本轮用时 {}",
                map.unwrap_or("当前地图"),
                plan.actor,
                clock(ms)
            ));
        }
        let title = if done && flags.complete {
            match s.entry_stop? {
                EntryStop::Consecutive(n) => {
                    lines.push(format!("连续通关 {n}/{}", s.consecutive_limit))
                }
                EntryStop::QualifiedSaves(n) => {
                    lines.push(format!("达标留档 {n}/{}", s.qualified_limit))
                }
                EntryStop::GoalsCollected => lines.push("已完成本次目标".into()),
                EntryStop::DebugLimit(_) => return None,
            }
            lines.push(format!("累计用时 {elapsed}，友纪已自动停止。"));
            "刷取任务已完成"
        } else if let Some(reason) = takeover.filter(|_| flags.takeover) {
            lines.push(format!(
                "{} · {} · {}\n{}\n本次用时 {elapsed}",
                plan.season,
                s.plan.map.as_deref().unwrap_or("当前地图"),
                plan.actor,
                pause_label(reason)
            ));
            "请手动接管"
        } else if !lines.is_empty() {
            lines.push(format!("本次达标 {} 份", s.qualified_saves));
            "达标存档已获得"
        } else {
            return None;
        };
        Some((config, Message(title, lines.join("\n"))))
    }
}
