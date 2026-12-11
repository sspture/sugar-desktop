#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod platform;
mod runtime;
mod settings;

use std::{path::PathBuf, sync::Arc};

use platform::{DesktopPreferences, DesktopWatchdog, PlatformStore, PreferencesView};
use runtime::{ConnectRequest, ControlRequest, IncidentStore, RuntimeManager, WatchdogPolicy};
use serde_json::Value;
use settings::LocalSettings;
use tauri::{Emitter, Manager, State, WindowEvent};

struct DesktopState {
    platform: Arc<PlatformStore>,
    settings: Arc<LocalSettings>,
    runtime: Arc<RuntimeManager>,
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
    read_local(move || store.view()).await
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
    read_local(move || store.save(preferences)).await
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
        let (_, assets) = store.assets(&store.preferences()?)?;
        settings.action(&assets, &action, payload)
    })
    .await
}

#[tauri::command]
async fn runtime_list_instances(state: State<'_, DesktopState>) -> Result<Value, String> {
    serialize(state.runtime.list_instances().await?)
}

#[tauri::command]
async fn runtime_connect(
    state: State<'_, DesktopState>,
    mut request: ConnectRequest,
) -> Result<Value, String> {
    let store = Arc::clone(&state.platform);
    let settings = Arc::clone(&state.settings);
    let (path, preferences, active) = read_local(move || {
        let preferences = store.preferences()?;
        let (path, assets) = store.assets(&preferences)?;
        let active = settings.active(&assets)?;
        Ok((path, preferences, active))
    })
    .await?;
    request.adb_path.get_or_insert(preferences.adb_path.clone());
    let watchdog = match preferences.watchdog {
        DesktopWatchdog::Pause => WatchdogPolicy::Pause,
        DesktopWatchdog::RestartRound => WatchdogPolicy::RestartRound,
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
                preferences.complete_rounds,
            )
            .await?,
    )
}

#[tauri::command]
async fn runtime_snapshot(state: State<'_, DesktopState>) -> Result<Value, String> {
    serialize(state.runtime.snapshot().await)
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
    state
        .runtime
        .control(request, Some(Arc::clone(&state.settings)))
        .await?;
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

fn serialize(value: impl serde::Serialize) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == "--offline-smoke") {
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
    tauri::Builder::default()
        .setup(|app| {
            let path = app.path();
            let data_root = std::env::var_os("SUGAR_DESKTOP_DATA")
                .map(PathBuf::from)
                .map(Ok)
                .unwrap_or_else(|| path.app_local_data_dir())?;
            let executable = std::env::current_exe()?;
            let acceptance_read_only = std::env::var_os("SUGAR_DESKTOP_ACCEPTANCE").is_some();
            let platform = PlatformStore::for_executable(
                data_root.clone(),
                &executable,
                path.resource_dir().ok(),
                acceptance_read_only,
            )
            .map_err(std::io::Error::other)?;
            let platform = Arc::new(platform);
            let runtime = Arc::new(RuntimeManager::new(
                data_root.join("logs"),
                Arc::clone(&platform),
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
                    let _ = app_handle.emit("sugar://runtime-event", event);
                }
            });
            app.manage(DesktopState {
                platform,
                settings: Arc::new(LocalSettings::new(data_root)),
                runtime,
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let window = window.clone();
                let state = window.state::<DesktopState>();
                let runtime = Arc::clone(&state.runtime);
                tauri::async_runtime::spawn(async move {
                    match runtime.disconnect().await {
                        Ok(()) => {
                            let _ = window.destroy();
                        }
                        Err(error) => runtime.report_error(error),
                    }
                });
            }
        })
        .invoke_handler(tauri::generate_handler![
            desktop_preferences,
            refresh_desktop_preferences,
            save_desktop_preferences,
            settings_boot,
            settings_action,
            runtime_list_instances,
            runtime_connect,
            runtime_snapshot,
            runtime_preview,
            runtime_control,
            runtime_route_navigation,
            runtime_disconnect,
            runtime_save_diagnostics,
            runtime_diagnostic_list,
            runtime_diagnostic_preview,
            runtime_diagnostic_export,
        ])
        .run(tauri::generate_context!())
        .expect("could not launch the Sugar desktop app");
}
