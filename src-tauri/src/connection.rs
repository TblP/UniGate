//! Менеджер подключения: запуск/останов sidecar sing-box, состояние, события.
//!
//! Состояние живёт в managed-state Tauri (`Connection`). При каждом изменении
//! шлём фронту событие `connection-state`. Если sing-box падает сам —
//! переводим в `Error` и снимаем системный прокси.

use crate::models::{validate_tls, ConnectionState, Mode, Outbound};
use crate::{config, elevation, profiles, settings, stats, storage, sysproxy};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_shell::process::{CommandChild, CommandEvent};
use tauri_plugin_shell::ShellExt;

/// Порт локального mixed-inbound по умолчанию (fallback; desktop выбирает
/// случайный порт на каждую сессию — см. [`SessionPorts`]).
pub const LOCAL_PORT: u16 = 2080;
/// Порт локального SOCKS5 у awg-shim по умолчанию (fallback; desktop — сессия).
pub const SHIM_PORT: u16 = 2081;
/// Порт локального SOCKS5 у Xray-шима в TUN по умолчанию (fallback).
pub const XRAY_SHIM_PORT: u16 = 2082;
/// Файл с портами прошлой сессии: нужен, чтобы на старте отличить «зависший»
/// системный прокси UniGate (случайный порт) от чужого локального прокси.
const SESSION_FILE: &str = "session.json";
/// Конфиг для awg-shim (тот же .conf, что у legacy-движка, но своё имя файла).
const SHIM_CONF: &str = "awg-shim.conf";
const XRAY_TUN_CONF: &str = "xray-tun-config.json";
const RUNNING_CONFIG: &str = "running-config.json";
const EVENT: &str = "connection-state";
const GEOIP_RU_FILE: &str = "geoip-ru.srs";
const GEOIP_RU_URL: &str =
    "https://raw.githubusercontent.com/SagerNet/sing-geoip/rule-set/geoip-ru.srs";
const GEOIP_REFRESH_AFTER: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);
static GEOIP_UPDATE_ATTEMPTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// Имя AmneziaWG-тоннеля (= имя .conf без расширения) для /installtunnelservice.
/// Только Windows: на macOS движок (awg-quick) адресуется путём к `.conf`.
#[cfg(target_os = "windows")]
const AWG_TUNNEL: &str = "UniGate";
const AWG_CONF: &str = "UniGate.conf";
/// macOS TUN: единого «перезапуска с UAC» нет, поэтому sing-box поднимаем от root
/// через osascript (нативный запрос пароля). Управляем им «сигнальным» файлом:
/// GUI создаёт его перед запуском, а при отключении удаляет — root-watcher внутри
/// той же привилегированной сессии убивает sing-box (disconnect без пароля).
#[cfg(target_os = "macos")]
const TUN_SENTINEL: &str = "tun-run.lock";
/// macOS AmneziaWG без root-приложения: тот же сигнальный механизм, что и у TUN
/// (awg-quick up от root через osascript + root-watcher, снимающий тоннель при
/// удалении файла — disconnect без повторного пароля).
#[cfg(target_os = "macos")]
const AWG_SENTINEL: &str = "awg-run.lock";

#[derive(Default)]
pub struct ConnState {
    /// sing-box (proxy/tun).
    child: Option<CommandChild>,
    /// активный AmneziaWG-тоннель (имя сервиса), если поднят legacy-движок.
    awg_tunnel: Option<String>,
    /// Локальный SOCKS5-помощник sing-box: awg-shim или Xray.
    shim: Option<std::process::Child>,
    /// PID sing-box, запущенного от root на macOS в TUN-режиме (управляется
    /// сигнальным файлом, не через CommandChild).
    #[cfg(target_os = "macos")]
    tun_root_pid: Option<u32>,
    /// Порты локальных слушателей текущей сессии (нужны `local_proxy_addr`).
    ports: SessionPorts,
    state: ConnectionState,
}

/// Порты локальных слушателей текущей сессии (desktop). Каждый `connect`
/// выбирает новые свободные порты в 20000..60000: неавторизованный
/// mixed-inbound и Clash API не должны жить на well-known 2080/9090, а
/// парольные шимы — на 2081/2082. Порты остаются только на loopback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionPorts {
    /// mixed-inbound sing-box (proxy mode) или SOCKS5 Xray (XHTTP/XDRIVE).
    pub local: u16,
    /// Clash API sing-box (статистика).
    pub clash: u16,
    /// SOCKS5 awg-shim (AmneziaWG через sing-box).
    pub shim: u16,
    /// SOCKS5 Xray-шима в TUN (XHTTP/XDRIVE).
    pub xray_shim: u16,
    /// metrics Xray (только proxy-mode Xray; у его метрик нет авторизации).
    pub xray_metrics: u16,
}

impl Default for SessionPorts {
    fn default() -> Self {
        Self {
            local: LOCAL_PORT,
            clash: config::CLASH_API_PORT,
            shim: SHIM_PORT,
            xray_shim: XRAY_SHIM_PORT,
            xray_metrics: 0,
        }
    }
}

impl SessionPorts {
    /// Выбирает случайные непересекающиеся порты на текущую сессию.
    pub fn allocate() -> Self {
        let mut used: Vec<u16> = Vec::with_capacity(5);
        let mut next = || unique_port(&mut used);
        Self {
            local: next(),
            clash: next(),
            shim: next(),
            xray_shim: next(),
            xray_metrics: next(),
        }
    }
}

/// Случайный высокий порт, которого ещё нет в `used` (bind-probe в
/// `random_high_port` уже гарантирует, что порт свободен прямо сейчас).
fn unique_port(used: &mut Vec<u16>) -> u16 {
    loop {
        let port = random_high_port();
        if !used.contains(&port) {
            used.push(port);
            return port;
        }
    }
}

pub struct Connection(pub Mutex<ConnState>);

#[cfg(target_os = "windows")]
fn terminate_windows_process(pid: u32, name: &str) -> Result<(), String> {
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0,
        },
        System::Threading::{
            OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
            PROCESS_TERMINATE,
        },
    };

    const WAIT_TIMEOUT_MS: u32 = 5_000;
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid) };
    if handle.is_null() {
        let code = unsafe { GetLastError() };
        // Процесс мог успеть завершиться между чтением PID и OpenProcess.
        return if code == ERROR_INVALID_PARAMETER {
            Ok(())
        } else {
            Err(format!("не удалось открыть процесс {name} (код {code})"))
        };
    }
    if unsafe { WaitForSingleObject(handle, 0) } != WAIT_OBJECT_0
        && unsafe { TerminateProcess(handle, 1) } == 0
    {
        let code = unsafe { GetLastError() };
        // Другой обработчик мог завершить процесс после первой проверки.
        // Windows возвращает ACCESS_DENIED для уже завершённого процесса.
        let exited = code == ERROR_ACCESS_DENIED
            && unsafe { WaitForSingleObject(handle, WAIT_TIMEOUT_MS) } == WAIT_OBJECT_0;
        unsafe { CloseHandle(handle) };
        return if exited {
            Ok(())
        } else {
            Err(format!("не удалось завершить {name} (код {code})"))
        };
    }
    let result = unsafe { WaitForSingleObject(handle, WAIT_TIMEOUT_MS) };
    unsafe { CloseHandle(handle) };
    if result == WAIT_OBJECT_0 {
        Ok(())
    } else {
        Err(format!("{name} не завершился за 5 секунд"))
    }
}

impl Connection {
    pub fn new() -> Self {
        Self(Mutex::new(ConnState::default()))
    }
}

/// На старте: если мы (ещё) не подключены, а системный прокси указывает на наш
/// локальный порт — значит остался после нештатного выхода/краха. Снимаем его,
/// чтобы не сломать пользователю интернет мёртвым прокси.
///
/// Порт теперь случайный, поэтому источник истины — `session.json` (пишется
/// перед включением прокси). Если файла нет (краш до записи или старая версия
/// с фиксированным 2080), ориентируемся на loopback-хост И «наш» порт
/// (сессионный диапазон/legacy) — чужой локальный прокси не трогаем.
pub fn reconcile_startup(app: &AppHandle) {
    let stale = match read_session_ports(app) {
        Some(ports) => sysproxy::is_enabled_for(ports.local),
        None => sysproxy::is_local_proxy(),
    };
    if stale {
        let _ = sysproxy::disable();
    }
    clear_session_ports(app);
    kill_orphan_xray(app);
    // macOS: убираем «застрявшие» сигнальные файлы после жёсткого краша GUI —
    // тогда оставшийся root-watcher (если жив) сам завершит sing-box/awg-тоннель.
    #[cfg(target_os = "macos")]
    for sentinel in [TUN_SENTINEL, AWG_SENTINEL] {
        if let Ok(sent) = storage::path(app, sentinel) {
            let _ = std::fs::remove_file(sent);
        }
    }
    // macOS: если каталог настроек создавался под sudo — чиним владельца,
    // иначе обычный (не-root) запуск не может ничего сохранять.
    #[cfg(target_os = "macos")]
    heal_config_dir_ownership(app);
}

/// Порты прошлой сессии с диска (`None` — файла нет/битый). Нужны только для
/// реконсиляции системного прокси: сравнить его порт с последним нашим.
fn read_session_ports(app: &AppHandle) -> Option<SessionPorts> {
    let path = storage::path(app, SESSION_FILE).ok()?;
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<SessionPorts>(&raw)
        .ok()
        .filter(|ports| ports.local != 0)
}

/// Запоминает порты сессии ДО включения системного прокси: если приложение
/// упадёт, следующий запуск снимет прокси именно с этого порта.
fn write_session_ports(app: &AppHandle, ports: &SessionPorts) {
    if let Err(e) = storage::write_json(app, SESSION_FILE, ports) {
        eprintln!("[session] не удалось сохранить порты сессии: {e}");
    }
}

fn clear_session_ports(app: &AppHandle) {
    if let Ok(path) = storage::path(app, SESSION_FILE) {
        let _ = std::fs::remove_file(path);
    }
}

/// macOS: после запуска приложения через `sudo` файлы в App Support остаются
/// root-owned — обычный запуск не может сохранять настройки/профили и создавать
/// сигнальные файлы (и пользователь вынужден снова запускать от админа).
/// Обнаруживаем это и чиним владельца одним запросом пароля.
#[cfg(target_os = "macos")]
fn heal_config_dir_ownership(app: &AppHandle) {
    use std::os::unix::fs::MetadataExt;
    if elevation::is_elevated() {
        return;
    }
    let Ok(probe) = storage::path(app, ".rw-probe") else { return };
    let Some(dir) = probe.parent().map(|d| d.to_path_buf()) else { return };

    let uid = unsafe { libc::getuid() };
    let dir_broken = match std::fs::write(&probe, b"") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            false
        }
        Err(e) => e.kind() == std::io::ErrorKind::PermissionDenied,
    };
    // отдельные root-owned файлы при user-owned каталоге (запускали sudo ПОСЛЕ
    // обычных запусков): write_json переживёт (rename), а копирование geoip и
    // лог ядра — нет, поэтому тоже чиним
    let files_broken = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .any(|e| e.metadata().map(|m| m.uid() != uid).unwrap_or(false))
        })
        .unwrap_or(false);
    if !dir_broken && !files_broken {
        return;
    }

    let gid = unsafe { libc::getgid() };
    let q = dir.to_string_lossy().replace('\'', "'\\''");
    if let Err(e) = elevation::osascript_admin(&format!("/usr/sbin/chown -R {uid}:{gid} '{q}'")) {
        eprintln!("не удалось починить владельца каталога настроек: {e}");
    }
}

/// Снимает прокси, убивает sing-box и снимает AmneziaWG-тоннель.
/// Вызывается при выходе из приложения (best-effort).
pub fn cleanup(app: &AppHandle) {
    let (child, awg, shim) = if let Some(conn) = app.try_state::<Connection>() {
        if let Ok(mut guard) = conn.0.lock() {
            let t = (guard.child.take(), guard.awg_tunnel.take(), guard.shim.take());
            guard.state = ConnectionState::Disconnected;
            t
        } else {
            (None, None, None)
        }
    } else {
        (None, None, None)
    };

    if let Some(child) = child {
        #[cfg(target_os = "windows")]
        let _ = terminate_windows_process(child.pid(), "sing-box");
        #[cfg(not(target_os = "windows"))]
        let _ = child.kill();
    }
    if let Some(mut shim) = shim {
        let _ = shim.kill();
        let _ = shim.wait();
    }
    forget_xray_pid(app);
    if let Some(handle) = awg {
        if let Err(e) = awg_tunnel_down(app, &handle) {
            eprintln!("не удалось снять AmneziaWG-тоннель: {e}");
        }
    }
    // macOS TUN: удаляем сигнальный файл — root-watcher (переживёт выход GUI) убьёт sing-box
    #[cfg(target_os = "macos")]
    if let Ok(sent) = storage::path(app, TUN_SENTINEL) {
        let _ = std::fs::remove_file(sent);
    }
    // Конфиг Xray (XDRIVE) содержит Google-секреты — убираем при выходе.
    if let Ok(path) = storage::path(app, XRAY_TUN_CONF) {
        let _ = std::fs::remove_file(path);
    }
    // Конфиг awg-shim (приватный ключ) и рабочий конфиг sing-box
    // (running-config.json содержит пароли профиля) после выхода не нужны.
    for file in [SHIM_CONF, RUNNING_CONFIG] {
        if let Ok(path) = storage::path(app, file) {
            let _ = std::fs::remove_file(path);
        }
    }
    let _ = sysproxy::disable();
    clear_session_ports(app);
}

/// Путь к amneziawg.exe. ВАЖНО: запускаем именно ту копию, рядом с которой лежит
/// `wintun.dll` — иначе сервис тоннеля не создаст Wintun-адаптер (exit 3).
/// В dev это `src-tauri/binaries`, а НЕ `target/debug` (куда Tauri кладёт копию
/// sidecar без wintun.dll).
#[cfg(target_os = "windows")]
fn awg_exe() -> Option<std::path::PathBuf> {
    const TRIPLE: &str = "amneziawg-x86_64-pc-windows-msvc.exe";
    const PLAIN: &str = "amneziawg.exe";
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    // dev: рядом с wintun.dll
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("binaries").join(TRIPLE));
        candidates.push(cwd.join("src-tauri").join("binaries").join(TRIPLE));
    }
    // prod: рядом с основным exe (туда бандлится и wintun.dll)
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(TRIPLE));
            candidates.push(dir.join(PLAIN));
        }
    }
    candidates.into_iter().find(|p| p.exists())
}

/// Находит файл в каталоге binaries (dev: src-tauri/binaries; prod: рядом с exe
/// или в resources/).
fn binaries_file(name: &str) -> Option<std::path::PathBuf> {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("binaries").join(name));
        candidates.push(cwd.join("src-tauri").join("binaries").join(name));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(name));
            candidates.push(dir.join("resources").join(name));
            // macOS .app: exe лежит в Contents/MacOS, а bundle.resources Tauri
            // кладёт в Contents/Resources — без этого кандидата установленное
            // приложение не находило geoip-ru.srs и RU-обход молча отключался
            #[cfg(target_os = "macos")]
            if let Some(contents) = dir.parent() {
                candidates.push(contents.join("Resources").join(name));
            }
        }
    }
    candidates.into_iter().find(|p| p.exists())
}

/// Путь к awg-shim — userspace AmneziaWG, торчащий локальным SOCKS5
/// (Windows: scripts/build-awg-shim.ps1; macOS: scripts/fetch-awg-macos.sh).
/// В prod externalBin кладёт его в каталог исполняемых файлов без triple-суффикса.
fn awg_shim_exe() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "windows")]
    {
        binaries_file("awg-shim-x86_64-pc-windows-msvc.exe")
            .or_else(|| binaries_file("awg-shim.exe"))
    }
    #[cfg(target_os = "macos")]
    {
        const NAMES: [&str; 3] = [
            "awg-shim-aarch64-apple-darwin",
            "awg-shim-x86_64-apple-darwin",
            "awg-shim",
        ];
        NAMES.into_iter().find_map(binaries_file)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        None
    }
}

/// Путь к Xray (XHTTP). В prod externalBin кладёт его рядом с exe без triple.
fn xray_exe() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "windows")]
    const NAMES: &[&str] = &["xray-x86_64-pc-windows-msvc.exe", "xray.exe"];
    #[cfg(target_os = "macos")]
    const NAMES: &[&str] = &["xray-aarch64-apple-darwin", "xray-x86_64-apple-darwin", "xray"];
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    const NAMES: &[&str] = &[];
    NAMES.iter().copied().find_map(binaries_file)
}

/// Ждёт, пока на 127.0.0.1:`port` начнут принимать TCP. `alive` вызывается
/// перед каждой попыткой: false = процесс умер, ждать бессмысленно.
async fn wait_tcp_ready(
    port: u16,
    timeout: std::time::Duration,
    mut alive: impl FnMut() -> bool,
) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    while alive() && tokio::time::Instant::now() < deadline {
        if tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    }
    false
}

/// PID Xray-помощника на диске: у Xray нет stdin-сторожа, как у awg-shim,
/// поэтому после краха UniGate он остаётся жить и держит порт шима.
/// На старте/перед подключением такой «сирота» добивается по PID-файлу.
const XRAY_PID_FILE: &str = "xray-shim.pid";

fn forget_xray_pid(app: &AppHandle) {
    if let Ok(path) = storage::path(app, XRAY_PID_FILE) {
        let _ = std::fs::remove_file(path);
    }
}

/// Имя исполняемого файла процесса (для проверки, что PID не переиспользован).
#[cfg(target_os = "windows")]
fn process_image_name(pid: u32) -> Option<String> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) };
    unsafe { CloseHandle(handle) };
    (ok != 0).then(|| String::from_utf16_lossy(&buf[..len as usize]))
}

#[cfg(unix)]
fn process_image_name(pid: u32) -> Option<String> {
    let out = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "comm="])
        .output()
        .ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!name.is_empty()).then_some(name)
}

/// Добивает Xray-помощник, оставшийся от прошлой (аварийно завершённой) сессии.
fn kill_orphan_xray(app: &AppHandle) {
    let Ok(path) = storage::path(app, XRAY_PID_FILE) else { return };
    let Some(pid) = std::fs::read_to_string(&path).ok().and_then(|s| s.trim().parse::<u32>().ok()) else {
        let _ = std::fs::remove_file(&path);
        return;
    };
    let _ = std::fs::remove_file(&path);
    let is_xray = process_image_name(pid).is_some_and(|name| {
        std::path::Path::new(&name)
            .file_name()
            .is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().starts_with("xray"))
    });
    if !is_xray {
        return;
    }
    #[cfg(target_os = "windows")]
    let _ = terminate_windows_process(pid, "Xray");
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
}

async fn start_xray_shim(
    app: &AppHandle,
    cfg: &serde_json::Value,
    port: u16,
) -> Result<std::process::Child, String> {
    let exe = xray_exe().ok_or("Xray не найден рядом с UniGate")?;
    // Конфиг XDRIVE содержит Google-секреты — пишем с правами 0600 (Unix).
    storage::write_secret(app, XRAY_TUN_CONF, cfg)?;
    let path = storage::path(app, XRAY_TUN_CONF)?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("run").arg("-c").arg(&path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let result = async {
        let mut child = cmd.spawn().map_err(|e| format!("не удалось запустить Xray: {e}"))?;
        if let Ok(pid_path) = storage::path(app, XRAY_PID_FILE) {
            let _ = std::fs::write(pid_path, child.id().to_string());
        }
        let ready = wait_tcp_ready(port, std::time::Duration::from_secs(3), || {
            matches!(child.try_wait(), Ok(None))
        })
        .await;
        if ready {
            Ok(child)
        } else {
            let _ = child.kill();
            let _ = child.wait();
            forget_xray_pid(app);
            Err("Xray не открыл локальный прокси для TUN".to_string())
        }
    }.await;
    let _ = std::fs::remove_file(path);
    result
}

/// Запускает awg-shim: пишет .conf, стартует процесс со stdin-пайпом (умер
/// UniGate → закрылся пайп → шим выходит сам) и ждёт строку `READY` — к этому
/// моменту endpoint разрезолвлен и SOCKS5 слушает. Ошибка старта — из stderr.
async fn start_awg_shim(
    app: &AppHandle,
    conf: &str,
    password: &str,
    port: u16,
) -> Result<std::process::Child, String> {
    let exe = awg_shim_exe().ok_or("awg-shim не найден рядом с приложением")?;
    // .conf содержит приватный ключ — пишем атомарно с правами 0600 (Unix).
    let conf_path = storage::write_text_secret(app, SHIM_CONF, conf)?;

    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("--conf")
        .arg(&conf_path)
        .arg("--listen")
        .arg(format!("127.0.0.1:{port}"))
        .arg("--require-auth")
        .env("UNIGATE_AWG_SHIM_PASSWORD", password)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("не удалось запустить awg-shim: {e}"))?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let ready = tauri::async_runtime::spawn_blocking(move || {
        use std::io::{BufRead, BufReader, Read};
        let mut line = String::new();
        if let Some(out) = stdout {
            let _ = BufReader::new(out).read_line(&mut line);
        }
        if line.starts_with("READY") {
            return Ok(());
        }
        // stdout закрылся без READY — шим упал на старте, причина в stderr
        let mut err = String::new();
        if let Some(mut se) = stderr {
            let _ = se.read_to_string(&mut err);
        }
        let lines: Vec<&str> = err.trim().lines().collect();
        let tail = lines[lines.len().saturating_sub(3)..].join("\n");
        Err(if tail.is_empty() { line.trim().to_string() } else { tail })
    });
    let result = match tokio::time::timeout(std::time::Duration::from_secs(10), ready).await {
        Ok(Ok(Ok(()))) => Ok(child),
        Ok(Ok(Err(msg))) => {
            let _ = child.kill();
            Err(format!("awg-shim не запустился: {msg}"))
        }
        _ => {
            let _ = child.kill();
            Err("awg-shim не ответил за 10 секунд".into())
        }
    };
    // Шим читает .conf один раз при старте (READY = endpoint уже разрезолвлен),
    // поэтому держать файл с приватным ключом на диске дальше незачем.
    let _ = std::fs::remove_file(&conf_path);
    result
}

/// Доступен ли awg-shim: AmneziaWG тогда идёт через sing-box (split-tunneling
/// и статистика работают). Иначе — legacy-движок, полный туннель.
#[tauri::command]
pub fn awg_shim_available() -> bool {
    awg_shim_exe().is_some()
}

/// Убивает awg-shim, если он ещё запущен (best-effort).
fn kill_shim(app: &AppHandle) {
    if let Some(conn) = app.try_state::<Connection>() {
        if let Ok(mut guard) = conn.0.lock() {
            if let Some(mut shim) = guard.shim.take() {
                let _ = shim.kill();
            }
        }
    }
    // .conf шима содержит приватный ключ — на диске он не нужен.
    if let Ok(path) = storage::path(app, SHIM_CONF) {
        let _ = std::fs::remove_file(path);
    }
    forget_xray_pid(app);
}

fn valid_geoip(bytes: &[u8]) -> bool {
    // sing-box rule-set binary: magic `SRS` + version. Ограничения
    // отсекают HTML-ошибку GitHub и случайно обрезанную загрузку.
    (10_000..=1_000_000).contains(&bytes.len()) && bytes.starts_with(b"SRS\x01")
}

fn valid_geoip_file(path: &std::path::Path) -> bool {
    std::fs::read(path)
        .map(|bytes| valid_geoip(&bytes))
        .unwrap_or(false)
}

fn geoip_is_fresh(path: &std::path::Path) -> bool {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .map(|age| age < GEOIP_REFRESH_AFTER)
        .unwrap_or(false)
}

/// Заменяет кэш через готовый temp-файл. На Windows `rename` не
/// перезаписывает цель, поэтому держим backup до успешной замены.
fn replace_geoip(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("srs.tmp");
    std::fs::write(&tmp, bytes)
        .map_err(|e| format!("не удалось записать {}: {e}", tmp.display()))?;
    if !valid_geoip_file(&tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err("загруженный geoip-ru.srs не прошёл проверку".into());
    }

    #[cfg(target_os = "windows")]
    if path.exists() {
        let backup = path.with_extension("srs.bak");
        let _ = std::fs::remove_file(&backup);
        std::fs::rename(path, &backup)
            .map_err(|e| format!("не удалось подготовить замену geoip: {e}"))?;
        if let Err(e) = std::fs::rename(&tmp, path) {
            let _ = std::fs::rename(&backup, path);
            return Err(format!("не удалось заменить geoip: {e}"));
        }
        let _ = std::fs::remove_file(backup);
        return Ok(());
    }

    std::fs::rename(&tmp, path)
        .map_err(|e| format!("не удалось установить geoip: {e}"))
}

/// Возвращает читаемую ядром копию GeoIP из app config dir.
/// Раз в сутки пытаемся обновить её до актуальной SagerNet; при любой
/// ошибке остаётся прежний кэш или встроенная в приложение база.
/// Заодно это снимает macOS TCC-проблему с проектом на Desktop.
async fn prepare_geoip(app: &AppHandle) -> Option<String> {
    let cache = storage::path(app, GEOIP_RU_FILE).ok();
    let cached_valid = cache.as_deref().map(valid_geoip_file).unwrap_or(false);

    let stale = !cached_valid || !cache.as_deref().map(geoip_is_fresh).unwrap_or(false);
    // Если GitHub недоступен, не задерживаем каждый reconnect
    // в том же запуске приложения; новая попытка будет после перезапуска.
    let should_refresh = stale
        && !GEOIP_UPDATE_ATTEMPTED.swap(true, std::sync::atomic::Ordering::Relaxed);
    if should_refresh {
        let download = async {
            let client = reqwest::Client::builder()
                .user_agent("UniGate")
                .timeout(std::time::Duration::from_secs(6))
                .build()
                .map_err(|e| format!("http-клиент geoip: {e}"))?;
            let response = client
                .get(GEOIP_RU_URL)
                .send()
                .await
                .map_err(|e| format!("загрузка geoip: {e}"))?;
            if !response.status().is_success() {
                return Err(format!("geoip вернул статус {}", response.status()));
            }
            let bytes = response
                .bytes()
                .await
                .map_err(|e| format!("чтение geoip: {e}"))?;
            if !valid_geoip(&bytes) {
                return Err("ответ geoip не похож на sing-box rule-set".to_string());
            }
            Ok::<_, String>(bytes)
        }
        .await;

        match (download, cache.as_deref()) {
            (Ok(bytes), Some(path)) => {
                if let Err(e) = replace_geoip(path, &bytes) {
                    eprintln!("[geoip] {e}");
                }
            }
            (Err(e), _) => eprintln!("[geoip] {e}; используем локальную базу"),
            _ => {}
        }
    }

    if let Some(path) = cache.filter(|path| valid_geoip_file(path)) {
        return Some(path.to_string_lossy().into_owned());
    }
    let bundled = binaries_file(GEOIP_RU_FILE).filter(|path| valid_geoip_file(path));
    if bundled.is_none() {
        eprintln!("geoip-ru.srs не найден — RU-обход не будет применён");
    }
    bundled.map(|path| path.to_string_lossy().into_owned())
}

fn parse_vpn_route_prefixes(output: &str) -> Vec<String> {
    let mut routes = Vec::new();
    for prefix in output.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let Some((ip, bits)) = prefix.split_once('/') else {
            continue;
        };
        let Ok(ip) = ip.parse::<std::net::Ipv4Addr>() else {
            continue;
        };
        let Ok(bits) = bits.parse::<u8>() else {
            continue;
        };
        // Не отдаём второму VPN default/half-default: обычный
        // интернет должен остаться за UniGate. Не исключаем также
        // loopback/multicast и служебную benchmark-сеть нашего TUN.
        let octets = ip.octets();
        if !(8..=32).contains(&bits)
            || ip.is_loopback()
            || ip.is_multicast()
            || (octets[0] == 198 && matches!(octets[1], 18 | 19))
        {
            continue;
        }
        let value = format!("{ip}/{bits}");
        if !routes.contains(&value) {
            routes.push(value);
        }
    }
    routes
}

/// Конкретные IPv4-сети активных сторонних VPN-адаптеров.
/// Имя самого подключения может быть любым; ищем также типичные
/// описания драйверов OpenVPN/WireGuard/корпоративных VPN.
#[cfg(target_os = "windows")]
fn detect_other_vpn_routes() -> Vec<String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let script = r#"
$pattern = '(?i)(openvpn|wireguard|wintun|tap-windows|\bdco\b|tailscale|zerotier|amnezia|anyconnect|fortinet|forticlient|globalprotect|pulse secure|juniper|sonicwall|check point|zscaler|netmotion|vpn|wan miniport.*(ikev2|l2tp|pptp|sstp))'
$indexes = @(Get-NetAdapter -IncludeHidden -ErrorAction SilentlyContinue |
  Where-Object { $_.Status -eq 'Up' -and $_.Name -ne 'tun0' -and ($_.Name -match $pattern -or $_.InterfaceDescription -match $pattern) } |
  Select-Object -ExpandProperty ifIndex)
if ($indexes.Count -gt 0) {
  Get-NetRoute -AddressFamily IPv4 -ErrorAction SilentlyContinue |
    Where-Object { $_.State -eq 'Alive' -and $indexes -contains $_.InterfaceIndex } |
    Select-Object -ExpandProperty DestinationPrefix -Unique
}
"#;
    let output = std::process::Command::new("powershell.exe")
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    match output {
        Ok(output) if output.status.success() => {
            parse_vpn_route_prefixes(&String::from_utf8_lossy(&output.stdout))
        }
        Ok(output) => {
            eprintln!(
                "[vpn-compat] не удалось прочитать маршруты: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
            Vec::new()
        }
        Err(e) => {
            eprintln!("[vpn-compat] не удалось запустить аудит маршрутов: {e}");
            Vec::new()
        }
    }
}

/// Путь к бинарнику sing-box для ПРЯМОГО запуска (не через Tauri-sidecar).
/// Нужно на macOS в TUN-режиме, где sing-box поднимается от root через osascript.
/// dev: `src-tauri/binaries/sing-box-<triple>`; prod: рядом с exe (`sing-box`).
#[cfg(target_os = "macos")]
fn singbox_path() -> Option<std::path::PathBuf> {
    const NAMES: [&str; 3] = [
        "sing-box-aarch64-apple-darwin",
        "sing-box-x86_64-apple-darwin",
        "sing-box",
    ];
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.join("binaries"));
        dirs.push(cwd.join("src-tauri").join("binaries"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            dirs.push(dir.to_path_buf());
            dirs.push(dir.join("resources"));
            // установленный macOS bundle: executable = Contents/MacOS/unigate,
            // ресурсы Tauri = Contents/Resources
            if let Some(contents) = dir.parent() {
                dirs.push(contents.join("Resources"));
            }
        }
    }
    for d in dirs {
        for n in NAMES {
            let p = d.join(n);
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
}

/// Запускает sing-box от root через osascript (нативный запрос пароля админа).
/// Возвращает PID. В той же привилегированной сессии стартует root-watcher: он
/// убьёт sing-box, как только исчезнет сигнальный файл `sentinel` — это даёт
/// отключение без повторного запроса пароля (GUI просто удаляет файл).
#[cfg(target_os = "macos")]
fn spawn_singbox_root(
    singbox: &std::path::Path,
    cfg: &std::path::Path,
    log: &std::path::Path,
    sentinel: &std::path::Path,
) -> Result<u32, String> {
    // экранирование одинарных кавычек для sh: ' -> '\''
    let q = |p: &std::path::Path| p.to_string_lossy().replace('\'', "'\\''");
    let shell = format!(
        "'{sb}' run -c '{cfg}' > '{log}' 2>&1 & SB=$!; echo $SB; \
         ( while kill -0 $SB 2>/dev/null && [ -e '{sent}' ]; do sleep 0.3; done; \
           kill $SB 2>/dev/null ) >/dev/null 2>&1 &",
        sb = q(singbox),
        cfg = q(cfg),
        log = q(log),
        sent = q(sentinel),
    );
    let out = elevation::osascript_admin(&shell)?;
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u32>()
        .map_err(|_| "не удалось получить PID sing-box (root)".to_string())
}

/// Случайный свободный порт в диапазоне 20000..60000 (bind-probe).
/// Нужен для metrics Xray: у его HTTP-эндпоинта нет авторизации, поэтому
/// фиксированный порт был бы доступен любому локальному процессу.
fn random_high_port() -> u16 {
    use std::hash::{BuildHasher, Hasher};
    for _ in 0..32 {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u64(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0),
        );
        let port = 20_000 + (hasher.finish() % 40_000) as u16;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    // Крайний случай — свободный эфемерный порт от ядра (вне нашего диапазона,
    // но лучше, чем фиксированный).
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .and_then(|listener| listener.local_addr())
        .map(|addr| addr.port())
        .unwrap_or(20_000)
}

/// Ждёт освобождения локального порта (проверка bind'ом), poll 150 мс.
/// true — порт свободен; false — так и не освободился за timeout.
async fn wait_port_free(port: u16, timeout: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        // bind тут же закрываем — нам нужен только факт доступности порта
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }
}

/// Последние строки лога ядра (`sing-box.log`) — чтобы показать причину падения
/// в сообщении об ошибке, а не только «завершился с кодом N».
fn log_tail(app: &AppHandle, max_lines: usize) -> Option<String> {
    let path = storage::path(app, "sing-box.log").ok()?;
    let text = std::fs::read_to_string(path).ok()?;
    let mut lines: Vec<&str> = text.lines().rev().take(max_lines).collect();
    lines.reverse();
    if lines.is_empty() {
        return None;
    }
    Some(lines.join("\n"))
}

/// true, если процесс с данным PID жив. `kill -0` от пользователя к root-процессу
/// возвращает EPERM — это тоже «жив»; окончательно мёртв только ESRCH.
#[cfg(target_os = "macos")]
fn pid_alive(pid: u32) -> bool {
    if unsafe { libc::kill(pid as i32, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Запускает amneziawg.exe напрямую (как в консоли — без перенаправления stdio
/// и CREATE_NO_WINDOW, иначе GUI-exe не стартует сервис тоннеля).
#[cfg(target_os = "windows")]
fn run_awg(args: &[&str]) -> Result<(), String> {
    let exe = awg_exe().ok_or("amneziawg.exe не найден рядом с приложением")?;
    let status = std::process::Command::new(&exe)
        .args(args)
        .status()
        .map_err(|e| format!("не удалось запустить amneziawg: {e}"))?;
    if !status.success() {
        return Err(format!("amneziawg завершился с кодом {:?}", status.code()));
    }
    Ok(())
}

/// Каталог с движком AmneziaWG для macOS: `amneziawg-go` (userspace-датапас) +
/// `awg` (UAPI-конфигуратор) + `awg-quick` (bash-обёртка, поднимает utun+адреса+
/// маршруты+DNS из `.conf`). Prebuilt-бинарников нет — собираются из исходников,
/// см. scripts/fetch-awg-macos.sh; в dev кладутся в `src-tauri/binaries`.
#[cfg(target_os = "macos")]
fn awg_engine_dir() -> Option<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.join("binaries"));
        dirs.push(cwd.join("src-tauri").join("binaries"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            dirs.push(dir.to_path_buf());
            dirs.push(dir.join("resources"));
            if let Some(contents) = dir.parent() {
                dirs.push(contents.join("Resources"));
            }
        }
    }
    dirs.into_iter().find(|d| {
        d.join("amneziawg-go").exists() && d.join("awg").exists() && d.join("awg-quick").exists()
    })
}

/// macOS: `awg-quick up|down <conf>` от root. PATH дополняем каталогом движка,
/// чтобы awg-quick нашёл `awg` и userspace-реализацию (`amneziawg-go`).
#[cfg(target_os = "macos")]
fn run_awg_quick(action: &str, conf: &str) -> Result<(), String> {
    let dir = awg_engine_dir()
        .ok_or("движок AmneziaWG (amneziawg-go/awg/awg-quick) не найден рядом с приложением")?;
    let path_env = match std::env::var("PATH") {
        Ok(p) => format!("{}:{}", dir.display(), p),
        Err(_) => format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", dir.display()),
    };
    let status = std::process::Command::new("bash")
        .arg(dir.join("awg-quick"))
        .arg(action)
        .arg(conf)
        .env("PATH", path_env)
        .env("WG_QUICK_USERSPACE_IMPLEMENTATION", "amneziawg-go")
        .status()
        .map_err(|e| format!("не удалось запустить awg-quick: {e}"))?;
    if !status.success() {
        return Err(format!("awg-quick {action} завершился с кодом {:?}", status.code()));
    }
    Ok(())
}

/// true, если у системы есть реальный IPv6-маршрут по умолчанию.
/// `route -n get -inet6 default` возвращает 0 даже при отсутствии маршрута
/// («not in table» уходит в stderr) — поэтому смотрим на stdout: у найденного
/// маршрута там есть строка `interface: enX`.
#[cfg(target_os = "macos")]
fn has_ipv6_route() -> bool {
    std::process::Command::new("route")
        .args(["-n", "get", "-inet6", "default"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("interface:"))
        .unwrap_or(false)
}

/// Windows: то же самое через `route print -6`. Локализованы только заголовки
/// таблицы, сами Destination/Gateway — нет, поэтому ищем токен `::/0` и
/// проверяем, что за ним есть gateway (иначе это «обрубок» строки).
/// `Get-NetRoute` не берём: powershell.exe поднимается сотни миллисекунд и
/// может быть ограничен политикой ExecutionPolicy (вызов идёт до старта ядра,
/// на пути подключения). `route.exe` — нативный и мгновенный.
#[cfg(target_os = "windows")]
fn has_ipv6_route() -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Ok(output) = std::process::Command::new("route")
        .args(["print", "-6"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return false;
    };
    String::from_utf8_lossy(&output.stdout).lines().any(|line| {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        tokens
            .iter()
            .position(|token| *token == "::/0")
            .is_some_and(|at| at + 1 < tokens.len())
    })
}

/// Разбирает ответ Cloudflare/Google DoH JSON (`application/dns-json`).
/// Берём только `Answer[]` с типом A/AAAA; адреса дедуплицируются, IPv4
/// идут первыми (DNS-стратегия ядра — `ipv4_only`). Невалидный JSON/поля
/// игнорируются без ошибки.
fn parse_doh_answers(body: &str) -> Vec<std::net::IpAddr> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let Some(answers) = value.get("Answer").and_then(|answer| answer.as_array()) else {
        return Vec::new();
    };
    let mut v4: Vec<std::net::IpAddr> = Vec::new();
    let mut v6: Vec<std::net::IpAddr> = Vec::new();
    for answer in answers {
        let (Some(record_type), Some(data)) = (
            answer.get("type").and_then(|value| value.as_u64()),
            answer.get("data").and_then(|value| value.as_str()),
        ) else {
            continue;
        };
        let Ok(ip) = data.parse::<std::net::IpAddr>() else {
            continue; // CNAME и прочее
        };
        let bucket = match (record_type, ip) {
            (1, std::net::IpAddr::V4(_)) => &mut v4,
            (28, std::net::IpAddr::V6(_)) => &mut v6,
            _ => continue,
        };
        if !bucket.contains(&ip) {
            bucket.push(ip);
        }
    }
    v4.extend(v6);
    v4
}

/// Порядок DoH-серверов: случайная ротация IP-литералов, чтобы один
/// заблокированный/фильтрующий резолвер не блокировал весь предрезолв.
fn doh_order() -> [&'static str; 3] {
    use std::hash::{BuildHasher, Hasher};
    const DOH: [&str; 3] = ["1.1.1.1", "8.8.8.8", "77.88.8.8"];
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0),
    );
    let start = (hasher.finish() as usize) % DOH.len();
    [DOH[start], DOH[(start + 1) % DOH.len()], DOH[(start + 2) % DOH.len()]]
}

/// URL DoH-запроса (JSON API). Домен сервера — недоверенный ввод (импорт
/// ссылки/подписки), поэтому в query он попадает только percent-encoded.
fn doh_url(resolver: &str, host: &str, record_type: &str) -> String {
    let encoded_host: String = url::form_urlencoded::byte_serialize(host.as_bytes()).collect();
    format!("https://{resolver}/dns-query?name={encoded_host}&type={record_type}")
}

async fn doh_query(
    client: &reqwest::Client,
    resolver: &str,
    host: &str,
    record_type: &str,
) -> Vec<std::net::IpAddr> {
    let url = doh_url(resolver, host, record_type);
    let Ok(response) = client
        .get(url)
        .header("Accept", "application/dns-json")
        .send()
        .await
    else {
        return Vec::new();
    };
    if !response.status().is_success() {
        return Vec::new();
    }
    let Ok(body) = response.text().await else {
        return Vec::new();
    };
    parse_doh_answers(&body)
}

/// Резолвит домен через DoH по IP-литералам (системный резолвер не нужен).
/// Пусто — все резолверы недоступны/не ответили.
async fn resolve_via_doh(host: &str) -> Vec<std::net::IpAddr> {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(4))
        .build()
    else {
        return Vec::new();
    };
    for resolver in doh_order() {
        // IPv4 сначала (стратегия ядра ipv4_only); AAAA — только если A нет
        // (IPv6-only хост). Последовательно: tokio собран без feature "macros"
        // (join! недоступен).
        let v4 = doh_query(&client, resolver, host, "A").await;
        if !v4.is_empty() {
            return v4;
        }
        let v6 = doh_query(&client, resolver, host, "AAAA").await;
        if !v6.is_empty() {
            return v6;
        }
    }
    Vec::new()
}

/// Резолвит домен сервера профиля (best-effort, таймаут 4 с на попытку).
/// Сначала DoH по IP-литералам (не зависит от системного резолвера и его
/// фильтрации), при полной неудаче — прежний системный `getaddrinfo`.
/// IPv4 — в начале списка (DNS-стратегия ядра ipv4_only). Пусто, если сервер
/// задан IP-литералом или резолв не удался.
async fn resolve_server_ips(outbound: &Outbound) -> Vec<std::net::IpAddr> {
    use std::net::ToSocketAddrs;
    let Some(host) = config::server_domain(outbound) else {
        return Vec::new();
    };
    let host = host.to_string();
    let doh = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        resolve_via_doh(&host),
    )
    .await
    .unwrap_or_default();
    if !doh.is_empty() {
        return doh;
    }
    // Фолбэк: getaddrinfo блокирующий и может висеть — blocking-пул + таймаут.
    let resolve = tauri::async_runtime::spawn_blocking(move || {
        (host.as_str(), 443)
            .to_socket_addrs()
            .map(|addrs| {
                let (mut v4, mut v6): (Vec<_>, Vec<_>) =
                    addrs.map(|a| a.ip()).partition(|ip| ip.is_ipv4());
                v4.append(&mut v6);
                v4.dedup();
                v4
            })
            .unwrap_or_default()
    });
    match tokio::time::timeout(std::time::Duration::from_secs(4), resolve).await {
        Ok(Ok(ips)) => ips,
        _ => Vec::new(),
    }
}

/// На время сеанса закрепляем тот же IP в конфиге шима, который исключили из
/// TUN. Иначе повторный DNS-запрос шима может выбрать другой A-запись.
fn pin_awg_endpoint(
    conf: &str,
    server: &str,
    port: u16,
    ip: std::net::IpAddr,
) -> Result<String, String> {
    let expected = format!("{server}:{port}");
    let replacement = std::net::SocketAddr::new(ip, port).to_string();
    let mut result = String::with_capacity(conf.len());
    let mut replaced = false;
    for line in conf.split_inclusive('\n') {
        let (body, newline) = if let Some(body) = line.strip_suffix("\r\n") {
            (body, "\r\n")
        } else if let Some(body) = line.strip_suffix('\n') {
            (body, "\n")
        } else {
            (line, "")
        };
        if let Some((key, value)) = body.split_once('=') {
            if key.trim().eq_ignore_ascii_case("Endpoint") && value.trim() == expected {
                result.push_str(key);
                result.push_str("= ");
                result.push_str(&replacement);
                result.push_str(newline);
                replaced = true;
                continue;
            }
        }
        result.push_str(line);
    }
    if replaced {
        Ok(result)
    } else {
        Err("не удалось закрепить IP: Endpoint в AWG-конфиге не совпадает с профилем".into())
    }
}

/// Исключение на уровне маршрутов ОС надёжнее одного process_name-правила:
/// Windows TUN не всегда определяет процесс для UDP-пакетов awg-shim.
#[cfg(any(target_os = "windows", target_os = "macos"))]
fn exclude_endpoint_from_tun(cfg: &mut serde_json::Value, ips: &[std::net::IpAddr]) {
    let Some(tun) = cfg
        .get_mut("inbounds")
        .and_then(|v| v.as_array_mut())
        .and_then(|inbounds| inbounds.iter_mut().find(|v| v["type"] == "tun"))
    else {
        return;
    };
    let mut excludes = tun["route_exclude_address"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    for ip in ips {
        let prefix = if ip.is_ipv4() { 32 } else { 128 };
        let cidr = serde_json::json!(format!("{ip}/{prefix}"));
        if !excludes.contains(&cidr) {
            excludes.push(cidr);
        }
    }
    tun["route_exclude_address"] = serde_json::Value::Array(excludes);
}

/// XDRIVE: трафик и DNS самого Xray-шима обязаны идти мимо TUN, иначе петля —
/// единственный внешний канал XDRIVE это API хранилища с ДИНАМИЧЕСКИМИ IP,
/// поэтому исключаем по имени процесса, а не по адресу. DNS шима оставляем на
/// системном резолвере (`local`): иначе каждый запрос к API хранилища шёл бы
/// через туннель, который этот же шим и поднимает.
///
/// Почему `process_name` надёжен на desktop (Windows И macOS), но НЕ на Android:
/// релизный бинарник Xray-core собирается с `CGO_ENABLED=0` для всех desktop-ОС
/// (release.yml Xray-core; =1 только для android). При CGO=0 Go использует
/// pure-Go резолвер и открывает СОБСТВЕННЫЕ DNS-сокеты → владелец пакета = xray
/// → `process_name` матчит (подтверждено вживую на Windows TUN). На Android
/// (gomobile, cgo) резолв идёт через `getaddrinfo` → DNS-сокет владеет netd, а не
/// приложение → owner-матч не срабатывает, поэтому там обход по ИМЕНИ хоста
/// (`config::xdrive_android_dns_bypass`), а не по владельцу.
fn apply_xdrive_direct_rules(cfg: &mut serde_json::Value, xray_name: &str) {
    let process_rule = serde_json::json!({ "process_name": [xray_name], "outbound": "direct" });
    if let Some(rules) = cfg
        .get_mut("route")
        .and_then(|r| r.get_mut("rules"))
        .and_then(|r| r.as_array_mut())
    {
        // после sniff + hijack-dns (первые два правила), до обходов/per-app
        if !rules.contains(&process_rule) {
            let at = 2.min(rules.len());
            rules.splice(at..at, [process_rule]);
        }
    }
    // Нет объекта `dns` (proxy-режим) — правил DNS тоже нет, блок no-op.
    let Some(dns) = cfg.get_mut("dns") else { return };
    let dns_rule =
        serde_json::json!({ "process_name": [xray_name], "action": "route", "server": "local" });
    if dns.get("rules").is_none() {
        dns["rules"] = serde_json::Value::Array(Vec::new());
    }
    if let Some(rules) = dns.get_mut("rules").and_then(|r| r.as_array_mut()) {
        if !rules.contains(&dns_rule) {
            rules.insert(0, dns_rule);
        }
    }
}

fn set_state(app: &AppHandle, state: ConnectionState) {
    if let Some(conn) = app.try_state::<Connection>() {
        if let Ok(mut guard) = conn.0.lock() {
            guard.state = state.clone();
        }
    }
    let _ = app.emit(EVENT, state);
}

#[tauri::command]
pub fn get_connection_state(app: AppHandle) -> ConnectionState {
    app.state::<Connection>()
        .0
        .lock()
        .map(|g| g.state.clone())
        .unwrap_or_default()
}

/// true, если текущее состояние — Connected (используется поллером статистики).
pub fn is_connected(app: &AppHandle) -> bool {
    matches!(get_connection_state(app.clone()), ConnectionState::Connected)
}

/// Возвращает адрес локального прокси текущей сессии (для ручной
/// проверки/отображения). Порт случайный на каждое подключение, поэтому берём
/// его из состояния, а не из константы.
#[tauri::command]
pub fn local_proxy_addr(app: AppHandle) -> String {
    let port = app
        .try_state::<Connection>()
        .and_then(|conn| conn.0.lock().ok().map(|guard| guard.ports.local))
        .filter(|port| *port != 0)
        .unwrap_or(LOCAL_PORT);
    local_proxy_addr_for(port)
}

fn local_proxy_addr_for(port: u16) -> String {
    format!("127.0.0.1:{port}")
}

/// Windows + совместная работа с другим VPN: sing-box назначает TUN-адаптеру
/// служебный DNS (следующий адрес после 198.18.0.1), и Windows ставит этот
/// интерфейс первым. OpenVPN Connect с защитой от DNS-утечек блокирует запросы к
/// чужому TUN-DNS, хотя его собственные DNS через TAP/DCO доступны.
///
/// После создания адаптера очищаем его DNS и поднимаем interface metric: тогда
/// Windows выбирает DNS активного OpenVPN (либо физической сети), а более
/// специфичные auto_route-маршруты UniGate продолжают перехватывать обычный
/// трафик. Настройки относятся к ActiveStore и исчезают вместе с адаптером.
#[cfg(target_os = "windows")]
async fn release_tun_dns_to_system() -> Result<(), String> {
    let script = r#"
$ErrorActionPreference = 'Stop'
$deadline = [DateTime]::UtcNow.AddSeconds(5)
do {
  $tun = Get-NetIPAddress -AddressFamily IPv4 -IPAddress '198.18.0.1' -ErrorAction SilentlyContinue |
    Select-Object -First 1
  if ($null -ne $tun) {
    Set-DnsClientServerAddress -InterfaceIndex $tun.InterfaceIndex -ResetServerAddresses
    Set-NetIPInterface -InterfaceIndex $tun.InterfaceIndex -AddressFamily IPv4 -InterfaceMetric 5000
    exit 0
  }
  Start-Sleep -Milliseconds 100
} while ([DateTime]::UtcNow -lt $deadline)
Write-Error 'TUN interface 198.18.0.1 was not found'
exit 1
"#;

    tauri::async_runtime::spawn_blocking(move || {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let output = std::process::Command::new("powershell.exe")
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                script,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("не удалось настроить DNS TUN: {e}"))?;
        if output.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            Err(if stderr.is_empty() {
                format!(
                    "настройка DNS TUN завершилась с кодом {:?}",
                    output.status.code()
                )
            } else {
                format!("не удалось освободить DNS TUN: {stderr}")
            })
        }
    })
    .await
    .map_err(|e| format!("задача настройки DNS TUN завершилась с ошибкой: {e}"))?
}

#[tauri::command]
pub async fn connect(app: AppHandle, profile_id: String) -> Result<ConnectionState, String> {
    {
        let conn = app.state::<Connection>();
        let guard = conn.0.lock().map_err(|e| e.to_string())?;
        if matches!(
            guard.state,
            ConnectionState::Connected | ConnectionState::Connecting
        ) {
            return Err("уже подключено".into());
        }
    }

    let profile = profiles::list(&app)?
        .into_iter()
        .find(|p| p.id == profile_id)
        .ok_or_else(|| format!("профиль {profile_id} не найден"))?;

    // Reality без валидного SNI (домен маскировки) не запустится: падаем до
    // старта ядра с понятной ошибкой, а не «код 1» от sing-box.
    if let Err(message) = validate_tls(&profile.outbound) {
        set_state(&app, ConnectionState::Error { message: message.clone() });
        return Err(message);
    }

    // AmneziaWG: предпочтительный путь — awg-shim (userspace AWG → локальный
    // SOCKS5): sing-box остаётся мозгом маршрутизации, split-tunneling и
    // статистика работают как у остальных протоколов. Если шима нет рядом —
    // legacy-движок (amneziawg.exe / awg-quick): полный туннель без split.
    let awg_shim =
        matches!(profile.outbound, Outbound::AmneziaWg { .. }) && awg_shim_exe().is_some();
    if let Outbound::AmneziaWg { config, .. } = &profile.outbound {
        if !awg_shim {
            return connect_amneziawg(&app, config).await;
        }
    }

    // настройки: режим + маршрутизация; TUN требует прав администратора.
    // На Windows/Linux нужен elevated-процесс приложения; на macOS так нельзя —
    // там сам sing-box поднимаем от root через osascript (см. connect_tun_macos),
    // поэтому здесь мак не блокируем.
    let settings = settings::load(&app)?;
    let mode = settings.mode;
    let xhttp = profile.outbound.uses_xhttp();
    let xdrive = profile.outbound.uses_xdrive();
    let xray_engine = xhttp || xdrive;
    if xray_engine && !cfg!(any(target_os = "windows", target_os = "macos")) {
        return Err("XHTTP/XDRIVE пока доступны только на Windows и macOS".into());
    }
    let xray_tun = xray_engine && mode == Mode::Tun;
    let xray_proxy = xray_engine && !xray_tun;
    #[cfg(not(target_os = "macos"))]
    if mode == Mode::Tun && !elevation::is_elevated() {
        let msg =
            "TUN-режим требует прав администратора — перезапустите приложение от имени администратора"
                .to_string();
        set_state(&app, ConnectionState::Error { message: msg.clone() });
        return Err(msg);
    }

    set_state(&app, ConnectionState::Connecting);

    // Локальные порты этой сессии: ни один слушатель не остаётся на
    // well-known порту (2080/2081/2082/9090). Держим их в состоянии, чтобы
    // `local_proxy_addr` отдавал актуальный адрес.
    let ports = SessionPorts::allocate();
    if let Some(conn) = app.try_state::<Connection>() {
        if let Ok(mut guard) = conn.0.lock() {
            guard.ports = ports;
        }
    }

    // Актуальная кэшированная geoip-ru.srs для RU-обхода.
    // При офлайне остаётся прежний кэш/встроенная база.
    let geoip = if mode == Mode::Tun && settings.routing.bypass_ru {
        prepare_geoip(&app).await
    } else {
        None
    };

    // До создания tun0 снимаем снимок конкретных сетей уже
    // активного стороннего VPN. Его default route фильтруется —
    // обычный интернет по-прежнему перекрывает UniGate.
    #[cfg(target_os = "windows")]
    let vpn_route_excludes = if mode == Mode::Tun
        && settings.routing.bypass_lan
        && settings.routing.vpn_compatibility
    {
        detect_other_vpn_routes()
    } else {
        Vec::new()
    };
    #[cfg(not(target_os = "windows"))]
    let vpn_route_excludes: Vec<String> = Vec::new();
    // TUN: предрезолв домена сервера через DoH (не plaintext). Нужен и для DNS-
    // бутстрапа (hosts→default_domain_resolver), и для исключения endpoint
    // AWG/XHTTP из маршрутов TUN. Windows раньше резолвил только AWG/XHTTP/naive —
    // для остальных домен шёл plaintext к системному резолверу (утечка для ISP).
    let bootstrap_ips = if mode == Mode::Tun {
        resolve_server_ips(&profile.outbound).await
    } else {
        Vec::new()
    };

    let mut awg_endpoint_ips = Vec::new();
    let mut shim_config = None;
    if awg_shim {
        if let Outbound::AmneziaWg {
            config: conf,
            server,
            port,
        } = &profile.outbound
        {
            if let Ok(ip) = server.parse::<std::net::IpAddr>() {
                awg_endpoint_ips.push(ip);
            } else if mode == Mode::Tun {
                if let Some(&ip) = bootstrap_ips.first() {
                    // Шим и исключение маршрута должны использовать один IP.
                    let pinned = pin_awg_endpoint(conf, server, *port, ip).map_err(|e| {
                        set_state(&app, ConnectionState::Error { message: e.clone() });
                        e
                    })?;
                    shim_config = Some(pinned);
                    awg_endpoint_ips.push(ip);
                } else if cfg!(target_os = "windows") {
                    let msg =
                        format!("не удалось определить IP AWG-сервера {server} до запуска TUN");
                    set_state(&app, ConnectionState::Error { message: msg.clone() });
                    return Err(msg);
                }
            }
        }
    }

    // Перехватывать ли IPv6 в TUN: только если у системы реально есть
    // IPv6-маршрут. На IPv4-only сети фейковый IPv6 через tun ломает
    // direct-обход (bypass_ru): приложения выбирают IPv6, а доставить его
    // некуда → мгновенный разрыв. Windows теперь тоже перехватывает IPv6
    // (B2: иначе IPv6 утекает мимо туннеля), но по тому же консервативному
    // правилу — только при живом default route ::/0, иначе всё как раньше.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let tun_ipv6 = mode == Mode::Tun && has_ipv6_route();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let tun_ipv6 = false;

    // Профиль для генератора: AmneziaWG через шим для sing-box — обычный
    // SOCKS5-outbound на localhost
    let mut gen_profile = profile.clone();
    // Шим Xray поднимает локальный SOCKS5 на случайном порту сессии. IP endpoint
    // нужен только XHTTP (исключение из маршрутов TUN); у XDRIVE сервера нет.
    let xray_shim: Option<(Option<std::net::IpAddr>, serde_json::Value)> = if xray_tun {
        let result: Result<Option<(Option<std::net::IpAddr>, serde_json::Value)>, String> = if xdrive {
            let password = uuid::Uuid::new_v4().to_string();
            config::xray_xdrive_tun_shim(&profile.outbound, ports.xray_shim, &password).map(|cfg| {
                gen_profile.outbound = Outbound::Socks {
                    server: "127.0.0.1".into(), port: ports.xray_shim,
                    username: Some("unigate".into()), password: Some(password),
                };
                Some((None, cfg))
            })
        } else {
            let Outbound::Vless { server, .. } = &profile.outbound else { unreachable!() };
            server.trim_matches(['[', ']']).parse::<std::net::IpAddr>().ok()
                .or_else(|| bootstrap_ips.first().copied())
                .ok_or("Не удалось определить IP XHTTP-сервера до запуска TUN".to_string())
                .and_then(|ip| {
                    let password = uuid::Uuid::new_v4().to_string();
                    let cfg = config::xray_xhttp_tun_shim(&profile.outbound, ports.xray_shim, ip, &password)?;
                    gen_profile.outbound = Outbound::Socks {
                        server: "127.0.0.1".into(), port: ports.xray_shim,
                        username: Some("unigate".into()), password: Some(password),
                    };
                    Ok(Some((Some(ip), cfg)))
                })
        };
        result.inspect_err(|message| {
            set_state(&app, ConnectionState::Error { message: message.clone() });
        })?
    } else { None };
    let awg_password = awg_shim.then(|| uuid::Uuid::new_v4().to_string());
    if let Some(password) = &awg_password {
        gen_profile.outbound = Outbound::Socks {
            server: "127.0.0.1".into(),
            port: ports.shim,
            username: Some("unigate".into()),
            password: Some(password.clone()),
        };
    }

    // генерируем и пишем рабочий конфиг
    let mut cfg = if xray_proxy {
        let generated = if xdrive {
            config::xray_xdrive(&profile.outbound, ports.local)
        } else {
            config::xray_xhttp(&profile.outbound, ports.local)
        };
        generated.inspect_err(|message| {
            set_state(&app, ConnectionState::Error { message: message.clone() });
        })?
    } else { config::generate_with_vpn_routes(
        &gen_profile,
        mode,
        ports.local,
        ports.clash,
        &settings.routing,
        geoip.as_deref(),
        &bootstrap_ips,
        tun_ipv6,
        settings.tun_stack,
        &vpn_route_excludes,
    ) };

    let clash_secret = uuid::Uuid::new_v4().to_string();
    if !xray_proxy {
        config::protect_clash_api(&mut cfg, &clash_secret);
    }
    if awg_shim {
        cfg["outbounds"][0]["udp_over_tcp"] = serde_json::json!({ "enabled": true, "version": 1 });
    }

    #[cfg(target_os = "windows")]
    if awg_shim && mode == Mode::Tun {
        exclude_endpoint_from_tun(&mut cfg, &awg_endpoint_ips);
    }
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    if let Some((ip, _)) = &xray_shim {
        if let Some(ip) = ip {
            exclude_endpoint_from_tun(&mut cfg, &[*ip]);
        }
        // XHTTP-шим умеет UDP (SOCKS udp:true -> VLESS XUDP); TCP-ограничение
        // нужно только XDRIVE, чей SOCKS inbound UDP не принимает.
        if xdrive {
            config::force_tcp_proxy(&mut cfg);
        }
    }
    // XDRIVE: IP endpoint исключить нельзя — внешний канал шима это API
    // хранилища с динамическими адресами. Уводим мимо TUN по имени процесса
    // (трафик + DNS); в proxy-режиме route/dns в конфиге нет — no-op.
    if xdrive && mode == Mode::Tun {
        if let Some(name) = xray_exe()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        {
            apply_xdrive_direct_rules(&mut cfg, &name);
        }
    }

    // Трафик самого шима (UDP к AWG-серверу) обязан идти мимо TUN, иначе цикл:
    // правило по имени процесса + по IP endpoint. Доменный endpoint мы
    // предрезолвим до подъёма TUN; IP-литерал берём из профиля.
    // В proxy-режиме route-правил в конфиге нет — блок no-op.
    if awg_shim {
        if let Some(rules) = cfg
            .get_mut("route")
            .and_then(|r| r.get_mut("rules"))
            .and_then(|r| r.as_array_mut())
        {
            let mut extra: Vec<serde_json::Value> = Vec::new();
            if let Some(name) = awg_shim_exe()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            {
                extra.push(serde_json::json!({ "process_name": [name], "outbound": "direct" }));
            }
            for ip in &awg_endpoint_ips {
                let prefix = if ip.is_ipv4() { 32 } else { 128 };
                extra.push(serde_json::json!({
                    "ip_cidr": [format!("{ip}/{prefix}")],
                    "outbound": "direct"
                }));
            }
            // после sniff + hijack-dns (первые два правила), до обходов/per-app
            let at = 2.min(rules.len());
            rules.splice(at..at, extra);
        }
    }
    // логи ядра в файл — уровень warn (без адресов подключений, для траблшутинга).
    // Файл обнуляем перед стартом, чтобы хвост лога относился к текущему запуску
    // (его показываем в сообщении об ошибке при падении ядра).
    if let Some(log_path) = (!xray_proxy).then(|| storage::path(&app, "sing-box.log").ok()).flatten() {
        let _ = std::fs::write(&log_path, b"");
        cfg["log"] = serde_json::json!({
            "level": "warn",
            "timestamp": true,
            "output": log_path.to_string_lossy()
        });
    }
    // Metrics Xray не имеют авторизации: слушаем случайный высокий порт этой
    // сессии. Clash API sing-box (тоже случайный) защищён токеном, но порт
    // больше не выдаёт наличие UniGate.
    let xray_metrics_port = if xray_proxy {
        ports.xray_metrics
    } else {
        ports.clash
    };
    if xray_proxy {
        config::enable_xray_traffic(&mut cfg, xray_metrics_port);
    }
    // running-config.json содержит пароли/ключи профиля — пишем как секрет.
    if let Err(e) = storage::write_secret(&app, RUNNING_CONFIG, &cfg) {
        set_state(&app, ConnectionState::Error { message: e.clone() });
        return Err(e);
    }
    let path = storage::path(&app, RUNNING_CONFIG)?;

    // Пре-флайт: проверяем ровно те порты, которые откроет эта сессия.
    // Порт может быть занят предыдущим ядром, которое завершается асинхронно
    // (root-ядро macOS TUN убивает watcher с задержкой), или чужим процессом —
    // тогда ядро падает с невнятным «код 1». Ждём до 3 с и говорим внятно.
    // Сирота-Xray от аварийной сессии держал бы порт шима — добиваем заранее.
    kill_orphan_xray(&app);
    {
        let mut ports_to_check: Vec<u16> = Vec::new();
        if mode == Mode::Proxy {
            ports_to_check.push(ports.local);
        }
        if xray_proxy {
            ports_to_check.push(ports.xray_metrics);
        } else {
            ports_to_check.push(ports.clash);
        }
        if awg_shim {
            ports_to_check.push(ports.shim);
        }
        if xray_tun {
            ports_to_check.push(ports.xray_shim);
        }
        ports_to_check.dedup();
        for port in ports_to_check {
            if !wait_port_free(port, std::time::Duration::from_secs(3)).await {
                let msg = format!(
                    "порт 127.0.0.1:{port} занят другим процессом (возможно, предыдущее ядро ещё завершается) — попробуйте ещё раз"
                );
                set_state(&app, ConnectionState::Error { message: msg.clone() });
                return Err(msg);
            }
        }
    }

    // AmneziaWG: шим поднимаем ДО ядра — он резолвит endpoint системным
    // резолвером (наш TUN ещё не активен) и начинает слушать SOCKS5
    let mut shim_child: Option<std::process::Child> = None;
    if let Some((_, cfg)) = &xray_shim {
        shim_child = Some(start_xray_shim(&app, cfg, ports.xray_shim).await.inspect_err(|message| {
            set_state(&app, ConnectionState::Error { message: message.clone() });
        })?);
    }
    if awg_shim {
        if let Outbound::AmneziaWg { config: conf, .. } = &profile.outbound {
            let password = awg_password.as_deref().expect("AWG shim password");
            match start_awg_shim(&app, shim_config.as_deref().unwrap_or(conf), password, ports.shim).await {
                Ok(c) => shim_child = Some(c),
                Err(e) => {
                    set_state(&app, ConnectionState::Error { message: e.clone() });
                    return Err(e);
                }
            }
        }
    }

    // macOS + TUN: sing-box нужен root (создать utun + маршруты).
    // Важно попасть сюда уже ПОСЛЕ старта awg-shim: root sing-box получает
    // готовый SOCKS5 на 127.0.0.1:<случайный порт сессии>. Handle шима храним в
    // state, потому что root-процесс sing-box не является нашим CommandChild.
    #[cfg(target_os = "macos")]
    if mode == Mode::Tun && !elevation::is_elevated() {
        if let Some(shim) = shim_child.take() {
            let conn = app.state::<Connection>();
            let mut guard = conn.0.lock().map_err(|e| e.to_string())?;
            guard.shim = Some(shim);
        }
        let result = connect_tun_macos(&app, &path, clash_secret, ports.clash);
        if result.is_err() {
            kill_shim(&app);
        }
        return result;
    }

    // запускаем sing-box
    let core = if xray_proxy { "xray" } else { "sing-box" };
    let spawn = app
        .shell()
        .sidecar(core)
        .map_err(|e| format!("sidecar {core}: {e}"))
        .and_then(|cmd| {
            cmd.args(["run", "-c", &path.to_string_lossy()])
                .spawn()
                .map_err(|e| format!("не удалось запустить {core}: {e}"))
        });

    let (mut rx, child) = match spawn {
        Ok(pair) => pair,
        Err(e) => {
            if let Some(mut shim) = shim_child.take() {
                let _ = shim.kill();
            }
            set_state(&app, ConnectionState::Error { message: e.clone() });
            return Err(e);
        }
    };

    if xray_proxy {
        let ready = wait_tcp_ready(ports.local, std::time::Duration::from_secs(3), || true).await;
        if !ready {
            let _ = child.kill();
            // что Xray успел напечатать до смерти (ошибка конфига, занятый порт)
            let mut tail = Vec::new();
            while let Ok(event) = rx.try_recv() {
                if let CommandEvent::Stderr(bytes) | CommandEvent::Stdout(bytes) = event {
                    let line = String::from_utf8_lossy(&bytes).trim().to_string();
                    if !line.is_empty() {
                        tail.push(line);
                    }
                }
            }
            let skip = tail.len().saturating_sub(5);
            let what = if xdrive { "XDRIVE" } else { "XHTTP" };
            let mut message =
                format!("Xray не открыл локальный прокси. Проверьте параметры {what}.");
            if !tail.is_empty() {
                message = format!("{message}\n{}", tail[skip..].join("\n"));
            }
            set_state(&app, ConnectionState::Error { message: message.clone() });
            return Err(message);
        }
    }

    {
        let conn = app.state::<Connection>();
        let mut guard = conn.0.lock().map_err(|e| e.to_string())?;
        guard.child = Some(child);
        guard.shim = shim_child;
        guard.state = ConnectionState::Connected;
    }

    // При явно включённой совместимости корпоративные сети и DNS должны
    // оставаться за нативным OpenVPN-адаптером. Делаем после spawn: только
    // теперь существует tun0.
    #[cfg(target_os = "windows")]
    if mode == Mode::Tun
        && settings.routing.bypass_lan
        && settings.routing.vpn_compatibility
    {
        if let Err(e) = release_tun_dns_to_system().await {
            // Best-effort: без OpenVPN само подключение UniGate остаётся рабочим,
            // поэтому не роняем сессию из-за системной настройки DNS.
            eprintln!("[tun-dns] {e}");
        }
    }

    // системный прокси ставим только в proxy-режиме (в TUN роутит сам адаптер)
    if mode == Mode::Proxy {
        // Сначала запоминаем порт: если приложение упадёт между этим шагом и
        // снятием прокси, следующий запуск снимет прокси именно с него.
        write_session_ports(&app, &ports);
        if let Err(e) = sysproxy::enable(ports.local) {
            eprintln!("не удалось включить системный прокси: {e}");
        }
    }
    let _ = app.emit(EVENT, ConnectionState::Connected);

    // запускаем опрос статистики (живёт, пока Connected)
    if xray_proxy {
        stats::start_polling_for(app.clone(), stats::Source::Xray, None, xray_metrics_port);
    } else {
        stats::start_polling(app.clone(), clash_secret, ports.clash);
    }

    // следим за неожиданным завершением процесса
    let app_watch = app.clone();
    tauri::async_runtime::spawn(async move {
        // последние строки stderr/stdout ядра: FATAL при старте (например,
        // занятый порт) печатается в stderr ДО настройки файлового лога —
        // без этого буфера ошибка в UI была бы просто «код 1»
        let mut stderr_tail: std::collections::VecDeque<String> =
            std::collections::VecDeque::with_capacity(5);
        while let Some(event) = rx.recv().await {
            match event {
                CommandEvent::Stderr(bytes) | CommandEvent::Stdout(bytes) => {
                    let line = String::from_utf8_lossy(&bytes);
                    let line = line.trim();
                    if !line.is_empty() {
                        // stdout Xray может содержать адреса — в консоль не пишем,
                        // но хвост держим для сообщения об ошибке
                        if !xray_proxy {
                            eprintln!("[{core}] {line}");
                        }
                        if stderr_tail.len() == 5 {
                            stderr_tail.pop_front();
                        }
                        stderr_tail.push_back(line.to_string());
                    }
                }
                CommandEvent::Terminated(payload) => {
                    let conn = app_watch.state::<Connection>();
                    let unexpected = {
                        let mut guard = conn.0.lock().unwrap();
                        guard.child = None;
                        !matches!(
                            guard.state,
                            ConnectionState::Disconnecting | ConnectionState::Disconnected
                        )
                    };
                    // ядро умерло — шим больше не нужен (при штатном
                    // disconnect его уже забрали, тогда это no-op)
                    kill_shim(&app_watch);
                    if unexpected {
                        let _ = sysproxy::disable();
                        let mut msg = format!("{core} завершился (код {:?})", payload.code);
                        if let Some(tail) = (!xray_proxy).then(|| log_tail(&app_watch, 5)).flatten() {
                            msg = format!("{msg}\n{tail}");
                        } else if !stderr_tail.is_empty() {
                            let tail: Vec<String> = stderr_tail.iter().cloned().collect();
                            msg = format!("{msg}\n{}", tail.join("\n"));
                        }
                        set_state(&app_watch, ConnectionState::Error { message: msg });
                    }
                    break;
                }
                _ => {}
            }
        }
    });

    Ok(ConnectionState::Connected)
}

/// macOS TUN: поднимаем sing-box от root через osascript. Системный прокси НЕ
/// ставим (роутит сам utun). Статистика идёт через Clash API как обычно.
#[cfg(target_os = "macos")]
fn connect_tun_macos(
    app: &AppHandle,
    cfg_path: &std::path::Path,
    clash_secret: String,
    clash_port: u16,
) -> Result<ConnectionState, String> {
    let fail = |app: &AppHandle, msg: String| -> Result<ConnectionState, String> {
        set_state(app, ConnectionState::Error { message: msg.clone() });
        Err(msg)
    };

    let singbox = match singbox_path() {
        Some(p) => p,
        None => return fail(app, "не найден бинарник sing-box".into()),
    };
    let log = storage::path(app, "sing-box.log")?;
    let sentinel = storage::path(app, TUN_SENTINEL)?;

    // создаём сигнальный файл ДО запуска — пока он есть, root-watcher держит sing-box
    if let Err(e) = std::fs::write(&sentinel, b"") {
        return fail(app, format!("не удалось создать сигнальный файл: {e}"));
    }

    let pid = match spawn_singbox_root(&singbox, cfg_path, &log, &sentinel) {
        Ok(pid) => pid,
        Err(e) => {
            let _ = std::fs::remove_file(&sentinel);
            return fail(app, e);
        }
    };

    // Даём ядру время на старт и проверяем, что оно не упало сразу (FATAL на
    // конфиге/DNS/TCC): иначе покажем ложный «Connected», а ошибка останется
    // только в логе. При падении — показываем хвост sing-box.log.
    std::thread::sleep(std::time::Duration::from_millis(1500));
    if !pid_alive(pid) {
        let _ = std::fs::remove_file(&sentinel);
        let mut msg = "sing-box (TUN) упал при старте".to_string();
        if let Some(tail) = log_tail(app, 5) {
            msg = format!("{msg}:\n{tail}");
        }
        return fail(app, msg);
    }

    {
        let conn = app.state::<Connection>();
        let mut guard = conn.0.lock().map_err(|e| e.to_string())?;
        guard.tun_root_pid = Some(pid);
        guard.state = ConnectionState::Connected;
    }
    let _ = app.emit(EVENT, ConnectionState::Connected);
    stats::start_polling(app.clone(), clash_secret, clash_port);

    // Следим за root-процессом: CommandChild-событий у него нет, поэтому поллим
    // PID. Если ядро умерло, а мы всё ещё «Connected» — показываем ошибку с логом.
    let app_watch = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let ours = {
                let conn = app_watch.state::<Connection>();
                let guard = match conn.0.lock() {
                    Ok(g) => g,
                    Err(_) => break,
                };
                guard.tun_root_pid == Some(pid)
            };
            if !ours {
                break; // штатный disconnect уже забрал PID
            }
            if !pid_alive(pid) {
                {
                    let conn = app_watch.state::<Connection>();
                    if let Ok(mut guard) = conn.0.lock() {
                        guard.tun_root_pid = None;
                    };
                }
                if let Ok(sent) = storage::path(&app_watch, TUN_SENTINEL) {
                    let _ = std::fs::remove_file(sent);
                }
                // root sing-box больше не использует локальный AWG SOCKS.
                kill_shim(&app_watch);
                let mut msg = "sing-box (TUN) неожиданно завершился".to_string();
                if let Some(tail) = log_tail(&app_watch, 5) {
                    msg = format!("{msg}:\n{tail}");
                }
                set_state(&app_watch, ConnectionState::Error { message: msg });
                break;
            }
        }
    });
    Ok(ConnectionState::Connected)
}

/// Подключение через движок AmneziaWG. Windows — `amneziawg.exe
/// /installtunnelservice`; macOS — `awg-quick up` (amneziawg-go userspace).
/// Всегда требует прав администратора; статистики Clash API у него нет.
#[cfg(any(target_os = "macos", test))]
fn normalize_awg_config_for_macos(config: &str, keep_ipv6_routes: bool) -> String {
    let is_empty_concealment = |line: &str| {
        let Some((key, value)) = line.trim().split_once('=') else {
            return false;
        };
        let key = key.trim().as_bytes();
        let is_i1_i5 = key.len() == 2
            && key[0].eq_ignore_ascii_case(&b'i')
            && matches!(key[1], b'1'..=b'5');
        let value = value.trim();
        is_i1_i5 && (value.is_empty() || value == "''" || value == "\"\"")
    };

    let filter_allowed_ips = |line: &str| -> Option<String> {
        if keep_ipv6_routes {
            return None;
        }
        let (key, value) = line.split_once('=')?;
        if !key.trim().eq_ignore_ascii_case("AllowedIPs") {
            return None;
        }
        let ipv4_routes = value
            .split(',')
            .map(str::trim)
            .filter(|route| !route.is_empty() && !route.contains(':'))
            .collect::<Vec<_>>();
        Some(if ipv4_routes.is_empty() {
            String::new()
        } else {
            format!("{}= {}", key, ipv4_routes.join(", "))
        })
    };

    let mut normalized = String::with_capacity(config.len());
    for segment in config.split_inclusive('\n') {
        let newline = if segment.ends_with("\r\n") {
            "\r\n"
        } else if segment.ends_with('\n') {
            "\n"
        } else {
            ""
        };
        let line = segment
            .strip_suffix('\n')
            .unwrap_or(segment)
            .strip_suffix('\r')
            .unwrap_or_else(|| segment.strip_suffix('\n').unwrap_or(segment));
        if is_empty_concealment(line) {
            continue;
        }
        if let Some(filtered) = filter_allowed_ips(line) {
            if !filtered.is_empty() {
                normalized.push_str(&filtered);
                normalized.push_str(newline);
            }
        } else {
            normalized.push_str(segment);
        }
    }
    normalized
}

async fn connect_amneziawg(app: &AppHandle, config: &str) -> Result<ConnectionState, String> {
    // macOS не блокируем: там awg-quick поднимается от root через osascript
    // (нативный запрос пароля), приложение может оставаться обычным.
    #[cfg(not(target_os = "macos"))]
    if !elevation::is_elevated() {
        let msg = "AmneziaWG требует прав администратора — перезапустите приложение от имени администратора".to_string();
        set_state(app, ConnectionState::Error { message: msg.clone() });
        return Err(msg);
    }
    set_state(app, ConnectionState::Connecting);

    let conf_path = storage::path(app, AWG_CONF)?;
    // awg(8) on Unix rejects explicit empty AWG 2.0 concealment fields (`I2 =`),
    // while an omitted field has the same zero-value semantics. Amnezia containers
    // commonly emit empty I2-I5, so remove only empty I1-I5 on macOS. When the
    // current network has no IPv6 default route, also omit IPv6 AllowedIPs: the
    // macOS route tool otherwise reports "Network is unreachable" during setup.
    // Filled concealment packets and the stored/exported profile remain untouched.
    #[cfg(target_os = "macos")]
    let config_to_write = normalize_awg_config_for_macos(config, has_ipv6_route());
    #[cfg(not(target_os = "macos"))]
    let config_to_write = config;
    if let Err(e) = std::fs::write(&conf_path, config_to_write) {
        let m = format!("не удалось записать {AWG_CONF}: {e}");
        set_state(app, ConnectionState::Error { message: m.clone() });
        return Err(m);
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&conf_path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("не удалось защитить {AWG_CONF}: {e}"))?;
    }

    let cp = conf_path.to_string_lossy().into_owned();

    // Поднимаем тоннель движком под конкретную ОС; возвращённый «handle» кладём в
    // состояние для последующего снятия (Windows: имя сервиса; macOS: путь conf).
    let handle = match awg_tunnel_up(app, &cp) {
        Ok(h) => h,
        Err(e) => {
            set_state(app, ConnectionState::Error { message: e.clone() });
            return Err(e);
        }
    };

    {
        let conn = app.state::<Connection>();
        let mut guard = conn.0.lock().map_err(|e| e.to_string())?;
        guard.awg_tunnel = Some(handle);
        guard.state = ConnectionState::Connected;
    }
    let _ = app.emit(EVENT, ConnectionState::Connected);
    Ok(ConnectionState::Connected)
}

/// Поднимает AmneziaWG-тоннель из `.conf` движком под текущую ОС. Возвращает
/// «handle» для снятия: Windows — имя сервиса тоннеля, macOS — путь к `.conf`.
fn awg_tunnel_up(app: &AppHandle, conf: &str) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        let _ = app;
        // снимаем возможный «зависший» тоннель с тем же именем (best-effort)
        let _ = run_awg(&["/uninstalltunnelservice", AWG_TUNNEL]);
        run_awg(&["/installtunnelservice", conf])?;
        Ok(AWG_TUNNEL.to_string())
    }
    #[cfg(target_os = "macos")]
    {
        if elevation::is_elevated() {
            // приложение уже root — управляем движком напрямую
            let _ = run_awg_quick("down", conf);
            run_awg_quick("up", conf)?;
        } else {
            // обычный запуск: up от root через osascript + сигнальный файл
            spawn_awg_quick_root(app, conf)?;
        }
        Ok(conf.to_string())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (app, conf);
        Err("AmneziaWG на этой платформе не поддерживается".to_string())
    }
}

/// macOS без root: `awg-quick up` через osascript (запрос пароля) + root-watcher,
/// который снимет тоннель (`awg-quick down`), как только GUI удалит сигнальный
/// файл — disconnect и выход из приложения не требуют повторного пароля.
#[cfg(target_os = "macos")]
fn spawn_awg_quick_root(app: &AppHandle, conf: &str) -> Result<(), String> {
    let dir = awg_engine_dir()
        .ok_or("движок AmneziaWG (amneziawg-go/awg/awg-quick) не найден рядом с приложением")?;
    let sentinel = storage::path(app, AWG_SENTINEL)?;
    std::fs::write(&sentinel, b"")
        .map_err(|e| format!("не удалось создать сигнальный файл: {e}"))?;

    // экранирование одинарных кавычек для sh: ' -> '\''
    let q = |s: &str| s.replace('\'', "'\\''");
    let dirq = q(&dir.to_string_lossy());
    let confq = q(conf);
    let sentq = q(&sentinel.to_string_lossy());
    let shell = format!(
        "export PATH='{dirq}':\"$PATH\"; export WG_QUICK_USERSPACE_IMPLEMENTATION=amneziawg-go; \
         bash '{dirq}/awg-quick' down '{confq}' >/dev/null 2>&1; \
         bash '{dirq}/awg-quick' up '{confq}' && \
         ( ( while [ -e '{sentq}' ]; do sleep 1; done; \
             bash '{dirq}/awg-quick' down '{confq}' ) >/dev/null 2>&1 & )",
    );
    if let Err(e) = elevation::osascript_admin(&shell) {
        let _ = std::fs::remove_file(&sentinel);
        return Err(e);
    }
    Ok(())
}

/// Снятие AmneziaWG-тоннеля по сохранённому «handle» (Windows: имя сервиса;
/// macOS: путь `.conf`). Best-effort — ошибку только логируем.
fn awg_tunnel_down(app: &AppHandle, handle: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let _ = app;
        run_awg(&["/uninstalltunnelservice", handle])?;
    }
    #[cfg(target_os = "macos")]
    {
        if elevation::is_elevated() {
            run_awg_quick("down", handle)?;
        } else {
            // тоннель поднимал root-watcher — снимаем удалением сигнального файла
            if let Ok(sent) = storage::path(app, AWG_SENTINEL) {
                let _ = std::fs::remove_file(sent);
            }
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (app, handle);
    }
    Ok(())
}

#[tauri::command]
pub async fn disconnect(app: AppHandle) -> Result<ConnectionState, String> {
    {
        let conn = app.state::<Connection>();
        let mut guard = conn.0.lock().map_err(|e| e.to_string())?;
        guard.state = ConnectionState::Disconnecting;
    }
    let _ = app.emit(EVENT, ConnectionState::Disconnecting);

    let mut stop_errors = Vec::new();

    // Windows updater немедленно завершает GUI после запуска установщика.
    // Поэтому сначала синхронно останавливаем и проверяем все принадлежащие
    // UniGate процессы. При ошибке оставляем handle в состоянии: повторное
    // нажатие снова попробует остановить тот же процесс и не пропустит установку.
    #[cfg(target_os = "windows")]
    {
        let (child_pid, shim_pid, awg) = {
            let conn = app.state::<Connection>();
            let guard = conn.0.lock().map_err(|e| e.to_string())?;
            (
                guard.child.as_ref().map(CommandChild::pid),
                guard.shim.as_ref().map(std::process::Child::id),
                guard.awg_tunnel.clone(),
            )
        };

        if let Some(pid) = child_pid {
            match terminate_windows_process(pid, "sing-box") {
                Ok(()) => {
                    let conn = app.state::<Connection>();
                    if let Ok(mut guard) = conn.0.lock() {
                        guard.child.take();
                    };
                }
                Err(e) => stop_errors.push(e),
            }
        }
        if let Some(pid) = shim_pid {
            match terminate_windows_process(pid, "локальный прокси-помощник") {
                Ok(()) => {
                    let conn = app.state::<Connection>();
                    if let Ok(mut guard) = conn.0.lock() {
                        if let Some(mut shim) = guard.shim.take() {
                            let _ = shim.wait();
                        }
                    };
                    forget_xray_pid(&app);
                }
                Err(e) => stop_errors.push(e),
            }
        }
        if let Some(handle) = awg {
            match awg_tunnel_down(&app, &handle) {
                Ok(()) => {
                    let conn = app.state::<Connection>();
                    if let Ok(mut guard) = conn.0.lock() {
                        if guard.awg_tunnel.as_deref() == Some(handle.as_str()) {
                            guard.awg_tunnel.take();
                        }
                    };
                }
                Err(e) => stop_errors.push(format!("не удалось остановить AmneziaWG: {e}")),
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        let (child, awg, shim) = {
            let conn = app.state::<Connection>();
            let mut guard = conn.0.lock().map_err(|e| e.to_string())?;
            (guard.child.take(), guard.awg_tunnel.take(), guard.shim.take())
        };
        if let Some(child) = child {
            let _ = child.kill();
        }
        if let Some(mut shim) = shim {
            let _ = shim.kill();
            if let Err(e) = shim.wait() {
                stop_errors.push(format!("не удалось дождаться остановки AWG-движка: {e}"));
            }
            forget_xray_pid(&app);
        }
        if let Some(handle) = awg {
            if let Err(e) = awg_tunnel_down(&app, &handle) {
                stop_errors.push(format!("не удалось остановить AmneziaWG: {e}"));
            }
        }
    }
    // macOS TUN: удаляем сигнальный файл — root-watcher сам убьёт sing-box (без
    // пароля). ВАЖНО дождаться реальной смерти ядра: оно держит порты сессии
    // (Clash API и, в proxy-режиме, локальный прокси), и мгновенный reconnect
    // иначе падает с «address already in use».
    #[cfg(target_os = "macos")]
    {
        let pid = {
            let conn = app.state::<Connection>();
            let mut guard = conn.0.lock().map_err(|e| e.to_string())?;
            guard.tun_root_pid.take()
        };
        if let Some(pid) = pid {
            if let Ok(sent) = storage::path(&app, TUN_SENTINEL) {
                let _ = std::fs::remove_file(sent);
            }
            // watcher поллит сигнальный файл раз в 0.3 c; ждём до ~5 с
            for _ in 0..50 {
                if !pid_alive(pid) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
    if let Err(e) = sysproxy::disable() {
        eprintln!("не удалось снять системный прокси: {e}");
    }
    // Прокси снят — последний локальный порт больше не нужен.
    clear_session_ports(&app);

    // Конфиг Xray (XDRIVE) с Google-секретами после остановки ядра не нужен.
    if let Ok(path) = storage::path(&app, XRAY_TUN_CONF) {
        let _ = std::fs::remove_file(path);
    }
    // .conf awg-shim (приватный ключ) — на диске не нужен (уже удаляется после
    // READY, здесь страховка для Windows-ветки и аварийных путей).
    if let Ok(path) = storage::path(&app, SHIM_CONF) {
        let _ = std::fs::remove_file(path);
    }

    if stop_errors.is_empty() {
        // Штатное отключение: рабочий конфиг (с паролями профиля) больше не
        // нужен. При крахе ядра файл остаётся артефактом post-mortem (0600).
        if let Ok(path) = storage::path(&app, RUNNING_CONFIG) {
            let _ = std::fs::remove_file(path);
        }
        set_state(&app, ConnectionState::Disconnected);
        Ok(ConnectionState::Disconnected)
    } else {
        let message = stop_errors.join("; ");
        set_state(
            &app,
            ConnectionState::Error {
                message: message.clone(),
            },
        );
        Err(message)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        apply_xdrive_direct_rules, doh_url, local_proxy_addr_for, normalize_awg_config_for_macos,
        parse_doh_answers, parse_vpn_route_prefixes, pin_awg_endpoint, random_high_port,
        valid_geoip, SessionPorts,
    };
    use serde_json::json;

    #[test]
    fn random_high_port_lands_in_session_range() {
        for _ in 0..5 {
            let port = random_high_port();
            assert!(
                (20_000..60_000).contains(&port),
                "порт {port} вне диапазона случайных портов сессии"
            );
        }
    }

    #[test]
    fn session_ports_are_random_and_distinct() {
        let mut locals = std::collections::HashSet::new();
        for _ in 0..8 {
            let ports = SessionPorts::allocate();
            let all = [
                ports.local,
                ports.clash,
                ports.shim,
                ports.xray_shim,
                ports.xray_metrics,
            ];
            let unique: std::collections::HashSet<u16> = all.iter().copied().collect();
            assert_eq!(
                unique.len(),
                all.len(),
                "порты одной сессии должны быть разными"
            );
            for port in all {
                assert!(
                    (20_000..60_000).contains(&port),
                    "порт {port} вне диапазона случайных портов сессии"
                );
            }
            locals.insert(ports.local);
        }
        assert!(
            locals.len() > 1,
            "локальный порт не должен быть константой между сессиями"
        );
    }

    #[test]
    fn proxy_config_uses_session_local_port_and_local_addr_matches() {
        // Тот же путь, что и в connect(): выбранный порт попадает в mixed-inbound
        // sing-box и в адрес, который показывает UI.
        let ports = SessionPorts::allocate();
        let profile = crate::models::Profile {
            id: "x".into(),
            name: "t".into(),
            outbound: crate::models::Outbound::Socks {
                server: "1.2.3.4".into(),
                port: 1080,
                username: None,
                password: None,
            },
            subscription_id: None,
        };
        let cfg = crate::config::generate(
            &profile,
            crate::models::Mode::Proxy,
            ports.local,
            &crate::models::Routing::default(),
            None,
            &[],
            false,
            crate::models::TunStack::default(),
        );
        assert_eq!(cfg["inbounds"][0]["listen_port"], ports.local);
        assert_eq!(
            local_proxy_addr_for(ports.local),
            format!("127.0.0.1:{}", ports.local)
        );
    }

    /// Форма TUN-конфига: sniff + hijack-dns + обход LAN, DNS-правило RU.
    fn xdrive_tun_config() -> serde_json::Value {
        json!({
            "dns": {
                "servers": [
                    { "type": "https", "tag": "remote", "server": "8.8.8.8" },
                    { "type": "local", "tag": "local" }
                ],
                "final": "remote",
                "rules": [
                    { "domain_suffix": [".ru"], "action": "route", "server": "local" }
                ]
            },
            "route": {
                "final": "proxy",
                "rules": [
                    { "action": "sniff" },
                    { "protocol": "dns", "action": "hijack-dns" },
                    { "ip_is_private": true, "outbound": "direct" }
                ]
            }
        })
    }

    #[test]
    fn xdrive_tun_rules_bypass_tun_by_process_name() {
        let mut cfg = xdrive_tun_config();
        apply_xdrive_direct_rules(&mut cfg, "xray.exe");

        let rules = cfg["route"]["rules"].as_array().unwrap();
        assert_eq!(rules.len(), 4, "process-правило вставлено ровно одно");
        assert_eq!(
            rules[2],
            json!({ "process_name": ["xray.exe"], "outbound": "direct" }),
            "правило процесса — сразу после sniff и hijack-dns"
        );
        // Прежние правила сохранены и не переставлены.
        assert_eq!(rules[0], json!({ "action": "sniff" }));
        assert_eq!(rules[1], json!({ "protocol": "dns", "action": "hijack-dns" }));
        assert_eq!(rules[3], json!({ "ip_is_private": true, "outbound": "direct" }));

        let dns_rules = cfg["dns"]["rules"].as_array().unwrap();
        assert_eq!(dns_rules.len(), 2);
        assert_eq!(
            dns_rules[0],
            json!({ "process_name": ["xray.exe"], "action": "route", "server": "local" }),
            "DNS шима — первым правилом на системный резолвер"
        );
        // Прежнее DNS-правило осталось следом, без изменений.
        assert_eq!(
            dns_rules[1],
            json!({ "domain_suffix": [".ru"], "action": "route", "server": "local" })
        );
    }

    #[test]
    fn xdrive_creates_dns_rules_when_only_servers_are_present() {
        // Дефолтная маршрутизация: `dns` есть, а списка правил нет вовсе.
        let mut cfg = xdrive_tun_config();
        cfg["dns"].as_object_mut().unwrap().remove("rules");

        apply_xdrive_direct_rules(&mut cfg, "xray.exe");

        assert_eq!(
            cfg["dns"]["rules"],
            json!([{ "process_name": ["xray.exe"], "action": "route", "server": "local" }])
        );
    }

    #[test]
    fn xdrive_direct_rules_skip_proxy_config() {
        // Proxy-режим: ни route, ни dns в конфиге Xray нет — блок обязан быть no-op.
        let mut cfg = json!({ "inbounds": [], "outbounds": [] });
        apply_xdrive_direct_rules(&mut cfg, "xray.exe");
        assert_eq!(cfg, json!({ "inbounds": [], "outbounds": [] }));
    }

    #[test]
    fn xdrive_direct_rules_are_not_duplicated_on_second_call() {
        let mut cfg = xdrive_tun_config();
        apply_xdrive_direct_rules(&mut cfg, "xray.exe");
        let once = cfg.clone();

        apply_xdrive_direct_rules(&mut cfg, "xray.exe");

        assert_eq!(cfg, once, "повторный вызов не должен дублировать правила");
    }

    #[test]
    fn awg_domain_endpoint_is_pinned_to_session_ip() {
        let conf = "[Interface]\r\nPrivateKey = TEST\r\n[Peer]\r\nEndpoint = vpn.example.com:45826\r\n";
        let pinned = pin_awg_endpoint(
            conf,
            "vpn.example.com",
            45826,
            "203.0.113.10".parse().unwrap(),
        )
        .unwrap();
        assert_eq!(
            pinned,
            "[Interface]\r\nPrivateKey = TEST\r\n[Peer]\r\nEndpoint = 203.0.113.10:45826\r\n"
        );
        assert!(
            pin_awg_endpoint(conf, "wrong.example", 45826, "203.0.113.10".parse().unwrap())
                .is_err()
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn awg_endpoint_exclusion_keeps_existing_tun_exclusions() {
        let mut cfg = serde_json::json!({
            "inbounds": [{
                "type": "tun",
                "route_exclude_address": ["192.168.0.0/16"]
            }]
        });
        let ip = "203.0.113.10".parse().unwrap();
        super::exclude_endpoint_from_tun(&mut cfg, &[ip, ip]);
        assert_eq!(
            cfg["inbounds"][0]["route_exclude_address"],
            serde_json::json!(["192.168.0.0/16", "203.0.113.10/32"])
        );
    }

    #[test]
    fn geoip_validation_rejects_html_and_truncated_data() {
        let mut valid = b"SRS\x01".to_vec();
        valid.resize(10_000, 0);
        assert!(valid_geoip(&valid));
        assert!(!valid_geoip(b"<html>rate limited</html>"));
        assert!(!valid_geoip(b"SRS\x01short"));
    }

    #[test]
    fn vpn_routes_keep_specific_networks_and_drop_default_hijacks() {
        let routes = parse_vpn_route_prefixes(
            "0.0.0.0/0\n0.0.0.0/1\n128.0.0.0/1\n10.44.0.0/16\n\
             100.96.0.0/11\n203.0.113.0/24\n198.18.0.0/15\n10.44.0.0/16\nbad\n",
        );
        assert_eq!(
            routes,
            vec!["10.44.0.0/16", "100.96.0.0/11", "203.0.113.0/24"]
        );
    }

    #[test]
    fn macos_awg_drops_only_empty_concealment_packets() {
        let config = "[Interface]\r\nI1 = <b 0x01>\r\nI2 =\r\nI3 = ''\r\nI4 = \"\"\r\nI5 = <b 0x05>\r\nJc = 5\r\n[Peer]\r\nPublicKey = PUB\r\n";
        let normalized = normalize_awg_config_for_macos(config, true);

        assert!(normalized.contains("I1 = <b 0x01>\r\n"));
        assert!(normalized.contains("I5 = <b 0x05>\r\n"));
        assert!(normalized.contains("Jc = 5\r\n"));
        assert!(!normalized.contains("I2 ="));
        assert!(!normalized.contains("I3 ="));
        assert!(!normalized.contains("I4 ="));
    }

    #[test]
    fn macos_awg_preserves_config_without_empty_i_fields_exactly() {
        let config = "[Interface]\nI2 = <b 0x02>\n[Peer]\nEndpoint = 1.2.3.4:1234";
        assert_eq!(normalize_awg_config_for_macos(config, true), config);
    }

    #[test]
    fn macos_awg_drops_ipv6_routes_when_the_network_has_no_ipv6() {
        let config = "[Interface]\r\nAddress = 10.8.1.7/32\r\n[Peer]\r\nAllowedIPs = 0.0.0.0/0, ::/0, 10.0.0.0/8, 2001:db8::/32\r\nEndpoint = 192.0.2.1:51820\r\n";
        let normalized = normalize_awg_config_for_macos(config, false);

        assert!(normalized.contains("AllowedIPs = 0.0.0.0/0, 10.0.0.0/8\r\n"));
        assert!(!normalized.contains("::/0"));
        assert!(!normalized.contains("2001:db8::/32"));
        assert!(normalized.contains("Endpoint = 192.0.2.1:51820\r\n"));
    }

    #[test]
    fn macos_awg_keeps_ipv6_routes_when_the_network_supports_ipv6() {
        let config = "[Peer]\nAllowedIPs = 0.0.0.0/0, ::/0\n";
        assert_eq!(normalize_awg_config_for_macos(config, true), config);
    }

    /// A9: разбор DoH-ответа (`application/dns-json`) — только A/AAAA,
    /// IPv4 первыми, CNAME и мусор игнорируются.
    #[test]
    fn doh_answers_parse_a_and_aaaa() {
        let body = r#"{
            "Status": 0,
            "Answer": [
                { "name": "vpn.example.com", "type": 5, "data": "alias.example.net" },
                { "name": "vpn.example.com", "type": 1, "data": "5.6.7.8" },
                { "name": "vpn.example.com", "type": 28, "data": "2001:db8::1" },
                { "name": "vpn.example.com", "type": 1, "data": "5.6.7.8" },
                { "name": "vpn.example.com", "type": 1, "data": "not-an-ip" }
            ]
        }"#;
        let ips = parse_doh_answers(body);
        assert_eq!(
            ips,
            vec![
                "5.6.7.8".parse::<std::net::IpAddr>().unwrap(),
                "2001:db8::1".parse::<std::net::IpAddr>().unwrap(),
            ],
            "IPv4 первым, без дублей, без CNAME"
        );
        // Невалидный JSON / пустой ответ — пусто, без паники.
        assert!(parse_doh_answers("<html>oops</html>").is_empty());
        assert!(parse_doh_answers("{}").is_empty());
        assert!(parse_doh_answers(r#"{"Answer":[]}"#).is_empty());
    }

    /// Домен в DoH-URL экранируется (домен приходит из импорта/подписки).
    #[test]
    fn doh_url_percent_encodes_host() {
        assert_eq!(
            doh_url("1.1.1.1", "vpn.example.com", "A"),
            "https://1.1.1.1/dns-query?name=vpn.example.com&type=A"
        );
        assert_eq!(
            doh_url("8.8.8.8", "evil.example.com&type=AAAA#x", "AAAA"),
            "https://8.8.8.8/dns-query?name=evil.example.com%26type%3DAAAA%23x&type=AAAA"
        );
        // IPv6-литерал (для полноты) тоже не ломает запрос.
        assert_eq!(
            doh_url("1.1.1.1", "2001:db8::1", "A"),
            "https://1.1.1.1/dns-query?name=2001%3Adb8%3A%3A1&type=A"
        );
    }
}
