//! Импорт профиля из share-ссылки или JSON.
//!
//! Поддержаны ссылки: `hysteria2://`/`hy2://`, `vless://`, `trojan://`,
//! `tuic://`, `ss://`, `vmess://`, `xdrive://`, а также JSON sing-box (одиночный
//! outbound или полный конфиг с `outbounds`) и полный Xray JSON (XHTTP/XDRIVE).

use crate::models::{BindOpts, Outbound, TlsOpts, Transport};
use base64::{engine::general_purpose, Engine};
use serde_json::Value;
use std::collections::HashMap;
use url::Url;

type Params = HashMap<String, String>;

/// Разбирает ввод (ссылка или JSON) в `(имя, outbound)`.
pub fn parse(input: &str) -> Result<(String, Outbound), String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("пустой ввод".into());
    }
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        from_json(trimmed)
    } else {
        from_link(trimmed)
    }
}

// --- ссылки ------------------------------------------------------------------

fn from_link(s: &str) -> Result<(String, Outbound), String> {
    // vpn:// — контейнер Amnezia (qCompress+base64), разбираем отдельно
    if s.starts_with("vpn://") {
        return from_amnezia(s);
    }
    // ss:// и vmess:// разбираем вручную (base64 ломает обычный URL-парсер)
    if let Some(rest) = s.strip_prefix("ss://") {
        return parse_shadowsocks(rest);
    }
    if let Some(rest) = s.strip_prefix("vmess://") {
        return parse_vmess(rest);
    }
    // xdrive:// — base64url(JSON) дескриптор профиля, тоже ломает URL-парсер
    if let Some(rest) = s.strip_prefix("xdrive://") {
        return parse_xdrive(rest);
    }

    let url = Url::parse(s).map_err(|e| format!("ссылка не распознана: {e}"))?;
    match url.scheme() {
        "hysteria2" | "hy2" => parse_hysteria2(&url),
        "vless" => parse_vless(&url),
        "trojan" => parse_trojan(&url),
        "tuic" => parse_tuic(&url),
        "naive+https" => parse_naive(&url),
        other => Err(format!(
            "протокол ссылки «{other}» пока не поддерживается"
        )),
    }
}

fn parse_hysteria2(url: &Url) -> Result<(String, Outbound), String> {
    let server = host_of(url)?;
    let port = url.port().unwrap_or(443);
    let password = decode(url.username());
    let p = params_of(url);

    Ok((
        name_of(url, || format!("Hysteria2 {server}")),
        Outbound::Hysteria2 {
            server,
            port,
            password,
            sni: p.get("sni").or_else(|| p.get("peer")).cloned().filter(non_empty),
            insecure: is_true(p.get("insecure").or_else(|| p.get("allowInsecure"))),
            obfs_password: p
                .get("obfs-password")
                .or_else(|| p.get("obfs_password"))
                .cloned()
                .filter(non_empty),
            up_mbps: p.get("up").or_else(|| p.get("upmbps")).and_then(|v| parse_mbps(v)),
            down_mbps: p.get("down").or_else(|| p.get("downmbps")).and_then(|v| parse_mbps(v)),
        },
    ))
}

fn parse_vless(url: &Url) -> Result<(String, Outbound), String> {
    let server = host_of(url)?;
    let port = url.port().unwrap_or(443);
    let uuid = decode(url.username());
    let p = params_of(url);
    let transport = if p.get("type").is_some_and(|t| matches!(t.to_ascii_lowercase().as_str(), "xhttp" | "splithttp")) {
        // XHTTP обслуживает Xray: TLS и Reality оба поддерживаются, а VLESS
        // Encryption и flow — нет (Reality+XHTTP их не использует).
        let security = p.get("security").map(|s| s.to_ascii_lowercase());
        if !matches!(security.as_deref(), Some("tls") | Some("reality"))
            || p.get("encryption").is_some_and(|s| s != "none")
            || p.get("flow").is_some_and(non_empty)
        {
            return Err("Поддерживается VLESS + TLS/Reality + XHTTP без VLESS Encryption и flow".into());
        }
        if security.as_deref() == Some("reality") && !p.get("pbk").is_some_and(non_empty) {
            return Err("Reality-ссылка XHTTP без public key (pbk)".into());
        }
        if security.as_deref() == Some("tls") && p.get("pbk").is_some_and(non_empty) {
            return Err("Для Reality-ключа XHTTP требуется security=reality".into());
        }
        let extra = p.get("extra").filter(|s| !s.is_empty()).map(|s| {
            serde_json::from_str::<Value>(s).ok().filter(Value::is_object)
                .ok_or("Некорректный параметр XHTTP extra")
        }).transpose()?;
        Some(Transport::Xhttp {
            path: p.get("path").cloned().filter(non_empty),
            host: p.get("host").cloned().filter(non_empty),
            mode: p.get("mode").cloned().filter(non_empty),
            extra,
        })
    } else {
        build_transport(&p)
    };

    Ok((
        name_of(url, || format!("VLESS {server}")),
        Outbound::Vless {
            server,
            port,
            uuid,
            flow: p.get("flow").cloned().filter(non_empty),
            tls: build_tls(&p, true),
            transport,
            bind: None,
        },
    ))
}

fn parse_trojan(url: &Url) -> Result<(String, Outbound), String> {
    let server = host_of(url)?;
    let port = url.port().unwrap_or(443);
    let password = decode(url.username());
    let p = params_of(url);

    Ok((
        name_of(url, || format!("Trojan {server}")),
        Outbound::Trojan {
            server,
            port,
            password,
            tls: build_tls(&p, true),
            transport: build_transport(&p),
            bind: None,
        },
    ))
}

fn parse_naive(url: &Url) -> Result<(String, Outbound), String> {
    let server = host_of(url)?;
    let username = decode(url.username());
    let password = decode(url.password().unwrap_or_default());
    if username.is_empty() || password.is_empty() {
        return Err("Для NaïveProxy нужны логин и пароль".into());
    }
    if !matches!(url.path(), "" | "/") || url.query().is_some() {
        return Err("Поддерживается базовая ссылка naive+https без пути и параметров".into());
    }
    Ok((
        name_of(url, || format!("NaïveProxy {server}")),
        Outbound::Naive { server, port: url.port().unwrap_or(443), username, password, udp_over_http3: true },
    ))
}

fn parse_tuic(url: &Url) -> Result<(String, Outbound), String> {
    let server = host_of(url)?;
    let port = url.port().unwrap_or(443);
    let uuid = decode(url.username());
    let password = decode(url.password().unwrap_or(""));
    let p = params_of(url);

    Ok((
        name_of(url, || format!("TUIC {server}")),
        Outbound::Tuic {
            server,
            port,
            uuid,
            password,
            congestion_control: p
                .get("congestion_control")
                .cloned()
                .filter(non_empty),
            tls: build_tls(&p, true),
            bind: None,
        },
    ))
}

fn parse_shadowsocks(rest: &str) -> Result<(String, Outbound), String> {
    let (body, name) = match rest.split_once('#') {
        Some((b, n)) => (b, decode(n)),
        None => (rest, String::new()),
    };
    let body = body.split('?').next().unwrap_or(body); // отбрасываем plugin-параметры

    let (method, password, server, port) = if let Some((userinfo, hostport)) = body.rsplit_once('@')
    {
        // SIP002: userinfo = base64(method:password) или открытым текстом
        let creds = b64_decode(userinfo).unwrap_or_else(|| userinfo.to_string());
        let (m, p) = creds
            .split_once(':')
            .ok_or("ss: не удалось разобрать method:password")?;
        let (h, port) = split_hostport(hostport)?;
        (m.to_string(), p.to_string(), h, port)
    } else {
        // legacy: base64(method:password@host:port)
        let decoded = b64_decode(body).ok_or("ss: не удалось декодировать base64")?;
        let (creds, hostport) = decoded
            .rsplit_once('@')
            .ok_or("ss: неверный формат после декодирования")?;
        let (m, p) = creds.split_once(':').ok_or("ss: нет method:password")?;
        let (h, port) = split_hostport(hostport)?;
        (m.to_string(), p.to_string(), h, port)
    };

    let name = if name.is_empty() {
        format!("Shadowsocks {server}")
    } else {
        name
    };
    Ok((
        name,
        Outbound::Shadowsocks {
            server,
            port,
            method,
            password,
        },
    ))
}

fn parse_vmess(rest: &str) -> Result<(String, Outbound), String> {
    let json = b64_decode(rest).ok_or("vmess: не удалось декодировать base64")?;
    let v: Value = serde_json::from_str(&json).map_err(|e| format!("vmess: JSON: {e}"))?;

    let server = v.get("add").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let port = v.get("port").and_then(flexible_u64).unwrap_or(0) as u16;
    let uuid = v.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let alter_id = v.get("aid").and_then(flexible_u64).unwrap_or(0) as u32;
    let security = v.get("scy").and_then(|x| x.as_str()).map(String::from).filter(non_empty);

    let tls_on = v.get("tls").and_then(|x| x.as_str()).map(|s| s == "tls").unwrap_or(false);
    let host = v.get("host").and_then(|x| x.as_str()).map(String::from).filter(non_empty);
    let mut tls = TlsOpts::default();
    if tls_on {
        tls.enabled = true;
        tls.sni = v
            .get("sni")
            .and_then(|x| x.as_str())
            .map(String::from)
            .filter(non_empty)
            .or_else(|| host.clone());
    }

    let transport = match v.get("net").and_then(|x| x.as_str()) {
        Some("ws") => Some(Transport::Ws {
            path: v.get("path").and_then(|x| x.as_str()).map(String::from).filter(non_empty),
            host,
        }),
        Some("grpc") => Some(Transport::Grpc {
            service_name: v.get("path").and_then(|x| x.as_str()).map(String::from).filter(non_empty),
        }),
        _ => None,
    };

    let name = v
        .get("ps")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("VMess {server}"));

    Ok((
        name,
        Outbound::Vmess {
            server,
            port,
            uuid,
            alter_id,
            security,
            tls,
            transport,
            bind: None,
        },
    ))
}

// --- XDRIVE ------------------------------------------------------------------

/// `xdrive://base64url_no_pad(JSON)` — компактный дескриптор профиля XDRIVE.
/// Ключи спецификации: `{v, ps, service, folder, secrets, id, enc}`; `v` информативный
/// (игнорируем для forward-compat), `ps` — имя профиля.
fn parse_xdrive(rest: &str) -> Result<(String, Outbound), String> {
    let json = b64_decode(rest).ok_or("xdrive: не удалось декодировать base64")?;
    let v: Value = serde_json::from_str(&json).map_err(|e| format!("xdrive: JSON: {e}"))?;

    let name = v
        .get("ps")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("XDRIVE")
        .to_string();

    let outbound = xdrive_outbound(
        xstr(&v, "service"),
        xstr(&v, "folder"),
        xdrive_secrets(v.get("secrets")),
        xstr(&v, "id"),
        xstr(&v, "enc"),
    )?;
    Ok((name, outbound))
}

/// Проверяет формат VLESS Encryption `mlkem768x25519plus.<mode>.<rtt>.<tail>` —
/// ровно то, что разбирает Xray (infra/conf/vless.go). Битый payload роняет Xray
/// паникой `slice bounds out of range`, а профиль import-only — починить его
/// потом негде. Отсеиваем такие входы до запуска ядра.
fn valid_mlkem_encryption(enc: &str) -> bool {
    let parts: Vec<&str> = enc.split('.').collect();
    if parts.len() < 4 || parts[0] != "mlkem768x25519plus" {
        return false;
    }
    if !matches!(parts[1], "native" | "xorpub" | "random") {
        return false;
    }
    if !matches!(parts[2], "0rtt" | "1rtt") {
        return false;
    }
    let mut padding = 0usize;
    for seg in &parts[3..] {
        if seg.len() < 20 {
            padding += seg.len() + 1;
        } else if !matches!(
            general_purpose::URL_SAFE_NO_PAD.decode(seg.as_bytes()),
            Ok(b) if b.len() == 32 || b.len() == 1184
        ) {
            return false;
        }
    }
    // Xray срезает префикс "mlkem768x25519plus.<mode>.<rtt>." (27 + len(rtt)),
    // затем при padding>0 берёт [padding:]; длиннее хвоста — паника.
    let prefix = 27 + parts[2].len();
    enc.len() >= prefix && padding <= enc.len() - prefix
}

/// Собирает и валидирует XDRIVE-профиль — общий путь для ссылки и Xray JSON.
fn xdrive_outbound(
    service: String,
    remote_folder: String,
    secrets: Vec<String>,
    uuid: String,
    encryption: String,
) -> Result<Outbound, String> {
    // Структурные поля тримим: пробелы в дескрипторе иначе дают навсегда
    // сломанный профиль (import-only, починить негде). secrets-токены не трогаем.
    let service = service.trim().to_string();
    let remote_folder = remote_folder.trim().to_string();
    let uuid = uuid.trim().to_string();
    if service.is_empty() {
        return Err("XDRIVE: не указан сервис хранения (service)".into());
    }
    // Модель хранит только google-drive. Бэкенды s3/template/local требуют
    // блоков xdriveSettings (s3{endpoint,region,bucket}, template), которых у
    // нас нет: такой профиль импортировался бы, но молча ломался при каждом
    // подключении, а починить его негде (ручной формы нет). Отсеиваем сразу.
    if service != "google-drive" && service != "Google Drive" {
        return Err("XDRIVE: поддерживается только сервис google-drive".into());
    }
    // Канонизируем "Google Drive" → "google-drive": Xray 26.11.9 объявил
    // "Google Drive" deprecated и предупреждает при старте.
    let service = "google-drive".to_string();
    if remote_folder.is_empty() {
        return Err("XDRIVE: не указана папка в хранилище (remoteFolder)".into());
    }
    if uuid.is_empty() {
        return Err("XDRIVE: не указан id (UUID) транспорта".into());
    }
    // google-drive требует РОВНО 3 secrets в порядке ClientID, ClientSecret,
    // RefreshToken (xray-core: transport_method.go и drive.go — `len != 3` →
    // ошибка при core.New). Иначе профиль импортировался бы, но падал при каждом
    // подключении, а починить его негде (import-only). Отсеиваем сразу.
    if secrets.len() != 3 || secrets.iter().any(|s| s.trim().is_empty()) {
        return Err(
            "XDRIVE: google-drive требует ровно 3 secrets (ClientID, ClientSecret, RefreshToken)"
                .into(),
        );
    }
    // Xray 26.11.9 не стартует XDRIVE без VLESS Encryption — отсеиваем до запуска ядра.
    let encryption = encryption.trim();
    if encryption.is_empty() || encryption.eq_ignore_ascii_case("none") {
        return Err(
            "XDRIVE требует VLESS Encryption (mlkem…) — возьмите ссылку/конфиг с encryption".into(),
        );
    }
    // Битый mlkem-payload роняет Xray паникой (slice bounds), а профиль import-only.
    if !valid_mlkem_encryption(encryption) {
        return Err("XDRIVE: некорректный encryption (mlkem…) — проверьте ссылку/конфиг".into());
    }
    Ok(Outbound::Xdrive {
        service,
        remote_folder,
        secrets,
        uuid,
        encryption: encryption.to_string(),
        bind: None,
    })
}

/// `secrets` из дескриптора/`xdriveSettings`: массив строк (нестроковые станут пустыми
/// и будут отклонены валидацией). Для google-drive требуется ровно 3 элемента
/// (ClientID/ClientSecret/RefreshToken) — проверяется в `xdrive_outbound`.
fn xdrive_secrets(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|x| x.as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default()
}

// --- Amnezia vpn:// -----------------------------------------------------------

/// Декодирует контейнер Amnezia `vpn://` и мапит поддержанный контейнер в Outbound.
/// Формат: base64url(qCompress) = [4 байта BE длина][zlib(JSON)].
fn from_amnezia(s: &str) -> Result<(String, Outbound), String> {
    let blob = s.trim_start_matches("vpn://").trim();
    let bytes = b64_decode_bytes(blob).ok_or("vpn://: не удалось декодировать base64")?;
    if bytes.len() < 5 {
        return Err("vpn://: слишком короткие данные".into());
    }
    // пропускаем 4-байтовый префикс длины qCompress, распаковываем zlib
    let mut decoder = flate2::read::ZlibDecoder::new(&bytes[4..]);
    let mut json = String::new();
    std::io::Read::read_to_string(&mut decoder, &mut json)
        .map_err(|e| format!("vpn://: распаковка не удалась: {e}"))?;
    let cfg: Value = serde_json::from_str(&json).map_err(|e| format!("vpn://: JSON: {e}"))?;

    let default = cfg.get("defaultContainer").and_then(|v| v.as_str()).unwrap_or("");
    let containers = cfg
        .get("containers")
        .and_then(|v| v.as_array())
        .ok_or("vpn://: нет containers")?;
    let container = containers
        .iter()
        .find(|c| c.get("container").and_then(|v| v.as_str()) == Some(default))
        .or_else(|| containers.first())
        .ok_or("vpn://: пустой список containers")?;
    let ctype = container.get("container").and_then(|v| v.as_str()).unwrap_or("");

    let name = cfg
        .get("description")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| cfg.get("hostName").and_then(|v| v.as_str()))
        .unwrap_or("Amnezia")
        .to_string();

    if ctype.contains("xray") {
        let last = container
            .get("xray")
            .and_then(|x| x.get("last_config"))
            .and_then(|v| v.as_str())
            .ok_or("vpn://: нет xray.last_config")?;
        let xray: Value =
            serde_json::from_str(last).map_err(|e| format!("vpn://: xray config: {e}"))?;
        Ok((name, xray_to_outbound(&xray)?))
    } else if ctype.contains("awg") || ctype.contains("wireguard") {
        let awg = container
            .get("awg")
            .or_else(|| container.get("wireguard"))
            .ok_or("vpn://: контейнер без объекта awg/wireguard")?;
        // last_config (JSON-строка) содержит готовый .conf и mtu
        let last: Option<Value> = awg
            .get("last_config")
            .and_then(|v| v.as_str())
            .and_then(|s| serde_json::from_str(s).ok());
        // .conf: awg.config либо last_config.config
        let raw = awg
            .get("config")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .or_else(|| {
                last.as_ref()?
                    .get("config")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
            })
            .ok_or("vpn://: не найден .conf (awg.config / last_config.config)")?;
        // DNS из контейнера (конфиг рассчитан на них; вторичный обычно публичный фолбэк)
        let dns1 = cfg.get("dns1").and_then(|v| v.as_str()).unwrap_or("1.1.1.1");
        let dns2 = cfg.get("dns2").and_then(|v| v.as_str()).unwrap_or("1.0.0.1");
        let mut conf = raw
            .replace("$PRIMARY_DNS", dns1)
            .replace("$SECONDARY_DNS", dns2);
        // MTU как у клиента Amnezia (из awg.mtu или last_config.mtu) — если в .conf его нет
        if !conf.contains("MTU") {
            let mtu = awg
                .get("mtu")
                .and_then(flexible_u64)
                .or_else(|| last.as_ref().and_then(|l| l.get("mtu")).and_then(flexible_u64));
            if let Some(m) = mtu {
                conf = conf.replacen("[Interface]\n", &format!("[Interface]\nMTU = {m}\n"), 1);
            }
        }
        let (server, port) = awg_endpoint(&conf).unwrap_or_else(|| {
            let host = cfg.get("hostName").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let port = awg.get("port").and_then(flexible_u64).unwrap_or(0) as u16;
            (host, port)
        });
        Ok((name, Outbound::AmneziaWg { config: conf, server, port }))
    } else if ctype.contains("openvpn") {
        Err("OpenVPN-контейнер не поддерживается (sing-box без OpenVPN)".into())
    } else {
        Err(format!("контейнер Amnezia «{ctype}» пока не поддержан"))
    }
}

/// Берёт первый «боевой» outbound из Xray-конфига и мапит в наш Outbound.
fn xray_to_outbound(xray: &Value) -> Result<Outbound, String> {
    let outbounds = xray
        .get("outbounds")
        .and_then(|v| v.as_array())
        .ok_or("xray: нет outbounds")?;
    let ob = outbounds
        .iter()
        .find(|o| {
            matches!(
                o.get("protocol").and_then(|v| v.as_str()),
                Some("vless") | Some("vmess") | Some("trojan") | Some("shadowsocks")
            )
        })
        .ok_or("xray: нет поддерживаемого outbound (vless/vmess/trojan/ss)")?;

    let proto = ob.get("protocol").and_then(|v| v.as_str()).unwrap_or("");
    let settings = ob.get("settings");
    let stream = ob.get("streamSettings");

    match proto {
        "vless" => {
            // XDRIVE живёт в плоских settings {address,port,id,encryption} без vnext,
            // поэтому распознаём его ДО vnext_first и не идём через Transport.
            if xray_network(stream) == Some("xdrive") {
                return xdrive_from_xray(settings, stream);
            }
            let node = vnext_first(settings)?;
            let user = users_first(node)?;
            let (tls, transport) = xray_stream(stream);
            // XHTTP обслуживает Xray: пропускаем TLS и Reality, но не VLESS
            // Encryption и не flow (Reality+XHTTP их не использует).
            if matches!(transport.as_ref(), Some(Transport::Xhttp { .. }))
                && (!tls.enabled || xopt(user, "flow").is_some() ||
                    xopt(user, "encryption").is_some_and(|s| s != "none"))
            {
                return Err("Поддерживается VLESS + TLS/Reality + XHTTP без VLESS Encryption и flow".into());
            }
            if matches!(transport.as_ref(), Some(Transport::Xhttp { .. }))
                && xray_stream_security(stream) == Some("reality")
                && tls.reality_public_key.is_none()
            {
                return Err("Reality-профиль XHTTP без publicKey".into());
            }
            Ok(Outbound::Vless {
                server: xstr(node, "address"),
                port: xport(node),
                uuid: xstr(user, "id"),
                flow: xopt(user, "flow"),
                tls,
                transport,
                bind: None,
            })
        }
        "vmess" => {
            let node = vnext_first(settings)?;
            let user = users_first(node)?;
            let (tls, transport) = xray_stream_no_xhttp(stream, "VMess")?;
            Ok(Outbound::Vmess {
                server: xstr(node, "address"),
                port: xport(node),
                uuid: xstr(user, "id"),
                alter_id: user.get("alterId").and_then(Value::as_u64).unwrap_or(0) as u32,
                security: xopt(user, "security"),
                tls,
                transport,
                bind: None,
            })
        }
        "trojan" => {
            let srv = servers_first(settings)?;
            let (tls, transport) = xray_stream_no_xhttp(stream, "Trojan")?;
            Ok(Outbound::Trojan {
                server: xstr(srv, "address"),
                port: xport(srv),
                password: xstr(srv, "password"),
                tls,
                transport,
                bind: None,
            })
        }
        "shadowsocks" => {
            let srv = servers_first(settings)?;
            xray_stream_no_xhttp(stream, "Shadowsocks")?;
            Ok(Outbound::Shadowsocks {
                server: xstr(srv, "address"),
                port: xport(srv),
                method: xstr(srv, "method"),
                password: xstr(srv, "password"),
            })
        }
        other => Err(format!("xray: протокол «{other}» пока не поддержан")),
    }
}

/// XHTTP и XDRIVE поддерживаются только для VLESS (через Xray); sing-box их не знает,
/// поэтому для остальных протоколов отклоняем импорт сразу, а не падением ядра.
fn xray_stream_no_xhttp(
    stream: Option<&Value>,
    proto: &str,
) -> Result<(TlsOpts, Option<Transport>), String> {
    let (tls, transport) = xray_stream(stream);
    if matches!(transport, Some(Transport::Xhttp { .. })) {
        return Err(format!("XHTTP поддерживается только для VLESS, не для {proto}"));
    }
    if xray_network(stream) == Some("xdrive") {
        return Err(format!("XDRIVE поддерживается только для VLESS, не для {proto}"));
    }
    Ok((tls, transport))
}

/// XDRIVE-аутбаунд Xray (VLESS с `network:"xdrive"`) → наш профиль.
fn xdrive_from_xray(settings: Option<&Value>, stream: Option<&Value>) -> Result<Outbound, String> {
    let flat = settings.unwrap_or(&Value::Null);
    let x = stream
        .and_then(|s| s.get("xdriveSettings"))
        .ok_or("xray: нет streamSettings.xdriveSettings")?;
    xdrive_outbound(
        xstr(x, "service"),
        xstr(x, "remoteFolder"),
        xdrive_secrets(x.get("secrets")),
        xstr(flat, "id"),
        xstr(flat, "encryption"),
    )
}

/// Имя транспорта Xray (`streamSettings.network`).
fn xray_network(stream: Option<&Value>) -> Option<&str> {
    stream.and_then(|s| s.get("network")).and_then(Value::as_str)
}

/// Режим безопасности Xray (`streamSettings.security`: tls/reality/none).
fn xray_stream_security(stream: Option<&Value>) -> Option<&str> {
    stream.and_then(|s| s.get("security")).and_then(Value::as_str)
}

/// streamSettings Xray → (TlsOpts, Transport).
fn xray_stream(stream: Option<&Value>) -> (TlsOpts, Option<Transport>) {
    let Some(stream) = stream else {
        return (TlsOpts::default(), None);
    };
    let security = stream.get("security").and_then(|v| v.as_str()).unwrap_or("none");
    let mut tls = TlsOpts::default();
    match security {
        "reality" => {
            let r = stream.get("realitySettings");
            tls.enabled = true;
            tls.sni = r.and_then(|x| xopt(x, "serverName"));
            tls.fingerprint = r.and_then(|x| xopt(x, "fingerprint"));
            tls.reality_public_key = r.and_then(|x| xopt(x, "publicKey"));
            tls.reality_short_id = r.and_then(|x| xopt(x, "shortId"));
        }
        "tls" => {
            let t = stream.get("tlsSettings");
            tls.enabled = true;
            tls.sni = t.and_then(|x| xopt(x, "serverName"));
            tls.fingerprint = t.and_then(|x| xopt(x, "fingerprint"));
            tls.alpn = t.and_then(|x| x.get("alpn")).and_then(Value::as_array)
                .map(|list| list.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                .unwrap_or_default();
            tls.insecure = t
                .and_then(|x| x.get("allowInsecure"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
        }
        _ => {}
    }

    let network = stream.get("network").and_then(|v| v.as_str()).unwrap_or("tcp");
    let transport = match network {
        "xhttp" | "splithttp" => {
            let x = stream.get("xhttpSettings").or_else(|| stream.get("splithttpSettings"));
            Some(Transport::Xhttp {
                path: x.and_then(|x| xopt(x, "path")),
                host: x.and_then(|x| xopt(x, "host")),
                mode: x.and_then(|x| xopt(x, "mode")),
                extra: x.and_then(|x| x.get("extra")).filter(|v| v.is_object()).cloned(),
            })
        }
        "ws" => {
            let ws = stream.get("wsSettings");
            Some(Transport::Ws {
                path: ws.and_then(|x| xopt(x, "path")),
                host: ws
                    .and_then(|x| x.get("headers"))
                    .and_then(|h| h.get("Host"))
                    .and_then(|v| v.as_str())
                    .map(String::from)
                    .filter(|s| !s.is_empty()),
            })
        }
        "grpc" => Some(Transport::Grpc {
            service_name: stream.get("grpcSettings").and_then(|x| xopt(x, "serviceName")),
        }),
        _ => None,
    };
    (tls, transport)
}

fn vnext_first(settings: Option<&Value>) -> Result<&Value, String> {
    settings
        .and_then(|s| s.get("vnext"))
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .ok_or("xray: нет settings.vnext".into())
}

fn servers_first(settings: Option<&Value>) -> Result<&Value, String> {
    settings
        .and_then(|s| s.get("servers"))
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .ok_or("xray: нет settings.servers".into())
}

fn users_first(node: &Value) -> Result<&Value, String> {
    node.get("users")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .ok_or("xray: нет users".into())
}

fn xstr(v: &Value, key: &str) -> String {
    v.get(key).and_then(|x| x.as_str()).unwrap_or_default().to_string()
}

fn xopt(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(|x| x.as_str()).map(String::from).filter(|s| !s.is_empty())
}

fn xport(v: &Value) -> u16 {
    v.get("port")
        .and_then(flexible_u64)
        .unwrap_or(443) as u16
}

/// Достаёт `Endpoint = host:port` из текста AmneziaWG `.conf`.
fn awg_endpoint(conf: &str) -> Option<(String, u16)> {
    for line in conf.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Endpoint") {
            let val = rest
                .trim_start_matches(|c: char| c == '=' || c.is_whitespace())
                .trim();
            let (host, port) = val.rsplit_once(':')?;
            return Some((host.to_string(), port.parse().ok()?));
        }
    }
    None
}

// --- JSON --------------------------------------------------------------------

fn from_json(s: &str) -> Result<(String, Outbound), String> {
    let value: Value = serde_json::from_str(s).map_err(|e| format!("JSON не распознан: {e}"))?;
    if value.get("outbounds").and_then(Value::as_array).is_some_and(|list| {
        list.iter().any(|ob| ob.get("protocol").is_some())
    }) {
        let outbound = xray_to_outbound(&value)?;
        if outbound.uses_xhttp() {
            return Ok(("VLESS XHTTP".into(), outbound));
        }
        if outbound.uses_xdrive() {
            return Ok(("XDRIVE".into(), outbound));
        }
        return Err(
            "Импорт полного Xray JSON доступен только для VLESS + TLS + XHTTP и XDRIVE".into(),
        );
    }

    let ob = if let Some(arr) = value.get("outbounds").and_then(|v| v.as_array()) {
        arr.iter()
            .find(|o| {
                let t = o.get("type").and_then(|t| t.as_str()).unwrap_or("");
                !matches!(t, "direct" | "block" | "dns" | "selector" | "urltest")
            })
            .ok_or("в конфиге нет подходящего outbound")?
    } else {
        &value
    };

    let outbound = outbound_from_singbox(ob)?;
    let name = ob
        .get("tag")
        .and_then(|t| t.as_str())
        .map(|t| t.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Импортированный профиль".to_string());

    Ok((name, outbound))
}

fn outbound_from_singbox(o: &Value) -> Result<Outbound, String> {
    if o.pointer("/transport/type").and_then(Value::as_str) == Some("xhttp") {
        return Err("Для XHTTP используйте ссылку VLESS или конфиг Xray".into());
    }
    let kind = o
        .get("type")
        .and_then(|v| v.as_str())
        .ok_or("у outbound нет поля type")?;
    let server = req_str(o, "server");
    let port = o.get("server_port").and_then(Value::as_u64).unwrap_or(0) as u16;
    let opt = |name: &str| o.get(name).and_then(|v| v.as_str()).map(String::from).filter(non_empty);

    match kind {
        "naive" => {
            let username = req_str(o, "username");
            let password = req_str(o, "password");
            let port = o.get("server_port").and_then(Value::as_u64)
                .and_then(|p| u16::try_from(p).ok()).filter(|p| *p != 0)
                .ok_or("Для NaïveProxy нужен действительный порт")?;
            if server.is_empty() || username.is_empty() || password.is_empty() {
                return Err("Для NaïveProxy нужны сервер, логин и пароль".into());
            }
            if o.get("quic").and_then(Value::as_bool) == Some(true)
                || o.get("tls").is_some_and(|tls| tls != &serde_json::json!({ "enabled": true }))
                || o.get("extra_headers").is_some()
                || o.get("udp_over_tcp").is_some()
            {
                return Err("Поддерживается базовый NaïveProxy поверх HTTPS".into());
            }
            let udp_over_http3 = o.get("udp_over_http3").and_then(Value::as_bool).unwrap_or(true);
            Ok(Outbound::Naive { server, port, username, password, udp_over_http3 })
        }
        "hysteria2" => {
            let tls = o.get("tls");
            Ok(Outbound::Hysteria2 {
                server,
                port,
                password: req_str(o, "password"),
                sni: tls.and_then(|t| t.get("server_name")).and_then(|v| v.as_str()).map(String::from),
                insecure: tls.and_then(|t| t.get("insecure")).and_then(Value::as_bool).unwrap_or(false),
                obfs_password: o.get("obfs").and_then(|ob| ob.get("password")).and_then(|v| v.as_str()).map(String::from),
                up_mbps: o.get("up_mbps").and_then(Value::as_u64).map(|n| n as u32),
                down_mbps: o.get("down_mbps").and_then(Value::as_u64).map(|n| n as u32),
            })
        }
        "socks" => Ok(Outbound::Socks {
            server,
            port,
            username: opt("username"),
            password: opt("password"),
        }),
        "http" => Ok(Outbound::Http {
            server,
            port,
            username: opt("username"),
            password: opt("password"),
            tls: o.get("tls").and_then(|t| t.get("enabled")).and_then(Value::as_bool).unwrap_or(false),
        }),
        "shadowsocks" => Ok(Outbound::Shadowsocks {
            server,
            port,
            method: req_str(o, "method"),
            password: req_str(o, "password"),
        }),
        "trojan" => {
            let mut tls = tls_from_singbox(o.get("tls"));
            tls.mux = mux_from_singbox(o);
            Ok(Outbound::Trojan {
                server,
                port,
                password: req_str(o, "password"),
                tls,
                transport: transport_from_singbox(o.get("transport")),
                bind: bind_from_singbox(o),
            })
        }
        "vless" => {
            let mut tls = tls_from_singbox(o.get("tls"));
            tls.mux = mux_from_singbox(o);
            Ok(Outbound::Vless {
                server,
                port,
                uuid: req_str(o, "uuid"),
                flow: opt("flow"),
                tls,
                transport: transport_from_singbox(o.get("transport")),
                bind: bind_from_singbox(o),
            })
        }
        "vmess" => {
            let mut tls = tls_from_singbox(o.get("tls"));
            tls.mux = mux_from_singbox(o);
            Ok(Outbound::Vmess {
                server,
                port,
                uuid: req_str(o, "uuid"),
                alter_id: o.get("alter_id").and_then(Value::as_u64).unwrap_or(0) as u32,
                security: opt("security"),
                tls,
                transport: transport_from_singbox(o.get("transport")),
                bind: bind_from_singbox(o),
            })
        }
        "tuic" => {
            let mut tls = tls_from_singbox(o.get("tls"));
            // TUIC `multiplex` не поддерживает (см. config::apply_multiplex) —
            // игнорируем поле, чтобы профиль не тянул за собой невалидный конфиг.
            tls.mux = None;
            Ok(Outbound::Tuic {
                server,
                port,
                uuid: req_str(o, "uuid"),
                password: req_str(o, "password"),
                congestion_control: opt("congestion_control"),
                tls,
                bind: bind_from_singbox(o),
            })
        }
        other => Err(format!("тип outbound «{other}» пока не поддерживается")),
    }
}

/// `multiplex` (sing-box) → `TlsOpts.mux`. Нет поля → `None` (поведение прежнее).
fn mux_from_singbox(o: &Value) -> Option<bool> {
    o.get("multiplex")
        .and_then(|m| m.get("enabled"))
        .and_then(Value::as_bool)
}

/// `bind_interface`/`inet4_bind_address` (sing-box) → `BindOpts`. Нет полей → `None`.
fn bind_from_singbox(o: &Value) -> Option<BindOpts> {
    let bind_interface = o
        .get("bind_interface")
        .and_then(Value::as_str)
        .map(String::from)
        .filter(non_empty);
    let inet4_bind_address = o
        .get("inet4_bind_address")
        .and_then(Value::as_str)
        .map(String::from)
        .filter(non_empty);
    if bind_interface.is_none() && inet4_bind_address.is_none() {
        return None;
    }
    Some(BindOpts {
        bind_interface,
        inet4_bind_address,
    })
}

fn tls_from_singbox(t: Option<&Value>) -> TlsOpts {
    let Some(t) = t else { return TlsOpts::default() };
    let mut tls = TlsOpts {
        enabled: t.get("enabled").and_then(Value::as_bool).unwrap_or(false),
        sni: t.get("server_name").and_then(|v| v.as_str()).map(String::from),
        insecure: t.get("insecure").and_then(Value::as_bool).unwrap_or(false),
        ..Default::default()
    };
    if let Some(alpn) = t.get("alpn").and_then(|v| v.as_array()) {
        tls.alpn = alpn.iter().filter_map(|x| x.as_str().map(String::from)).collect();
    }
    tls.fingerprint = t.get("utls").and_then(|u| u.get("fingerprint")).and_then(|v| v.as_str()).map(String::from);
    if let Some(r) = t.get("reality") {
        tls.reality_public_key = r.get("public_key").and_then(|v| v.as_str()).map(String::from);
        tls.reality_short_id = r.get("short_id").and_then(|v| v.as_str()).map(String::from);
    }
    tls
}

fn transport_from_singbox(t: Option<&Value>) -> Option<Transport> {
    let t = t?;
    match t.get("type").and_then(|v| v.as_str())? {
        "ws" => Some(Transport::Ws {
            path: t.get("path").and_then(|v| v.as_str()).map(String::from),
            host: t.get("headers").and_then(|h| h.get("Host")).and_then(|v| v.as_str()).map(String::from),
        }),
        "grpc" => Some(Transport::Grpc {
            service_name: t.get("service_name").and_then(|v| v.as_str()).map(String::from),
        }),
        _ => None,
    }
}

// --- общие хелперы -----------------------------------------------------------

fn build_tls(p: &Params, default_enabled: bool) -> TlsOpts {
    let security = p.get("security").map(|s| s.to_lowercase());
    let mut enabled = match security.as_deref() {
        Some("tls") | Some("reality") | Some("xtls") => true,
        Some("none") | Some("") => false,
        _ => default_enabled,
    };
    let reality_public_key = p.get("pbk").cloned().filter(non_empty);
    if reality_public_key.is_some() {
        enabled = true;
    }
    if !enabled {
        return TlsOpts::default();
    }
    TlsOpts {
        enabled: true,
        sni: p.get("sni").or_else(|| p.get("peer")).cloned().filter(non_empty),
        insecure: is_true(p.get("insecure").or_else(|| p.get("allowInsecure"))),
        alpn: p
            .get("alpn")
            .map(|a| a.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
            .unwrap_or_default(),
        fingerprint: p.get("fp").cloned().filter(non_empty),
        reality_short_id: p.get("sid").cloned().filter(non_empty),
        reality_public_key,
        mux: None,
    }
}

fn build_transport(p: &Params) -> Option<Transport> {
    match p.get("type").map(|s| s.to_lowercase()).as_deref() {
        Some("ws") => Some(Transport::Ws {
            path: p.get("path").cloned().filter(non_empty),
            host: p.get("host").cloned().filter(non_empty),
        }),
        Some("grpc") => Some(Transport::Grpc {
            service_name: p
                .get("serviceName")
                .or_else(|| p.get("servicename"))
                .cloned()
                .filter(non_empty),
        }),
        _ => None,
    }
}

fn params_of(url: &Url) -> Params {
    url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect()
}

fn host_of(url: &Url) -> Result<String, String> {
    Ok(url.host_str().ok_or("в ссылке нет адреса сервера")?.to_string())
}

fn name_of(url: &Url, fallback: impl FnOnce() -> String) -> String {
    url.fragment()
        .map(decode)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(fallback)
}

fn split_hostport(s: &str) -> Result<(String, u16), String> {
    let (host, port) = s.rsplit_once(':').ok_or("ожидался host:port")?;
    let port = port.parse::<u16>().map_err(|_| "неверный порт")?;
    Ok((host.to_string(), port))
}

fn decode(s: &str) -> String {
    percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned()
}

fn b64_decode(s: &str) -> Option<String> {
    let s = s.trim().trim_end_matches('=');
    let bytes = general_purpose::STANDARD_NO_PAD
        .decode(s)
        .or_else(|_| general_purpose::URL_SAFE_NO_PAD.decode(s))
        .ok()?;
    String::from_utf8(bytes).ok()
}

/// Декод base64 в сырые байты (для бинарных контейнеров вроде Amnezia).
fn b64_decode_bytes(s: &str) -> Option<Vec<u8>> {
    let s = s.trim().trim_end_matches('=');
    general_purpose::URL_SAFE_NO_PAD
        .decode(s)
        .or_else(|_| general_purpose::STANDARD_NO_PAD.decode(s))
        .ok()
}

fn req_str(o: &Value, key: &str) -> String {
    o.get(key).and_then(|v| v.as_str()).unwrap_or_default().to_string()
}

fn flexible_u64(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

fn non_empty(s: &String) -> bool {
    !s.is_empty()
}

fn is_true(v: Option<&String>) -> bool {
    matches!(v.map(|s| s.as_str()), Some("1") | Some("true"))
}

/// Парсит ведущее число из строк вида "100", "100 mbps".
fn parse_mbps(s: &str) -> Option<u32> {
    let digits: String = s.trim().chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Реальный VLESS Encryption (43-симв. base64url-сегмент → 32 байта), валиден для Xray.
    const VALID_ENC: &str = "mlkem768x25519plus.native.0rtt.uUWqToWX_-DkXcgJtdmcmPwIr_BzVGQJPtASZ92Ku1I";

    #[test]
    fn ss_sip002() {
        let creds = general_purpose::STANDARD_NO_PAD.encode("aes-256-gcm:pass");
        let (name, ob) = parse(&format!("ss://{creds}@1.2.3.4:8388#nodeA")).unwrap();
        assert_eq!(name, "nodeA");
        match ob {
            Outbound::Shadowsocks { server, port, method, password } => {
                assert_eq!((server.as_str(), port), ("1.2.3.4", 8388));
                assert_eq!((method.as_str(), password.as_str()), ("aes-256-gcm", "pass"));
            }
            _ => panic!("expected shadowsocks"),
        }
    }

    #[test]
    fn ss_legacy() {
        let blob = general_purpose::STANDARD_NO_PAD.encode("chacha20-ietf-poly1305:pw@1.2.3.4:8388");
        let (_, ob) = parse(&format!("ss://{blob}#x")).unwrap();
        match ob {
            Outbound::Shadowsocks { method, password, port, .. } => {
                assert_eq!(method, "chacha20-ietf-poly1305");
                assert_eq!(password, "pw");
                assert_eq!(port, 8388);
            }
            _ => panic!("expected shadowsocks"),
        }
    }

    #[test]
    fn vless_reality_ws() {
        let link = "vless://11111111-1111-1111-1111-111111111111@1.2.3.4:443\
            ?security=reality&sni=ex.com&pbk=KEY&sid=ab&type=ws&path=%2Fp&flow=xtls-rprx-vision#myvless";
        let (name, ob) = parse(link).unwrap();
        assert_eq!(name, "myvless");
        match ob {
            Outbound::Vless { server, port, uuid, flow, tls, transport, .. } => {
                assert_eq!((server.as_str(), port), ("1.2.3.4", 443));
                assert_eq!(uuid, "11111111-1111-1111-1111-111111111111");
                assert_eq!(flow.as_deref(), Some("xtls-rprx-vision"));
                assert!(tls.enabled);
                assert_eq!(tls.sni.as_deref(), Some("ex.com"));
                assert_eq!(tls.reality_public_key.as_deref(), Some("KEY"));
                assert_eq!(tls.reality_short_id.as_deref(), Some("ab"));
                match transport {
                    Some(Transport::Ws { path, .. }) => assert_eq!(path.as_deref(), Some("/p")),
                    _ => panic!("expected ws"),
                }
            }
            _ => panic!("expected vless"),
        }
    }

    #[test]
    fn trojan_ws() {
        let (_, ob) = parse("trojan://secret@1.2.3.4:443?sni=ex.com&type=ws&path=%2Fp#t").unwrap();
        match ob {
            Outbound::Trojan { password, tls, transport, .. } => {
                assert_eq!(password, "secret");
                assert!(tls.enabled);
                assert_eq!(tls.sni.as_deref(), Some("ex.com"));
                assert!(matches!(transport, Some(Transport::Ws { .. })));
            }
            _ => panic!("expected trojan"),
        }
    }

    #[test]
    fn tuic_basic() {
        let (_, ob) = parse("tuic://uuidval:pw@1.2.3.4:443?congestion_control=bbr&sni=ex.com#x").unwrap();
        match ob {
            Outbound::Tuic { uuid, password, congestion_control, tls, .. } => {
                assert_eq!((uuid.as_str(), password.as_str()), ("uuidval", "pw"));
                assert_eq!(congestion_control.as_deref(), Some("bbr"));
                assert!(tls.enabled);
            }
            _ => panic!("expected tuic"),
        }
    }

    #[test]
    fn vmess_base64_json() {
        let json = r#"{"v":"2","ps":"myvmess","add":"1.2.3.4","port":"443","id":"uuidv","aid":"0","net":"ws","host":"ex.com","path":"/p","tls":"tls","sni":"ex.com","scy":"auto"}"#;
        let b64 = general_purpose::STANDARD_NO_PAD.encode(json);
        let (name, ob) = parse(&format!("vmess://{b64}")).unwrap();
        assert_eq!(name, "myvmess");
        match ob {
            Outbound::Vmess { server, port, uuid, security, tls, transport, .. } => {
                assert_eq!((server.as_str(), port), ("1.2.3.4", 443));
                assert_eq!(uuid, "uuidv");
                assert_eq!(security.as_deref(), Some("auto"));
                assert!(tls.enabled);
                assert_eq!(tls.sni.as_deref(), Some("ex.com"));
                assert!(matches!(transport, Some(Transport::Ws { .. })));
            }
            _ => panic!("expected vmess"),
        }
    }

    #[test]
    fn hysteria2_link_and_json() {
        let (_, ob) = parse("hysteria2://pw@1.2.3.4:443?sni=ex.com&insecure=1#h").unwrap();
        match ob {
            Outbound::Hysteria2 { password, sni, insecure, .. } => {
                assert_eq!(password, "pw");
                assert_eq!(sni.as_deref(), Some("ex.com"));
                assert!(insecure);
            }
            _ => panic!("expected hysteria2"),
        }

        let js = r#"{"type":"hysteria2","server":"1.2.3.4","server_port":443,"password":"pw","tls":{"server_name":"ex.com"}}"#;
        assert!(matches!(parse(js).unwrap().1, Outbound::Hysteria2 { .. }));
    }

    fn pack_amnezia(amnezia: &str) -> String {
        use std::io::Write;
        let mut enc =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(amnezia.as_bytes()).unwrap();
        let zlib = enc.finish().unwrap();
        let mut raw = (amnezia.len() as u32).to_be_bytes().to_vec();
        raw.extend_from_slice(&zlib);
        format!("vpn://{}", general_purpose::URL_SAFE_NO_PAD.encode(&raw))
    }

    #[test]
    fn amnezia_vpn_awg() {
        let conf = "[Interface]\nAddress = 10.8.1.7/32\nDNS = $PRIMARY_DNS, $SECONDARY_DNS\nPrivateKey = KEY\nJc = 5\n[Peer]\nPublicKey = PUB\nEndpoint = 1.2.3.4:34196\nAllowedIPs = 0.0.0.0/0, ::/0\n";
        // реальная структура: .conf и mtu внутри awg.last_config (JSON-строка)
        let last_config = serde_json::json!({ "config": conf, "mtu": "1376" }).to_string();
        let amnezia = serde_json::json!({
            "defaultContainer": "amnezia-awg2",
            "description": "FR-AWG",
            "hostName": "1.2.3.4",
            "dns1": "1.1.1.1",
            "dns2": "8.8.8.8",
            "containers": [ { "container": "amnezia-awg2", "awg": { "last_config": last_config, "port": "34196" } } ]
        })
        .to_string();

        let (name, ob) = parse(&pack_amnezia(&amnezia)).unwrap();
        assert_eq!(name, "FR-AWG");
        match ob {
            Outbound::AmneziaWg { config, server, port } => {
                assert_eq!((server.as_str(), port), ("1.2.3.4", 34196));
                assert!(config.contains("Jc = 5"));
                assert!(config.contains("DNS = 1.1.1.1, 8.8.8.8"));
                assert!(config.contains("MTU = 1376"));
                assert!(!config.contains("$PRIMARY_DNS"));
            }
            _ => panic!("expected amneziawg"),
        }
    }

    #[test]
    fn amnezia_vpn_awg31_preserves_new_engine_fields() {
        let conf = "[Interface]\nAddress = 10.8.1.7/32\nPrivateKey = KEY\nH1 = 100-200\nHeaderProtectionKey = HEADER_KEY\nContentPaddingAddition = 16-64\nRekeyAfterTime = 120-180\nRekeyTimeout = 3-5\nRejectAfterTime = 180-240\nKeepaliveTimeout = 10-15\nMaxHandshakeAttempts = 5-8\nRandomTrailers = on\nDisableCookies = off\n[Peer]\nPublicKey = PUB\nEndpoint = 192.0.2.1:51820\nAllowedIPs = 0.0.0.0/0, ::/0\n";
        let last_config = serde_json::json!({ "config": conf, "mtu": 1376 }).to_string();
        let amnezia = serde_json::json!({
            "defaultContainer": "amnezia-awg3",
            "description": "AWG 3.1",
            "hostName": "192.0.2.1",
            "containers": [{
                "container": "amnezia-awg3",
                "awg": { "last_config": last_config, "port": 51820, "protocol_version": 3 }
            }]
        })
        .to_string();

        let (_, outbound) = parse(&pack_amnezia(&amnezia)).unwrap();
        let Outbound::AmneziaWg { config, server, port } = outbound else {
            panic!("expected amneziawg");
        };
        assert_eq!((server.as_str(), port), ("192.0.2.1", 51820));
        for field in [
            "HeaderProtectionKey = HEADER_KEY",
            "ContentPaddingAddition = 16-64",
            "RekeyAfterTime = 120-180",
            "RekeyTimeout = 3-5",
            "RejectAfterTime = 180-240",
            "KeepaliveTimeout = 10-15",
            "MaxHandshakeAttempts = 5-8",
            "RandomTrailers = on",
            "DisableCookies = off",
        ] {
            assert!(config.contains(field), "missing {field}");
        }
    }

    #[test]
    fn vless_xhttp_reality_link_and_json() {
        // B7: Reality в XHTTP-ссылке (формат Xray: security=reality + pbk/sid/sni).
        let link = "vless://11111111-1111-1111-1111-111111111111@ex.com:443\
?encryption=none&security=reality&type=xhttp&path=%2Fxh&mode=packet-up\
&sni=www.example.com&fp=chrome&pbk=PUBKEY&sid=ab12#XR";
        let (name, o) = parse(link).unwrap();
        assert_eq!(name, "XR");
        let Outbound::Vless { tls, transport, flow, .. } = &o else {
            panic!("expected vless");
        };
        assert_eq!(flow, &None);
        assert!(tls.enabled);
        assert_eq!(tls.sni.as_deref(), Some("www.example.com"));
        assert_eq!(tls.fingerprint.as_deref(), Some("chrome"));
        assert_eq!(tls.reality_public_key.as_deref(), Some("PUBKEY"));
        assert_eq!(tls.reality_short_id.as_deref(), Some("ab12"));
        match transport {
            Some(Transport::Xhttp { path, mode, .. }) => {
                assert_eq!(path.as_deref(), Some("/xh"));
                assert_eq!(mode.as_deref(), Some("packet-up"));
            }
            other => panic!("expected Xhttp, got {other:?}"),
        }

        // Тот же профиль из полного Xray JSON (network:xhttp + security:reality).
        let json = serde_json::json!({"outbounds":[{"protocol":"vless","settings":{"vnext":[{
            "address":"ex.com","port":443,"users":[{"id":"11111111-1111-1111-1111-111111111111"}]}]},
            "streamSettings":{"network":"xhttp","security":"reality",
                "xhttpSettings":{"path":"/xh","mode":"packet-up"},
                "realitySettings":{"serverName":"www.example.com","publicKey":"PUBKEY",
                    "shortId":"ab12","fingerprint":"chrome"}}}]})
        .to_string();
        let (_, from_json) = parse(&json).unwrap();
        assert_eq!(from_json, o);

        // VLESS Encryption и flow по-прежнему не поддержаны.
        for bad in [
            "vless://u@ex.com:443?encryption=none&security=reality&type=xhttp&sni=a.com&pbk=PUBKEY&flow=xtls-rprx-vision",
            "vless://u@ex.com:443?security=tls&type=xhttp&encryption=mlkem768x25519plus.native.0rtt.AAAA",
            "vless://u@ex.com:443?security=none&type=xhttp&pbk=PUBKEY",
            "vless://u@ex.com:443?security=tls&type=xhttp&pbk=PUBKEY",
            // Reality без public key — Xray не сможет проверить сервер.
            "vless://u@ex.com:443?security=reality&type=xhttp&sni=a.com&sid=ab12",
        ] {
            assert!(parse(bad).is_err(), "должно быть отвергнуто: {bad}");
        }
    }

    #[test]
    fn xray_xhttp_rejected_for_non_vless() {
        let vmess = serde_json::json!({ "outbounds": [{
            "protocol": "vmess",
            "settings": { "vnext": [{ "address": "ex.com", "port": 443,
                "users": [{ "id": "11111111-1111-1111-1111-111111111111" }] }] },
            "streamSettings": { "network": "xhttp", "security": "tls" }
        }]});
        assert!(xray_to_outbound(&vmess).is_err());
        let trojan = serde_json::json!({ "outbounds": [{
            "protocol": "trojan",
            "settings": { "servers": [{ "address": "ex.com", "port": 443, "password": "p" }] },
            "streamSettings": { "network": "splithttp", "security": "tls" }
        }]});
        assert!(xray_to_outbound(&trojan).is_err());
    }

    #[test]
    fn xdrive_link_roundtrip() {
        let link = "xdrive://".to_string() + &general_purpose::URL_SAFE_NO_PAD.encode(
            serde_json::json!({"v":1,"ps":"FR Drive","service":"google-drive","folder":"F1",
                "secrets":["cid","csec","rt"],"id":"U1","enc": VALID_ENC}).to_string());
        let (name, o) = parse(&link).unwrap();
        assert_eq!(name, "FR Drive");
        match o { Outbound::Xdrive{service,remote_folder,secrets,uuid,encryption,..} => {
            assert_eq!(service,"google-drive"); assert_eq!(remote_folder,"F1");
            assert_eq!(secrets, vec!["cid","csec","rt"]); assert_eq!(uuid,"U1"); assert_eq!(encryption, VALID_ENC);
        } _ => panic!("expected Xdrive") }
    }

    #[test]
    fn xdrive_full_json_import() {
        // Xray client config: outbounds[0].protocol=vless, settings flat {id,encryption},
        // streamSettings.network=xdrive, xdriveSettings{service,remoteFolder,secrets}
        let json = serde_json::json!({"outbounds":[{"protocol":"vless",
            "settings":{"address":"127.0.0.1","port":443,"id":"U1","encryption": VALID_ENC},
            "streamSettings":{"network":"xdrive","xdriveSettings":{"service":"google-drive","remoteFolder":"F1","secrets":["cid","csec","rt"]}}}]}).to_string();
        let (_name, o) = parse(&json).unwrap();
        assert!(matches!(o, Outbound::Xdrive{..}));
    }

    /// Ссылка `xdrive://base64url(JSON)` с заданным дескриптором.
    fn xdrive_link(json: Value) -> String {
        format!(
            "xdrive://{}",
            general_purpose::URL_SAFE_NO_PAD.encode(json.to_string())
        )
    }

    /// Полный Xray JSON с одним VLESS-аутбаундом и XDRIVE-транспортом.
    fn xdrive_json(encryption: &str) -> String {
        serde_json::json!({"outbounds":[{"protocol":"vless",
            "settings":{"address":"127.0.0.1","port":443,"id":"U1","encryption":encryption},
            "streamSettings":{"network":"xdrive","xdriveSettings":{
                "service":"google-drive","remoteFolder":"F1","secrets":["cid","csec","rt"]}}}]})
        .to_string()
    }

    #[test]
    fn xdrive_encryption_required() {
        // Xray 26.11.9 не стартует XDRIVE с encryption = "none"/пустым — отсеиваем на импорте.
        for enc in ["none", ""] {
            let link = parse(&xdrive_link(serde_json::json!({"v":1,"ps":"x",
                "service":"google-drive","folder":"F1","secrets":["a","b","c"],"id":"U1","enc":enc})))
                .unwrap_err();
            assert!(link.contains("encryption"), "link enc={enc:?}: {link}");
            let json = parse(&xdrive_json(enc)).unwrap_err();
            assert!(json.contains("encryption"), "json enc={enc:?}: {json}");
        }
    }

    #[test]
    fn xdrive_rejects_malformed_encryption() {
        // Xray паникует (slice bounds out of range) на битом mlkem-payload —
        // профиль import-only, поэтому отсеиваем на импорте, а не в ядре.
        for enc in [
            "mlkem768x25519plus.native.0rtt.AAAA", // короткий хвост → padding > tail
            "mlkem768x25519plus.native.0rtt",      // нет tail-сегмента
            "mlkem768x25519plus.bad.0rtt.AAAA",    // неизвестный mode
            "mlkem768x25519plus.native.9rtt.AAAA", // неизвестный rtt
            "ENC1",                                // не mlkem вовсе
        ] {
            assert!(
                parse(&xdrive_json(enc)).is_err(),
                "enc={enc:?} должен быть отвергнут"
            );
        }
        // Валидный mlkem проходит (и через ссылку, и через JSON).
        assert!(parse(&xdrive_json(VALID_ENC)).is_ok());
        assert!(parse(&xdrive_link(serde_json::json!({"v":1,"ps":"x",
            "service":"google-drive","folder":"F1","secrets":["a","b","c"],
            "id":"U1","enc":VALID_ENC}))).is_ok());
    }

    #[test]
    fn xdrive_normalizes_google_drive_service() {
        // Xray 26.11.9: "Google Drive" deprecated → храним канонический "google-drive".
        let (_, o) = parse(&xdrive_link(serde_json::json!({"v":1,"ps":"x",
            "service":"Google Drive","folder":"F1","secrets":["a","b","c"],
            "id":"U1","enc":VALID_ENC}))).unwrap();
        match o {
            Outbound::Xdrive { service, .. } => assert_eq!(service, "google-drive"),
            _ => panic!("ожидался Xdrive"),
        }
    }

    #[test]
    fn xdrive_non_vless_rejected() {
        for (proto, settings) in [
            ("vmess", serde_json::json!({"vnext":[{"address":"ex.com","port":443,
                "users":[{"id":"U1"}]}]})),
            ("trojan", serde_json::json!({"servers":[{"address":"ex.com","port":443,
                "password":"p"}]})),
        ] {
            let json = serde_json::json!({"outbounds":[{"protocol":proto,"settings":settings,
                "streamSettings":{"network":"xdrive","xdriveSettings":{
                    "service":"google-drive","remoteFolder":"F1","secrets":["cid","csec","rt"]}}}]})
                .to_string();
            let err = parse(&json).unwrap_err();
            assert!(err.contains("XDRIVE"), "{proto}: {err}");
        }
    }

    #[test]
    fn xdrive_rejects_unsupported_service() {
        // s3/template/local требуют блоков xdriveSettings, которых модель не
        // хранит: импорт обязан отсеять их сразу, иначе профиль молча ломается
        // при подключении, а починить его негде (import-only).
        for svc in ["s3", "template", "local", "dropbox"] {
            let err = parse(&xdrive_link(serde_json::json!({"v":1,"ps":"x",
                "service":svc,"folder":"F1","secrets":["a","b","c"],"id":"U1","enc": VALID_ENC})))
                .unwrap_err();
            assert!(err.contains("google-drive"), "service={svc}: {err}");
        }
        // «Google Drive» (ровно как принимает Xray storage.go) — допустим.
        assert!(parse(&xdrive_link(serde_json::json!({"v":1,
            "service":"Google Drive","folder":"F1","secrets":["a","b","c"],"id":"U1","enc": VALID_ENC})))
            .is_ok());
    }

    #[test]
    fn xdrive_trims_structural_fields() {
        // Пробелы в дескрипторе не должны давать навсегда сломанный профиль.
        let (_, o) = parse(&xdrive_link(serde_json::json!({"v":1,
            "service":" google-drive ","folder":" F1 ","secrets":["a","b","c"],"id":" U1 ","enc": format!(" {} ", VALID_ENC)})))
            .unwrap();
        match o {
            Outbound::Xdrive { service, remote_folder, uuid, encryption, .. } => {
                assert_eq!(service, "google-drive");
                assert_eq!(remote_folder, "F1");
                assert_eq!(uuid, "U1");
                assert_eq!(encryption, VALID_ENC);
            }
            _ => panic!("ожидался Xdrive"),
        }
    }

    #[test]
    fn xdrive_link_defaults_and_guards() {
        // ps не задан → имя по умолчанию; остальные поля обязательны.
        let (name, _) = parse(&xdrive_link(serde_json::json!({"v":1,
            "service":"google-drive","folder":"F1","secrets":["a","b","c"],"id":"U1","enc": VALID_ENC})))
            .unwrap();
        assert_eq!(name, "XDRIVE");

        // google-drive требует ровно 3 непустых secrets (ClientID/ClientSecret/RefreshToken).
        for secrets in [
            serde_json::json!([]),
            serde_json::json!(["a"]),
            serde_json::json!(["a", "b"]),
            serde_json::json!(["a", "b", "c", "d"]),
            serde_json::json!(["a", "b", ""]),
        ] {
            assert!(parse(&xdrive_link(serde_json::json!({"v":1,
                "service":"google-drive","folder":"F1","secrets":secrets,"id":"U1","enc": VALID_ENC})))
                .is_err());
        }
    }

    #[test]
    fn amnezia_vpn_xray_vless() {
        use std::io::Write;
        // встроенный Xray-конфиг (как в контейнере amnezia-xray)
        let xray_inner = r#"{"outbounds":[{"protocol":"vless","settings":{"vnext":[{"address":"1.2.3.4","port":443,"users":[{"id":"abc-uuid","flow":"xtls-rprx-vision"}]}]},"streamSettings":{"network":"tcp","security":"reality","realitySettings":{"fingerprint":"chrome","serverName":"www.example.com","publicKey":"PUBKEY","shortId":"ab12"}}}]}"#;
        let amnezia = serde_json::json!({
            "defaultContainer": "amnezia-xray",
            "description": "TestFR",
            "hostName": "1.2.3.4",
            "containers": [ { "container": "amnezia-xray", "xray": { "last_config": xray_inner } } ]
        })
        .to_string();

        // qCompress: [4 байта BE длина][zlib]
        let mut enc =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(amnezia.as_bytes()).unwrap();
        let zlib = enc.finish().unwrap();
        let mut raw = (amnezia.len() as u32).to_be_bytes().to_vec();
        raw.extend_from_slice(&zlib);
        let blob = general_purpose::URL_SAFE_NO_PAD.encode(&raw);

        let (name, ob) = parse(&format!("vpn://{blob}")).unwrap();
        assert_eq!(name, "TestFR");
        match ob {
            Outbound::Vless { server, port, uuid, flow, tls, .. } => {
                assert_eq!((server.as_str(), port), ("1.2.3.4", 443));
                assert_eq!(uuid, "abc-uuid");
                assert_eq!(flow.as_deref(), Some("xtls-rprx-vision"));
                assert!(tls.enabled);
                assert_eq!(tls.sni.as_deref(), Some("www.example.com"));
                assert_eq!(tls.reality_public_key.as_deref(), Some("PUBKEY"));
                assert_eq!(tls.reality_short_id.as_deref(), Some("ab12"));
                assert_eq!(tls.fingerprint.as_deref(), Some("chrome"));
            }
            _ => panic!("expected vless"),
        }
    }
}
