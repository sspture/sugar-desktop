#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod battle_preview;
#[cfg(windows)]
mod folder_picker;
mod platform;
mod runtime;
mod settings;

use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::Duration,
};

use platform::{DesktopPreferences, DesktopWatchdog, PlatformStore, PreferencesView};
use runtime::{ConnectRequest, ControlRequest, IncidentStore, RuntimeManager, WatchdogPolicy};
use serde_json::Value;
use settings::LocalSettings;
use tauri::{Emitter, Manager, State, WindowEvent};

struct DesktopState {
    push: Arc<runtime::push::PushPlus>,
    platform: Arc<PlatformStore>,
    settings: Arc<LocalSettings>,
    runtime: Arc<RuntimeManager>,
    offline_review: bool,
    closing: OnceLock<tokio::sync::Notify>,
}

#[tauri::command]
fn settings_close_ready(state: State<'_, DesktopState>) {
    if let Some(done) = state.closing.get() {
        done.notify_one();
    }
}

async fn read_local<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn desktop_preferences(state: State<'_, DesktopState>) -> Result<PreferencesView, String> {
    let store = Arc::clone(&state.platform);
    let settings = Arc::clone(&state.settings);
    read_local(move || settings.preferences_view(&store)).await
}

#[tauri::command]
async fn refresh_desktop_preferences(
    state: State<'_, DesktopState>,
) -> Result<PreferencesView, String> {
    desktop_preferences(state).await
}

#[tauri::command]
async fn save_desktop_preferences(
    state: State<'_, DesktopState>,
    preferences: DesktopPreferences,
) -> Result<PreferencesView, String> {
    let store = Arc::clone(&state.platform);
    let settings = Arc::clone(&state.settings);
    read_local(move || settings.save_preferences(&store, preferences)).await
}

#[tauri::command]
async fn settings_boot(state: State<'_, DesktopState>) -> Result<Value, String> {
    let store = Arc::clone(&state.platform);
    let settings = Arc::clone(&state.settings);
    read_local(move || {
        let (_, assets) = store.assets(&store.preferences()?)?;
        settings.bootstrap(&assets)
    })
    .await
}

#[tauri::command]
async fn settings_action(
    state: State<'_, DesktopState>,
    action: String,
    payload: Value,
) -> Result<Value, String> {
    let store = Arc::clone(&state.platform);
    let settings = Arc::clone(&state.settings);
    read_local(move || {
        if action == "ui_preview_icons" {
            return Ok(settings.preview_icons(&payload));
        }
        let prefs = store.preferences()?;
        let (_, assets) = store.assets(&prefs)?;
        let mut result = settings.action(&assets, &action, payload)?;
        if action == "profile_load" {
            result["limit"] = serde_json::json!(prefs.run_limit());
        }
        Ok(result)
    })
    .await
}

#[tauri::command]
async fn battle_preview(
    state: State<'_, DesktopState>,
    image: String,
    priority: sugar_core::combat::Priority,
    target: sugar_core::combat::Target,
    read_names: Option<bool>,
) -> Result<Value, String> {
    review_battle(
        state,
        ReviewInput::Single(image),
        priority,
        target,
        read_names,
    )
    .await
}

#[tauri::command]
async fn battle_replay(
    state: State<'_, DesktopState>,
    images: Vec<battle_preview::ReplayImage>,
    priority: sugar_core::combat::Priority,
    target: sugar_core::combat::Target,
    read_names: Option<bool>,
) -> Result<Value, String> {
    review_battle(
        state,
        ReviewInput::Sequence(images),
        priority,
        target,
        read_names,
    )
    .await
}

enum ReviewInput {
    Single(String),
    Sequence(Vec<battle_preview::ReplayImage>),
}

async fn review_battle(
    state: State<'_, DesktopState>,
    input: ReviewInput,
    priority: sugar_core::combat::Priority,
    target: sugar_core::combat::Target,
    read_names: Option<bool>,
) -> Result<Value, String> {
    let store = Arc::clone(&state.platform);
    read_local(move || {
        let preferences = store.preferences()?;
        let (archive, assets) = store.assets(&preferences)?;
        let models = if read_names == Some(true) {
            preferences.models().ok().flatten()
        } else {
            None
        };
        let targets = battle_preview::CardTargets::load(archive.parent());
        match input {
            ReviewInput::Single(image) => {
                battle_preview::inspect(assets, &image, priority, target, models.as_ref(), &targets)
            }
            ReviewInput::Sequence(images) => {
                battle_preview::replay(assets, &images, priority, target, models.as_ref(), &targets)
            }
        }
        .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
async fn runtime_list_instances(state: State<'_, DesktopState>) -> Result<Value, String> {
    if state.offline_review {
        return Ok(Value::Array(Vec::new()));
    }
    let home = state.platform.preferences()?.mumu_home;
    serialize(state.runtime.list_instances(home).await?)
}

#[tauri::command]
async fn runtime_list_ld_instances(state: State<'_, DesktopState>) -> Result<Value, String> {
    if state.offline_review {
        return Ok(Value::Array(Vec::new()));
    }
    let home = state.platform.preferences()?.ld_home;
    serialize(state.runtime.list_ld_instances(home).await?)
}

#[tauri::command]
async fn save_mumu_directory(
    state: State<'_, DesktopState>,
    path: Option<PathBuf>,
) -> Result<Option<PathBuf>, String> {
    let store = Arc::clone(&state.platform);
    let saved = read_local(move || store.set_mumu_home(path)).await?;
    state.runtime.invalidate_mumu_listing().await;
    Ok(saved)
}

#[tauri::command]
async fn save_ld_directory(
    state: State<'_, DesktopState>,
    path: Option<PathBuf>,
) -> Result<Option<PathBuf>, String> {
    let store = Arc::clone(&state.platform);
    let saved = read_local(move || store.set_ld_home(path)).await?;
    state.runtime.invalidate_ld_listing().await;
    Ok(saved)
}

#[tauri::command]
async fn choose_mumu_directory(window: tauri::WebviewWindow) -> Result<Option<PathBuf>, String> {
    choose_emulator_directory(window, false).await
}

#[tauri::command]
async fn choose_ld_directory(window: tauri::WebviewWindow) -> Result<Option<PathBuf>, String> {
    choose_emulator_directory(window, true).await
}

async fn choose_emulator_directory(
    window: tauri::WebviewWindow,
    ldplayer: bool,
) -> Result<Option<PathBuf>, String> {
    #[cfg(windows)]
    {
        let owner = window.hwnd().map_err(|_| "无法打开目录选择器")?.0 as isize;
        read_local(move || folder_picker::choose_directory(owner, ldplayer)).await
    }
    #[cfg(not(windows))]
    {
        let _ = (window, ldplayer);
        Err("目录选择器仅支持 Windows。".into())
    }
}

#[tauri::command]
async fn runtime_connect(
    state: State<'_, DesktopState>,
    mut request: ConnectRequest,
) -> Result<Value, String> {
    if state.offline_review {
        return Err("离线预览模式不连接设备".into());
    }
    let store = Arc::clone(&state.platform);
    let settings = Arc::clone(&state.settings);
    let (path, preferences, active, limit) = read_local(move || {
        let preferences = store.preferences()?;
        let (path, assets) = store.assets(&preferences)?;
        let (active, limit) = settings.active_for_start(&assets, preferences.run_limit())?;
        Ok((path, preferences, active, limit))
    })
    .await?;
    request.adb_path.get_or_insert(preferences.adb_path.clone());
    request.mumu_home = preferences.mumu_home.clone();
    request.ld_home = preferences.ld_home.clone();
    let watchdog = match preferences.watchdog {
        DesktopWatchdog::Pause => WatchdogPolicy::Pause,
        DesktopWatchdog::RestartRound => WatchdogPolicy::RestartRound {
            protect_qualified: preferences.protect_qualified_on_stall,
        },
        DesktopWatchdog::AdbRestart => WatchdogPolicy::AdbRestart,
    };
    serialize(
        state
            .runtime
            .connect(
                request,
                path,
                active,
                preferences.models().unwrap_or(None),
                watchdog,
                limit,
            )
            .await?,
    )
}

#[tauri::command]
async fn runtime_snapshot(state: State<'_, DesktopState>) -> Result<Value, String> {
    serialize(state.runtime.snapshot().await)
}

#[tauri::command]
async fn runtime_statistics_clear(state: State<'_, DesktopState>) -> Result<(), String> {
    state.runtime.clear_statistics().await
}

#[tauri::command]
async fn runtime_round_statistics(
    state: State<'_, DesktopState>,
    offset: usize,
    latest_only: Option<bool>,
    compare_offset: Option<usize>,
) -> Result<Value, String> {
    let mut page = state
        .runtime
        .statistics_page(
            offset,
            latest_only.unwrap_or(false),
            compare_offset.unwrap_or_default(),
        )
        .await;
    let stability = match state.platform.preferences() {
        Ok(preferences) => {
            let store = IncidentStore::new(preferences.diagnostic_path());
            read_local(move || store.stability().map_err(|error| error.to_string())).await
        }
        Err(error) => Err(error),
    };
    match stability {
        Ok(stability) => page["stability"] = stability,
        Err(_) => page["stabilityError"] = Value::from("暂时无法读取异常诊断。"),
    }
    Ok(page)
}

#[tauri::command]
async fn runtime_preview(state: State<'_, DesktopState>) -> Result<Value, String> {
    serialize(state.runtime.preview().await?)
}

#[tauri::command]
async fn runtime_control(
    state: State<'_, DesktopState>,
    request: ControlRequest,
) -> Result<Value, String> {
    let start = if request.action == runtime::ControlAction::Start {
        Some((
            Arc::clone(&state.settings),
            state.platform.preferences()?.run_limit(),
        ))
    } else {
        None
    };
    state.runtime.control(request, start).await?;
    serialize(state.runtime.snapshot().await)
}

#[tauri::command]
async fn runtime_route_navigation(
    state: State<'_, DesktopState>,
    enabled: bool,
) -> Result<Value, String> {
    serialize(state.runtime.route_navigation(enabled).await?)
}

#[tauri::command]
async fn runtime_disconnect(state: State<'_, DesktopState>) -> Result<Value, String> {
    state.runtime.disconnect().await?;
    serialize(state.runtime.snapshot().await)
}

#[tauri::command]
async fn runtime_save_diagnostics(state: State<'_, DesktopState>) -> Result<Value, String> {
    let directory = state.platform.preferences()?.diagnostic_path();
    serialize(state.runtime.save_diagnostics(directory).await?)
}

#[tauri::command]
async fn runtime_diagnostic_list(state: State<'_, DesktopState>) -> Result<Value, String> {
    let store = IncidentStore::new(state.platform.preferences()?.diagnostic_path());
    read_local(move || {
        store
            .list()
            .map_err(|error| format!("读取诊断记录失败。{error}"))
    })
    .await
}

#[tauri::command]
async fn runtime_diagnostic_preview(
    state: State<'_, DesktopState>,
    id: String,
    index: usize,
) -> Result<Value, String> {
    let store = IncidentStore::new(state.platform.preferences()?.diagnostic_path());
    read_local(move || {
        store
            .preview(&id, index)
            .map_err(|error| format!("预览诊断失败。{error}"))
    })
    .await
}

#[tauri::command]
async fn runtime_diagnostic_export(
    state: State<'_, DesktopState>,
    id: String,
) -> Result<Value, String> {
    let store = IncidentStore::new(state.platform.preferences()?.diagnostic_path());
    read_local(move || {
        let path = store
            .export(&id)
            .map_err(|error| format!("导出诊断失败。{error}"))?;
        Ok(serde_json::json!({"path": path}))
    })
    .await
}

#[tauri::command]
async fn runtime_log_export(state: State<'_, DesktopState>) -> Result<Value, String> {
    let directory = state.platform.preferences()?.diagnostic_path();
    let path = state.runtime.export_logs(directory).await?;
    Ok(serde_json::json!({"path": path}))
}

#[tauri::command]
async fn runtime_diagnostic_run_export(
    state: State<'_, DesktopState>,
    id: String,
) -> Result<Value, String> {
    let store = IncidentStore::new(state.platform.preferences()?.diagnostic_path());
    read_local(move || {
        let path = store
            .export_run(&id)
            .map_err(|error| format!("导出本次运行失败。{error}"))?;
        Ok(serde_json::json!({"path": path}))
    })
    .await
}

#[tauri::command]
async fn runtime_log_clear(
    state: State<'_, DesktopState>,
    scope: runtime::Cleanup,
) -> Result<runtime::CleanupResult, String> {
    let store = IncidentStore::new(state.platform.preferences()?.diagnostic_path());
    Ok(state.runtime.clear_records(store, scope).await)
}

#[tauri::command]
fn runtime_collection_status(state: State<'_, DesktopState>) -> Value {
    serde_json::json!({"enabled": state.runtime.collection_enabled()})
}

#[tauri::command]
fn runtime_collection_set(state: State<'_, DesktopState>, enabled: bool) -> Value {
    state.runtime.set_collection_enabled(enabled);
    runtime_collection_status(state)
}

fn serialize(value: impl serde::Serialize) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next();
    if mode.as_deref().is_some_and(|arg| arg == "--offline-smoke") {
        let [Some(input), Some(output), None] = [args.next(), args.next(), args.next()] else {
            std::process::exit(2);
        };
        let output = PathBuf::from(output);
        if let Err(error) = runtime::run_portable_smoke(&PathBuf::from(input), &output) {
            let _ = std::fs::write(
                output,
                serde_json::json!({"error": format!("{error:#}")}).to_string(),
            );
            std::process::exit(1);
        }
        return;
    }
    let offline_review = mode.is_some_and(|arg| arg == "--offline-review");
    tauri::Builder::default()
        .setup(move |app| {
            let path = app.path();
            let review_data = || -> std::io::Result<PathBuf> {
                Ok(std::env::current_exe()?.with_file_name("offline-review-data"))
            };
            let data_root = std::env::var_os("SUGAR_DESKTOP_DATA")
                .map(PathBuf::from)
                .map(Ok)
                .unwrap_or_else(|| {
                    if offline_review {
                        review_data().map_err(Into::into)
                    } else {
                        path.app_local_data_dir()
                    }
                })?;
            let executable = std::env::current_exe()?;
            let acceptance_read_only =
                offline_review || std::env::var_os("SUGAR_DESKTOP_ACCEPTANCE").is_some();
            let platform = PlatformStore::for_executable(
                data_root.clone(),
                &executable,
                path.resource_dir().ok(),
                acceptance_read_only,
            )
            .map_err(std::io::Error::other)?;
            let platform = Arc::new(platform);
            let statistics_path = if acceptance_read_only {
                data_root.join("statistics.json")
            } else {
                executable
                    .parent()
                    .unwrap_or(&data_root)
                    .join("statistics.json")
            };
            let push = Arc::new(runtime::push::PushPlus::open(
                data_root.join("pushplus.json"),
                acceptance_read_only,
            ));
            let runtime = Arc::new(RuntimeManager::new(
                data_root.join("logs"),
                Arc::clone(&platform),
                statistics_path,
                push.clone(),
            ));
            let mut events = runtime.subscribe();
            let app_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    let event = match events.recv().await {
                        Ok(event) => event,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    };
                    if event.kind == "pause"
                        && event.data["reason"] == "QualifiedCollapse"
                        && let Some(window) = app_handle.get_webview_window("main")
                    {
                        let _ =
                            window.request_user_attention(Some(tauri::UserAttentionType::Critical));
                    }
                    let _ = app_handle.emit("sugar://runtime-event", event);
                }
            });
            app.manage(DesktopState {
                push,
                platform,
                settings: Arc::new(LocalSettings::new(data_root)),
                runtime,
                offline_review,
                closing: OnceLock::new(),
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let window = window.clone();
                if window
                    .state::<DesktopState>()
                    .closing
                    .set(tokio::sync::Notify::new())
                    .is_err()
                {
                    return;
                }
                tauri::async_runtime::spawn(async move {
                    let state = window.state::<DesktopState>();
                    let flush = async {
                        if window.emit("sugar://closing", ()).is_ok() {
                            // A failed or unresponsive editor must not trap the window.
                            let done = state.closing.get().expect("close requested");
                            let _ =
                                tokio::time::timeout(Duration::from_secs(2), done.notified()).await;
                        }
                    };
                    let (_, disconnected) = tokio::join!(flush, state.runtime.disconnect());
                    if let Err(error) = disconnected {
                        state.runtime.report_error(error);
                    }
                    let _ = window.destroy();
                });
            }
        })
        .invoke_handler(tauri::generate_handler![
            desktop_preferences,
            refresh_desktop_preferences,
            save_desktop_preferences,
            settings_boot,
            settings_action,
            settings_close_ready,
            battle_preview,
            battle_replay,
            runtime_list_instances,
            runtime_list_ld_instances,
            save_mumu_directory,
            choose_mumu_directory,
            save_ld_directory,
            choose_ld_directory,
            runtime_connect,
            runtime_snapshot,
            runtime_round_statistics,
            runtime_statistics_clear,
            runtime::push::push_settings,
            runtime::push::push_save,
            runtime::push::push_test,
            runtime_preview,
            runtime_control,
            runtime_route_navigation,
            runtime_disconnect,
            runtime_save_diagnostics,
            runtime_diagnostic_list,
            runtime_diagnostic_preview,
            runtime_diagnostic_export,
            runtime_diagnostic_run_export,
            runtime_log_export,
            runtime_log_clear,
            runtime_collection_set,
            runtime_collection_status,
        ])
        .run(tauri::generate_context!())
        .expect("could not launch the Sugar desktop app");
}
