//! Доменные модели UniGate.
//!
//! Сериализуются в camelCase, чтобы фронтенд получал идиоматичный для TS JSON.
//! Зеркальные типы — в `src/lib/types.ts` (держать синхронно).

use serde::{Deserialize, Serialize};

/// Поддерживаемый протокол исходящего соединения.
///
/// Теговый enum (`{ "type": "socks", ... }`) → на фронте это discriminated union.
/// На Phase 1 заведены протоколы для первого подключения (Phase 3);
/// остальные (Hysteria2, AmneziaWG, Shadowsocks, VMess, VLESS, Trojan, TUIC)
/// добавляются в свои фазы.
/// Общие TLS-параметры для протоколов поверх TLS (trojan/vless/vmess/tuic).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct TlsOpts {
    #[serde(default)]
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sni: Option<String>,
    #[serde(default)]
    pub insecure: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alpn: Vec<String>,
    /// uTLS fingerprint (например, "firefox"). Пусто (`None`) => генератор
    /// конфига подставляет "chrome" по умолчанию (см. `config::apply_tls`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    /// Reality public key (если используется Reality).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reality_public_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reality_short_id: Option<String>,
    /// Мультиплексирование (smux) — opt-in. `None`/`false` (по умолчанию) =>
    /// ключа `multiplex` в конфиге нет, поведение прежнее.
    /// Поддерживается sing-box только для TCP-протоколов (Trojan/VLESS/VMess);
    /// TUIC (QUIC) `multiplex` не принимает — см. `config::apply_multiplex`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mux: Option<bool>,
}

/// Необязательная привязка исходящих соединений к интерфейсу/адресу (B8).
///
/// opt-in: `None` => в конфиг ничего не эмитится. Локальная настройка профиля
/// (не часть share-ссылки): привязка к Wi-Fi-интерфейсу ломается при переходе
/// на LTE, поэтому по умолчанию выключена.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct BindOpts {
    /// Имя интерфейса ОС (`bind_interface` в sing-box).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bind_interface: Option<String>,
    /// Исходный IPv4-адрес (`inet4_bind_address` в sing-box, `sendThrough` в Xray).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inet4_bind_address: Option<String>,
}

/// Транспорт. Отсутствие (None у outbound) = обычный TCP.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum Transport {
    Xhttp {
        path: Option<String>,
        host: Option<String>,
        mode: Option<String>,
        extra: Option<serde_json::Value>,
    },
    Ws {
        #[serde(skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        host: Option<String>,
    },
    Grpc {
        #[serde(skip_serializing_if = "Option::is_none")]
        service_name: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum Outbound {
    Socks {
        server: String,
        port: u16,
        #[serde(skip_serializing_if = "Option::is_none")]
        username: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        password: Option<String>,
    },
    Http {
        server: String,
        port: u16,
        #[serde(skip_serializing_if = "Option::is_none")]
        username: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        password: Option<String>,
        #[serde(default)]
        tls: bool,
    },
    Hysteria2 {
        server: String,
        port: u16,
        password: String,
        /// TLS SNI (`tls.server_name`). Если пусто — sing-box возьмёт адрес сервера.
        #[serde(skip_serializing_if = "Option::is_none")]
        sni: Option<String>,
        /// Не проверять сертификат (`tls.insecure`).
        #[serde(default)]
        insecure: bool,
        /// Пароль обфускации Salamander (`obfs.password`), если используется.
        #[serde(skip_serializing_if = "Option::is_none")]
        obfs_password: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        up_mbps: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        down_mbps: Option<u32>,
    },
    Shadowsocks {
        server: String,
        port: u16,
        /// Шифр (например, "aes-256-gcm", "chacha20-ietf-poly1305", "2022-blake3-aes-256-gcm").
        method: String,
        password: String,
    },
    Trojan {
        server: String,
        port: u16,
        password: String,
        #[serde(default)]
        tls: TlsOpts,
        #[serde(skip_serializing_if = "Option::is_none")]
        transport: Option<Transport>,
        /// Привязка к интерфейсу/IP (opt-in, B8): `None` => не эмитится.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bind: Option<BindOpts>,
    },
    Vless {
        server: String,
        port: u16,
        uuid: String,
        /// flow (например, "xtls-rprx-vision"); пусто — без flow.
        #[serde(skip_serializing_if = "Option::is_none")]
        flow: Option<String>,
        #[serde(default)]
        tls: TlsOpts,
        #[serde(skip_serializing_if = "Option::is_none")]
        transport: Option<Transport>,
        /// Привязка к интерфейсу/IP (opt-in, B8): `None` => не эмитится.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bind: Option<BindOpts>,
    },
    Vmess {
        server: String,
        port: u16,
        uuid: String,
        #[serde(default)]
        alter_id: u32,
        /// Шифрование (auto/aes-128-gcm/chacha20-poly1305/none).
        #[serde(skip_serializing_if = "Option::is_none")]
        security: Option<String>,
        #[serde(default)]
        tls: TlsOpts,
        #[serde(skip_serializing_if = "Option::is_none")]
        transport: Option<Transport>,
        /// Привязка к интерфейсу/IP (opt-in, B8): `None` => не эмитится.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bind: Option<BindOpts>,
    },
    Naive {
        server: String,
        port: u16,
        username: String,
        password: String,
        /// UDP over HTTP/3 (CONNECT-UDP, RFC 9298). Включено по умолчанию;
        /// старые профили без поля тоже получают true.
        #[serde(default = "default_true")]
        udp_over_http3: bool,
    },
    Tuic {
        server: String,
        port: u16,
        uuid: String,
        password: String,
        /// Контроль перегрузки (cubic/new_reno/bbr).
        #[serde(skip_serializing_if = "Option::is_none")]
        congestion_control: Option<String>,
        #[serde(default)]
        tls: TlsOpts,
        /// Привязка к интерфейсу/IP (opt-in, B8): `None` => не эмитится.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bind: Option<BindOpts>,
    },
    /// AmneziaWG — обрабатывается отдельным движком (amneziawg.exe), НЕ sing-box.
    /// `config` — готовый `.conf` (формат wg-quick + Jc/Jmin/S/H/I).
    AmneziaWg {
        config: String,
        /// Адрес/порт сервера — только для отображения.
        server: String,
        port: u16,
    },
    /// XDRIVE — транспорт Xray-core поверх облачного хранилища (Google Drive).
    /// Обслуживается движком Xray (как XHTTP), сюда попадает только конфиг профиля.
    Xdrive {
        /// Тип сервиса хранения (напр. "google-drive").
        service: String,
        /// Идентификатор папки в хранилище.
        remote_folder: String,
        /// Секреты сервиса (client id, client secret, refresh token).
        secrets: Vec<String>,
        /// UUID транспорта.
        uuid: String,
        /// Параметры шифрования Xray (напр. "mlkem768x25519plus.native.0rtt...").
        encryption: String,
        /// Привязка к интерфейсу/IP (opt-in, B8): `None` => не эмитится.
        /// В Xray используется только `inet4_bind_address` (`sendThrough`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bind: Option<BindOpts>,
    },
}

impl Outbound {
    pub fn uses_xhttp(&self) -> bool {
        matches!(self, Self::Vless { transport: Some(Transport::Xhttp { .. }), .. })
    }

    /// Профиль обслуживается движком Xray (XDRIVE), а не sing-box.
    pub fn uses_xdrive(&self) -> bool {
        matches!(self, Self::Xdrive { .. })
    }
}

/// Проверяет TLS-параметры outbound перед сохранением и подключением.
///
/// Reality требует настоящий домен маскировки (SNI):
/// - без SNI sing-box не может построить Reality-рукопожатие (или свалится на IP);
/// - IP-литерал в SNI ломает проверку сертификата/маскировку.
///
/// Self-steal (SNI = собственный домен, который резолвится в этот же сервер и
/// отдаёт реальный сайт) допустим — поэтому равенство SNI и адреса сервера НЕ
/// запрещается.
///
/// Вызывается из `import_profile` и `connect()` (desktop и Android).
pub fn validate_tls(outbound: &Outbound) -> Result<(), String> {
    validate_bind(outbound)?;
    let tls = match outbound {
        Outbound::Trojan { tls, .. }
        | Outbound::Vless { tls, .. }
        | Outbound::Vmess { tls, .. }
        | Outbound::Tuic { tls, .. } => tls,
        _ => return Ok(()),
    };
    if tls.reality_public_key.is_none() {
        return Ok(());
    }
    let sni = tls
        .sni
        .as_deref()
        .map(str::trim)
        .filter(|sni| !sni.is_empty())
        .ok_or_else(|| {
            "Reality-профиль без SNI: укажите домен маскировки (sni)".to_string()
        })?;
    if sni.parse::<std::net::IpAddr>().is_ok()
        // `[2001:db8::1]` — тоже литерал: `IpAddr` не парсит скобки, а в SNI
        // скобочная форма всё равно не валидный домен и ломает рукопожатие.
        || sni
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok()
    {
        return Err(format!(
            "Reality SNI «{sni}» не может быть IP-адресом — нужен домен маскировки"
        ));
    }
    Ok(())
}

/// B8: опечатка в `inet4_bind_address` роняет ядро при старте («unable to parse
/// IP»), поэтому валидируем IPv4-адрес при сохранении/подключении. Пустое поле —
/// «не задано». Имя интерфейса не проверяем (на Windows оно локализовано).
fn validate_bind(outbound: &Outbound) -> Result<(), String> {
    let bind = match outbound {
        Outbound::Trojan { bind, .. }
        | Outbound::Vless { bind, .. }
        | Outbound::Vmess { bind, .. }
        | Outbound::Tuic { bind, .. }
        | Outbound::Xdrive { bind, .. } => bind,
        _ => return Ok(()),
    };
    if let Some(addr) = bind
        .as_ref()
        .and_then(|b| b.inet4_bind_address.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if addr.parse::<std::net::Ipv4Addr>().is_err() {
            return Err(format!(
                "Привязка к IP «{addr}» некорректна — нужен IPv4-адрес (например 192.168.1.50)"
            ));
        }
    }
    Ok(())
}

/// Профиль подключения: именованная обёртка над одним outbound.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub outbound: Outbound,
    /// Id подписки, если профиль создан из неё (для обновления/удаления).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
}

/// Подписка: URL со списком серверов, обновляемый по требованию.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Subscription {
    pub id: String,
    pub name: String,
    pub url: String,
    /// Сколько профилей создано из подписки при последнем обновлении.
    #[serde(default)]
    pub count: usize,
    #[serde(default)]
    pub skipped: usize,
    /// Метка последнего обновления (UNIX-время, секунды).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
}

/// Состояние подключения. Теговый enum, чтобы фронт мог матчить по `state`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ConnectionState {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    Disconnecting,
    Error {
        message: String,
    },
}

/// Тема оформления.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

/// Режим работы: локальный прокси (без админа) или TUN (полный VPN, нужен админ).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Proxy,
    Tun,
}

/// Сетевой стек TUN-инбаунда — как sing-box обрабатывает перехваченный трафик.
/// Значения совпадают со строками sing-box (`inbounds[].stack`).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TunStack {
    /// Userspace TCP/IP (gVisor) внутри процесса sing-box. Совместим с
    /// виртуальными адаптерами (Docker/Hyper-V/VirtualBox), но под высоким
    /// packet-per-second (игры) дороже по CPU. По умолчанию.
    #[default]
    Gvisor,
    /// Стек ядра ОС — быстрее и без userspace-оверхеда, но рядом с виртуальными
    /// адаптерами может не поймать часть трафика.
    System,
    /// system для TCP + gvisor для UDP.
    Mixed,
}

impl TunStack {
    /// Строка для `inbounds[].stack` sing-box.
    pub fn as_singbox(self) -> &'static str {
        match self {
            TunStack::Gvisor => "gvisor",
            TunStack::System => "system",
            TunStack::Mixed => "mixed",
        }
    }
}

/// Режим раздельного туннелирования по приложениям (только TUN).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AppMode {
    /// Все приложения через туннель (кроме обходов LAN/RU).
    #[default]
    Off,
    /// Только выбранные приложения через туннель, остальные — напрямую.
    Only,
    /// Выбранные приложения напрямую, остальные — через туннель.
    Except,
}

/// Настройки маршрутизации (split-tunneling). Действуют в TUN-режиме, для
/// sing-box-протоколов (не AmneziaWG).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct Routing {
    /// LAN (приватные IP) — напрямую, мимо туннеля.
    pub bypass_lan: bool,
    /// Windows: совместимость с одновременно активным OpenVPN/другим VPN.
    /// Сохраняет его конкретные маршруты и освобождает системный DNS из TUN,
    /// но не отдаёт второму VPN обычный интернет. Требует `bypass_lan`, по умолчанию выключена.
    #[serde(default)]
    pub vpn_compatibility: bool,
    /// RU-трафик (geoip-ru + домены .ru/.рф/.su) — напрямую.
    pub bypass_ru: bool,
    /// «Весь трафик через туннель»: игнорировать RU-обход и split по
    /// приложениям, не эмитить direct-правила. Убирает отпечаток «один
    /// пользователь сидит с двух IP» (часть трафика — домашний IP, часть — VPN).
    /// LAN по-прежнему остаётся нативной (route_exclude_address), т.к. это не
    /// часть отпечатка, а рабочая необходимость (роутеры/принтеры/RDP).
    #[serde(default)]
    pub strict: bool,
    /// Режим по приложениям.
    pub app_mode: AppMode,
    /// Приложения, идущие через VPN (режим Only). Имена процессов (напр. "telegram.exe").
    #[serde(default)]
    pub only_apps: Vec<String>,
    /// Приложения, идущие напрямую (режим Except).
    #[serde(default)]
    pub except_apps: Vec<String>,
    /// B5: предпочтение «только зашифрованный DNS» (по умолчанию включено).
    /// Информационный флаг: НЕ меняет DNS-механизм `generate_tun`. Нужен, чтобы
    /// UI предупреждал, когда выбранные обходы (RU / per-app Only / совместимость
    /// с другим VPN) резолвят DNS вне туннеля. Старые настройки без поля → true.
    #[serde(default = "default_true")]
    pub encrypted_dns_only: bool,
}

impl Default for Routing {
    fn default() -> Self {
        Self {
            bypass_lan: false,
            vpn_compatibility: false,
            bypass_ru: false,
            strict: false,
            app_mode: AppMode::default(),
            only_apps: Vec::new(),
            except_apps: Vec::new(),
            encrypted_dns_only: true,
        }
    }
}

/// Пользовательские настройки приложения. Персистятся на диск.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub theme: Theme,
    /// Язык интерфейса: "ru" | "en".
    pub language: String,
    /// Автоподключение к активному профилю при старте.
    pub auto_connect: bool,
    /// Id профиля, выбранного активным (если есть).
    pub active_profile_id: Option<String>,
    /// Режим работы (proxy/tun).
    pub mode: Mode,
    /// Сетевой стек TUN (см. `TunStack`). По умолчанию gvisor.
    #[serde(default)]
    pub tun_stack: TunStack,
    /// Маршрутизация / split-tunneling.
    #[serde(default)]
    pub routing: Routing,
    /// Закрытие окна сворачивает в трей (а не выходит).
    #[serde(default = "default_true")]
    pub minimize_to_tray: bool,
    /// Windows: запускаться с правами администратора без UAC-запроса — через
    /// задачу Планировщика с RunLevel=Highest (создаётся один раз под UAC).
    /// На других ОС игнорируется.
    #[serde(default)]
    pub admin_launch: bool,
}

/// Запускаемое Android-приложение для per-app split tunneling.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledApp {
    pub package_name: String,
    pub name: String,
    pub icon: String,
}

fn default_true() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            language: "ru".to_string(),
            auto_connect: false,
            active_profile_id: None,
            mode: Mode::default(),
            tun_stack: TunStack::default(),
            routing: Routing::default(),
            minimize_to_tray: true,
            admin_launch: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xdrive_serde_roundtrip() {
        let o = Outbound::Xdrive {
            service: "google-drive".into(),
            remote_folder: "FOLDER123".into(),
            secrets: vec!["cid".into(), "csec".into(), "rt".into()],
            uuid: "d2ba22ac-bcb9-46db-946e-ea777bffea7d".into(),
            encryption: "mlkem768x25519plus.native.0rtt.AAAA".into(),
            bind: None,
        };
        let j = serde_json::to_value(&o).unwrap();
        assert_eq!(j["type"], "xdrive");
        assert_eq!(j["remoteFolder"], "FOLDER123"); // camelCase, не remote_folder
        assert_eq!(j["secrets"].as_array().unwrap().len(), 3);
        let back: Outbound = serde_json::from_value(j).unwrap();
        assert_eq!(back, o);
        assert!(o.uses_xdrive());
        assert!(!Outbound::Socks{server:"x".into(),port:1,username:None,password:None}.uses_xdrive());
    }

    /// VLESS+Reality с заданным SNI (или без него).
    fn reality_profile(server: &str, sni: Option<&str>) -> Outbound {
        Outbound::Vless {
            server: server.into(),
            port: 443,
            uuid: "uuid".into(),
            flow: Some("xtls-rprx-vision".into()),
            tls: TlsOpts {
                enabled: true,
                sni: sni.map(String::from),
                reality_public_key: Some("PBK".into()),
                reality_short_id: Some("ab".into()),
                ..TlsOpts::default()
            },
            transport: None,
            bind: None,
        }
    }

    #[test]
    fn reality_requires_domain_sni() {
        // без SNI — ошибка
        assert!(validate_tls(&reality_profile("1.2.3.4", None)).is_err());
        assert!(validate_tls(&reality_profile("1.2.3.4", Some("   "))).is_err());
        // SNI-литерал IP — ошибка
        assert!(validate_tls(&reality_profile("1.2.3.4", Some("1.2.3.4"))).is_err());
        assert!(validate_tls(&reality_profile("1.2.3.4", Some("2001:db8::1"))).is_err());
        // скобочный IPv6-литерал — тоже IP, а не домен
        assert!(validate_tls(&reality_profile("1.2.3.4", Some("[2001:db8::1]"))).is_err());
        assert!(validate_tls(&reality_profile("1.2.3.4", Some("[1.2.3.4]"))).is_err());
        // self-steal: SNI = собственный домен, совпадающий с адресом сервера — допустим
        assert!(validate_tls(&reality_profile("vpn.example.com", Some("vpn.example.com"))).is_ok());
        // чужой/соседний домен маскировки — ок
        assert!(validate_tls(&reality_profile("1.2.3.4", Some("www.leparisien.fr"))).is_ok());
        // без Reality SNI не требуется
        let plain = Outbound::Vless {
            server: "1.2.3.4".into(),
            port: 443,
            uuid: "uuid".into(),
            flow: None,
            tls: TlsOpts { enabled: true, ..TlsOpts::default() },
            transport: None,
            bind: None,
        };
        assert!(validate_tls(&plain).is_ok());
    }

    /// B5: старые настройки (без поля) получают `true`, явный `false` сохраняется.
    #[test]
    fn encrypted_dns_only_serde_default_true() {
        let old: Routing = serde_json::from_value(serde_json::json!({
            "bypassLan": true,
            "bypassRu": true,
            "appMode": "off",
            "onlyApps": [],
            "exceptApps": []
        }))
        .unwrap();
        assert!(old.encrypted_dns_only);
        assert!(Routing::default().encrypted_dns_only);

        let off: Routing = serde_json::from_value(serde_json::json!({
            "encryptedDnsOnly": false
        }))
        .unwrap();
        assert!(!off.encrypted_dns_only);

        // camelCase в JSON, флаг переживает round-trip.
        let j = serde_json::to_value(Routing::default()).unwrap();
        assert_eq!(j["encryptedDnsOnly"], true);
        assert_eq!(
            serde_json::from_value::<Routing>(j).unwrap(),
            Routing::default()
        );
    }

    /// B8: `bind` — opt-in, старые профили без поля десериализуются как `None`
    /// (в JSON его нет), а заданный — round-trip'ится.
    #[test]
    fn bind_is_optional_and_roundtrips() {
        let old: Outbound = serde_json::from_value(serde_json::json!({
            "type": "vless",
            "server": "1.2.3.4",
            "port": 443,
            "uuid": "u",
            "tls": { "enabled": true }
        }))
        .unwrap();
        assert!(matches!(old, Outbound::Vless { bind: None, .. }));

        let o = Outbound::Vless {
            server: "1.2.3.4".into(),
            port: 443,
            uuid: "u".into(),
            flow: None,
            tls: TlsOpts::default(),
            transport: None,
            bind: Some(BindOpts {
                bind_interface: Some("Ethernet".into()),
                inet4_bind_address: Some("192.168.1.50".into()),
            }),
        };
        let j = serde_json::to_value(&o).unwrap();
        assert_eq!(j["bind"]["bindInterface"], "Ethernet");
        assert_eq!(j["bind"]["inet4BindAddress"], "192.168.1.50");
        assert_eq!(serde_json::from_value::<Outbound>(j).unwrap(), o);

        // mux по умолчанию не сериализуется.
        let tls = TlsOpts::default();
        let j = serde_json::to_value(&tls).unwrap();
        assert!(j.get("mux").is_none());
    }

    #[test]
    fn rejects_bad_bind_ip() {
        let mk = |ip: &str| Outbound::Vless {
            server: "1.2.3.4".into(),
            port: 443,
            uuid: "u".into(),
            flow: None,
            tls: TlsOpts::default(),
            transport: None,
            bind: Some(BindOpts {
                bind_interface: None,
                inet4_bind_address: Some(ip.into()),
            }),
        };
        assert!(validate_tls(&mk("999.1.1.1")).is_err());
        assert!(validate_tls(&mk("not-an-ip")).is_err());
        assert!(validate_tls(&mk("192.168.1.5")).is_ok());
        // пустое поле = «не задано», не ошибка
        assert!(validate_tls(&mk("")).is_ok());
    }
}
