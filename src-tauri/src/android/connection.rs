//! Android VPN connection manager.
//!
//! Android does not launch the desktop sing-box sidecar. Rust generates the
//! configuration, while a Kotlin `VpnService` owns the system VPN interface
//! and runs the embedded sing-box libbox library.

use crate::models::{AppMode, ConnectionState, InstalledApp, Mode, Outbound, TunStack};
use crate::status_sync::{self, CachedState};
use crate::{config, profiles, settings};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::{AppHandle, Emitter, Manager, Runtime};

const EVENT: &str = "connection-state";
const AWG_SHIM_PORT: u16 = 2081;
const XRAY_SHIM_PORT: u16 = 2082;

pub struct Connection {
    /// Orders state writes together with their event emission (`emit` is
    /// synchronous and may block, so it is never run under the state lock).
    publish: Mutex<()>,
    /// Cached state; locked only for the write itself and for readers.
    state: Mutex<CachedState>,
}

impl Connection {
    pub fn new() -> Self {
        Self {
            publish: Mutex::new(()),
            state: Mutex::new(CachedState::default()),
        }
    }
}

struct VpnPlugin<R: Runtime>(PluginHandle<R>);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StartRequest {
    config: String,
    awg_config: Option<String>,
    xray_config: Option<String>,
    ru_bypass_requested: bool,
    profile_name: String,
    include_packages: Vec<String>,
    exclude_packages: Vec<String>,
}

#[derive(Deserialize)]
struct StartResponse {
    started: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AssetsResponse {
    geoip_path: String,
}

#[derive(Deserialize)]
struct AppsResponse {
    apps: Vec<InstalledApp>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusResponse {
    state: String,
}

#[derive(Deserialize)]
struct ClashApiSecret {
    secret: Option<String>,
}

pub async fn clash_api_secret(app: &AppHandle) -> Option<String> {
    app.state::<VpnPlugin<tauri::Wry>>()
        .0
        .run_mobile_plugin_async::<ClashApiSecret>("clashApiSecret", ())
        .await
        .ok()
        .and_then(|response| response.secret)
}

#[derive(Deserialize)]
struct QuickTileResponse {
    added: bool,
}

#[derive(Serialize)]
struct LanguageRequest<'a> {
    language: &'a str,
}

pub async fn set_language(app: &AppHandle, language: &str) -> Result<(), String> {
    app.state::<VpnPlugin<tauri::Wry>>()
        .0
        .run_mobile_plugin_async::<()>("setLanguage", LanguageRequest { language })
        .await
        .map_err(|error| error.to_string())
}

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("unigate-vpn")
        .setup(|app, api| {
            let handle = api.register_android_plugin("com.unigate.app.vpn", "VpnPlugin")?;
            app.manage(VpnPlugin(handle));
            Ok(())
        })
        .build()
}

fn set_state(app: &AppHandle, state: ConnectionState) {
    let _ = publish_state(app, None, state);
}

/// Writes the state and publishes the matching event as one serialized
/// operation (see [`status_sync::publish`]).
///
/// `expected` is the epoch the decision was based on (`Some` for a native status
/// answer); a write based on a stale snapshot is rejected without emitting.
fn publish_state(app: &AppHandle, expected: Option<u64>, state: ConnectionState) -> bool {
    let connection = app.state::<Connection>();
    status_sync::publish(&connection.publish, &connection.state, expected, state, |state| {
        let _ = app.emit(EVENT, state.clone());
    })
}

#[tauri::command]
pub async fn get_connection_state(app: AppHandle) -> ConnectionState {
    let native = app
        .state::<VpnPlugin<tauri::Wry>>()
        .0
        .run_mobile_plugin_async::<StatusResponse>("status", ())
        .await
        .map(|response| response.state)
        .ok();
    let snapshot = cached_state(&app);
    let sync = status_sync::reconcile(&snapshot, native.as_deref());
    if !sync.apply {
        // A local start/stop is in flight: leave its state untouched.
        return sync.state;
    }
    if !publish_state(&app, Some(snapshot.epoch), sync.state.clone()) {
        // A local start/stop wrote a newer state while the native call was in
        // flight; report that state instead of the stale answer.
        return cached_state(&app).state;
    }
    if sync.start_stats {
        crate::stats::start_polling(app);
    }
    sync.state
}

fn cached_state(app: &AppHandle) -> CachedState {
    app.state::<Connection>()
        .state
        .lock()
        .map(|state| state.clone())
        .unwrap_or_default()
}

pub fn is_connected(app: &AppHandle) -> bool {
    matches!(
        app.state::<Connection>().state.lock().as_deref(),
        Ok(CachedState {
            state: ConnectionState::Connected,
            ..
        })
    )
}

#[tauri::command]
pub fn local_proxy_addr() -> String {
    String::new()
}

#[tauri::command]
pub fn awg_shim_available() -> bool {
    true
}

pub async fn list_installed_apps(app: AppHandle) -> Result<Vec<InstalledApp>, String> {
    app.state::<VpnPlugin<tauri::Wry>>()
        .0
        .run_mobile_plugin_async::<AppsResponse>("listApps", ())
        .await
        .map(|response| response.apps)
        .map_err(|error| format!("Не удалось получить приложения Android: {error}"))
}

pub async fn request_quick_tile(app: AppHandle) -> Result<bool, String> {
    app.state::<VpnPlugin<tauri::Wry>>()
        .0
        .run_mobile_plugin_async::<QuickTileResponse>("requestQuickTile", ())
        .await
        .map(|response| response.added)
        .map_err(|error| format!("Не удалось добавить плитку UniGate: {error}"))
}

pub async fn request_widget(app: AppHandle) -> Result<bool, String> {
    app.state::<VpnPlugin<tauri::Wry>>()
        .0
        .run_mobile_plugin_async::<QuickTileResponse>("requestWidget", ())
        .await
        .map(|response| response.added)
        .map_err(|error| format!("Не удалось добавить виджет UniGate: {error}"))
}

pub async fn share_diagnostics(app: AppHandle) -> Result<bool, String> {
    #[derive(Deserialize)]
    struct ShareResponse {
        shared: bool,
    }

    app.state::<VpnPlugin<tauri::Wry>>()
        .0
        .run_mobile_plugin_async::<ShareResponse>("shareDiagnostics", ())
        .await
        .map(|response| response.shared)
        .map_err(|error| error.to_string())
}

fn looks_like_android_package(value: &str) -> bool {
    value.contains('.') && !value.to_ascii_lowercase().ends_with(".exe")
}

#[tauri::command]
pub async fn connect(app: AppHandle, profile_id: String) -> Result<ConnectionState, String> {
    let profile = profiles::list(&app)?
        .into_iter()
        .find(|profile| profile.id == profile_id)
        .ok_or_else(|| "Профиль не найден".to_string())?;
    let app_settings = settings::load(&app)?;
    let mut generated_profile = profile.clone();
    set_state(&app, ConnectionState::Connecting);
    let xray_config = if profile.outbound.uses_xhttp() {
        let shim = async {
            let Outbound::Vless { server, port, .. } = &profile.outbound else {
                return Err("Ожидался профиль VLESS + XHTTP".to_string());
            };
            let (server, port) = (server.trim_matches(['[', ']']).to_owned(), *port);
            let ip = tauri::async_runtime::spawn_blocking(move || {
                use std::net::ToSocketAddrs;
                (server.as_str(), port).to_socket_addrs().ok()?.next().map(|addr| addr.ip())
            })
            .await
            .ok()
            .flatten()
            .ok_or("Не удалось определить IP XHTTP-сервера до запуска TUN")?;
            let password = uuid::Uuid::new_v4().to_string();
            let shim = config::xray_xhttp_tun_shim(&profile.outbound, XRAY_SHIM_PORT, ip, &password)?;
            Ok((shim, password))
        }
        .await;
        let (shim, password) = shim.inspect_err(|message| {
            set_state(&app, ConnectionState::Error { message: message.clone() });
        })?;
        generated_profile.outbound = Outbound::Socks {
            server: "127.0.0.1".into(),
            port: XRAY_SHIM_PORT,
            username: Some("unigate".into()),
            password: Some(password),
        };
        Some(shim.to_string())
    } else {
        None
    };

    // Android performs per-app split at VpnService.Builder level using package
    // identifiers. Disable desktop process_name rules in the sing-box config.
    let mut routing = app_settings.routing.clone();
    let app_mode = routing.app_mode;
    routing.app_mode = AppMode::Off;
    let geoip_path = if routing.bypass_ru {
        match app
            .state::<VpnPlugin<tauri::Wry>>()
            .0
            .run_mobile_plugin_async::<AssetsResponse>("prepareAssets", ())
            .await
        {
            Ok(response) => Some(response.geoip_path),
            Err(error) => {
                let message = format!("Не удалось подготовить RU-маршрутизацию: {error}");
                set_state(
                    &app,
                    ConnectionState::Error {
                        message: message.clone(),
                    },
                );
                return Err(message);
            }
        }
    } else {
        None
    };

    // Android embeds the same AWG 3.1 userspace shim as desktop. sing-box sees
    // it as a local SOCKS5 outbound and therefore keeps RU/LAN/per-app split
    // and Clash API statistics for AmneziaWG profiles too.
    let awg_config = match &profile.outbound {
        Outbound::AmneziaWg { config, .. } => Some(config.clone()),
        _ => None,
    };
    if awg_config.is_some() {
        generated_profile.outbound = Outbound::Socks {
            server: "127.0.0.1".into(),
            port: AWG_SHIM_PORT,
            username: None,
            password: None,
        };
    }
    let mut config = config::generate(
        &generated_profile,
        Mode::Tun,
        0,
        &routing,
        geoip_path.as_deref(),
        &[],
        false,
        TunStack::Gvisor,
    );
    if xray_config.is_some() {
        config::force_tcp_proxy(&mut config);
    }
    let config = serde_json::to_string(&config)
        .map_err(|error| format!("Не удалось создать Android-конфиг: {error}"))?;

    let (include_packages, exclude_packages) = match app_mode {
        AppMode::Only => (
            app_settings
                .routing
                .only_apps
                .iter()
                .filter(|value| looks_like_android_package(value))
                .cloned()
                .collect(),
            Vec::new(),
        ),
        AppMode::Except => (
            Vec::new(),
            app_settings
                .routing
                .except_apps
                .iter()
                .filter(|value| looks_like_android_package(value))
                .cloned()
                .collect(),
        ),
        AppMode::Off => (Vec::new(), Vec::new()),
    };
    if matches!(app_mode, AppMode::Only) && include_packages.is_empty() {
        let message = "Выберите хотя бы одно приложение для режима «Только выбранные»"
            .to_string();
        set_state(
            &app,
            ConnectionState::Error {
                message: message.clone(),
            },
        );
        return Err(message);
    }

    let request = StartRequest {
        config,
        awg_config,
        xray_config,
        ru_bypass_requested: routing.bypass_ru,
        profile_name: profile.name,
        include_packages,
        exclude_packages,
    };
    let response = match app
        .state::<VpnPlugin<tauri::Wry>>()
        .0
        .run_mobile_plugin_async::<StartResponse>("start", request)
        .await
    {
        Ok(response) => response,
        Err(error) => {
            let message = format!("Не удалось запустить Android VPN: {error}");
            set_state(
                &app,
                ConnectionState::Error {
                    message: message.clone(),
                },
            );
            return Err(message);
        }
    };

    if !response.started {
        let message = "Android VPN-сервис не подтвердил запуск".to_string();
        set_state(
            &app,
            ConnectionState::Error {
                message: message.clone(),
            },
        );
        return Err(message);
    }

    set_state(&app, ConnectionState::Connected);
    crate::stats::start_polling(app.clone());
    Ok(ConnectionState::Connected)
}

#[tauri::command]
pub async fn disconnect(app: AppHandle) -> Result<ConnectionState, String> {
    set_state(&app, ConnectionState::Disconnecting);
    if let Err(error) = app
        .state::<VpnPlugin<tauri::Wry>>()
        .0
        .run_mobile_plugin_async::<()>("stop", ())
        .await
    {
        // The service did not confirm the stop: the tunnel may still be up, so
        // publish an unknown/error state instead of a confirmed Disconnected.
        // A later status read reconciles it to the real state.
        set_state(&app, status_sync::stop_failure_state());
        return Err(format!("Не удалось остановить Android VPN: {error}"));
    }
    set_state(&app, ConnectionState::Disconnected);
    Ok(ConnectionState::Disconnected)
}
