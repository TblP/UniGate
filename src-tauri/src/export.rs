//! Экспорт профиля в share-ссылку (обратное к [`crate::import`]).
//!
//! Протоколы со ссылками (hysteria2/vless/vmess/ss/trojan/tuic) → соответствующий
//! URL; socks/http → JSON sing-box outbound; AmneziaWG → `vpn://`.

use crate::models::{Outbound, TlsOpts, Transport};
use base64::{engine::general_purpose, Engine};
use percent_encoding::{utf8_percent_encode, AsciiSet, CONTROLS};
use std::io::Write;

// кодируем всё, кроме безопасных символов
const ESCAPE: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}')
    .add(b'/')
    .add(b':')
    .add(b'@')
    .add(b'&')
    .add(b'=')
    .add(b'+')
    .add(b'%');

fn enc(s: &str) -> String {
    utf8_percent_encode(s, ESCAPE).to_string()
}

fn query(pairs: &[(&str, String)]) -> String {
    let parts: Vec<String> = pairs
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| format!("{k}={}", enc(v)))
        .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!("?{}", parts.join("&"))
    }
}

fn tls_query(tls: &TlsOpts, default_security: &str) -> Vec<(&'static str, String)> {
    let mut q: Vec<(&'static str, String)> = Vec::new();
    if !tls.enabled {
        q.push(("security", "none".into()));
        return q;
    }
    let security = if tls.reality_public_key.is_some() {
        "reality"
    } else {
        default_security
    };
    q.push(("security", security.into()));
    if let Some(s) = &tls.sni {
        q.push(("sni", s.clone()));
    }
    if let Some(fp) = &tls.fingerprint {
        q.push(("fp", fp.clone()));
    }
    if let Some(pbk) = &tls.reality_public_key {
        q.push(("pbk", pbk.clone()));
    }
    if let Some(sid) = &tls.reality_short_id {
        q.push(("sid", sid.clone()));
    }
    if !tls.alpn.is_empty() {
        q.push(("alpn", tls.alpn.join(",")));
    }
    if tls.insecure {
        q.push(("insecure", "1".into()));
    }
    q
}

fn transport_query(transport: &Option<Transport>) -> Vec<(&'static str, String)> {
    match transport {
        None => vec![("type", "tcp".into())],
        Some(Transport::Xhttp { path, host, mode, extra }) => {
            let mut q = vec![("type", "xhttp".into())];
            for (key, value) in [("path", path), ("host", host), ("mode", mode)] {
                if let Some(value) = value { q.push((key, value.clone())); }
            }
            if let Some(value) = extra { q.push(("extra", value.to_string())); }
            q
        }
        Some(Transport::Ws { path, host }) => {
            let mut q = vec![("type", "ws".into())];
            if let Some(p) = path {
                q.push(("path", p.clone()));
            }
            if let Some(h) = host {
                q.push(("host", h.clone()));
            }
            q
        }
        Some(Transport::Grpc { service_name }) => {
            let mut q = vec![("type", "grpc".into())];
            if let Some(s) = service_name {
                q.push(("serviceName", s.clone()));
            }
            q
        }
    }
}

/// Упаковывает AmneziaWG-конфиг в совместимый с нашим импортом контейнер
/// `vpn://base64url(qCompress(JSON))`. В `.conf` уже находятся endpoint,
/// ключи и все параметры обфускации, поэтому ссылка полностью обратима.
fn amnezia_protocol_version(config: &str) -> u8 {
    const V3_KEYS: &[&str] = &[
        "HeaderProtectionKey",
        "ContentPaddingAddition",
        "RekeyAfterTime",
        "RekeyTimeout",
        "RejectAfterTime",
        "KeepaliveTimeout",
        "MaxHandshakeAttempts",
        "RandomTrailers",
        "DisableCookies",
    ];

    let has_v3_key = config.lines().any(|line| {
        let Some((key, _)) = line.split_once('=') else {
            return false;
        };
        V3_KEYS
            .iter()
            .any(|candidate| key.trim().eq_ignore_ascii_case(candidate))
    });

    if has_v3_key {
        3
    } else {
        2
    }
}

fn amnezia_link(name: &str, config: &str, server: &str, port: u16) -> String {
    let protocol_version = amnezia_protocol_version(config);
    let container_name = format!("amnezia-awg{protocol_version}");
    let last_config = serde_json::json!({ "config": config }).to_string();
    let container = serde_json::json!({
        "defaultContainer": container_name,
        "description": name,
        "hostName": server,
        "dns1": "1.1.1.1",
        "dns2": "1.0.0.1",
        "containers": [{
            "container": container_name,
            "awg": {
                "last_config": last_config,
                "port": port.to_string(),
                "protocol_version": protocol_version
            }
        }]
    })
    .to_string();

    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(container.as_bytes())
        .expect("zlib write to Vec cannot fail");
    let compressed = encoder.finish().expect("zlib finish to Vec cannot fail");
    let mut packed = (container.len() as u32).to_be_bytes().to_vec();
    packed.extend_from_slice(&compressed);
    format!("vpn://{}", general_purpose::URL_SAFE_NO_PAD.encode(packed))
}

/// JSON-представление профиля — sing-box outbound-объект (для вставки в конфиг
/// или импорта как JSON). AmneziaWG отдаём его `.conf` — sing-box outbound'а у
/// него нет (движок отдельный). Xray-протоколы (XHTTP/XDRIVE) отдаём их
/// клиентским Xray-конфигом — он же понимается импортом.
pub fn to_json(outbound: &Outbound) -> String {
    match outbound {
        Outbound::AmneziaWg { config, .. } => config.clone(),
        _ if outbound.uses_xhttp() || outbound.uses_xdrive() => {
            let cfg = if outbound.uses_xdrive() {
                crate::config::xray_xdrive(outbound, 2080)
            } else {
                crate::config::xray_xhttp(outbound, 2080)
            };
            cfg.and_then(|c| serde_json::to_string_pretty(&c).map_err(|e| e.to_string()))
                .unwrap_or_default()
        }
        _ => serde_json::to_string_pretty(&crate::config::outbound_to_singbox(outbound))
            .unwrap_or_default(),
    }
}

/// Строит share-ссылку/представление профиля.
pub fn to_share(name: &str, outbound: &Outbound) -> String {
    match outbound {
        Outbound::Shadowsocks {
            server,
            port,
            method,
            password,
        } => {
            let userinfo = general_purpose::STANDARD_NO_PAD.encode(format!("{method}:{password}"));
            format!("ss://{userinfo}@{server}:{port}#{}", enc(name))
        }
        Outbound::Trojan {
            server,
            port,
            password,
            tls,
            transport,
            ..
        } => {
            let mut q = tls_query(tls, "tls");
            q.extend(transport_query(transport));
            format!(
                "trojan://{}@{server}:{port}{}#{}",
                enc(password),
                query(&q),
                enc(name)
            )
        }
        Outbound::Vless {
            server,
            port,
            uuid,
            flow,
            tls,
            transport,
            ..
        } => {
            let mut q: Vec<(&str, String)> = vec![("encryption", "none".into())];
            if let Some(f) = flow {
                q.push(("flow", f.clone()));
            }
            q.extend(tls_query(tls, "tls"));
            q.extend(transport_query(transport));
            format!("vless://{uuid}@{server}:{port}{}#{}", query(&q), enc(name))
        }
        Outbound::Naive { server, port, username, password, .. } => {
            let host = if server.contains(':') && !server.starts_with('[') {
                format!("[{server}]")
            } else {
                server.clone()
            };
            format!("naive+https://{}:{}@{host}:{port}#{}", enc(username), enc(password), enc(name))
        }
        Outbound::Tuic {
            server,
            port,
            uuid,
            password,
            congestion_control,
            tls,
            ..
        } => {
            let mut q = tls_query(tls, "tls");
            if let Some(cc) = congestion_control {
                q.push(("congestion_control", cc.clone()));
            }
            format!(
                "tuic://{uuid}:{}@{server}:{port}{}#{}",
                enc(password),
                query(&q),
                enc(name)
            )
        }
        Outbound::Hysteria2 {
            server,
            port,
            password,
            sni,
            insecure,
            obfs_password,
            up_mbps,
            down_mbps,
        } => {
            let mut q: Vec<(&str, String)> = Vec::new();
            if let Some(s) = sni {
                q.push(("sni", s.clone()));
            }
            if *insecure {
                q.push(("insecure", "1".into()));
            }
            if let Some(op) = obfs_password {
                q.push(("obfs", "salamander".into()));
                q.push(("obfs-password", op.clone()));
            }
            if let Some(up) = up_mbps {
                q.push(("up", up.to_string()));
            }
            if let Some(down) = down_mbps {
                q.push(("down", down.to_string()));
            }
            format!(
                "hysteria2://{}@{server}:{port}{}#{}",
                enc(password),
                query(&q),
                enc(name)
            )
        }
        Outbound::Vmess {
            server,
            port,
            uuid,
            alter_id,
            security,
            tls,
            transport,
            ..
        } => {
            let (net, host, path) = match transport {
                None => ("tcp", String::new(), String::new()),
                Some(Transport::Xhttp { path, host, .. }) => (
                    "xhttp", host.clone().unwrap_or_default(), path.clone().unwrap_or_default()
                ),
                Some(Transport::Ws { path, host }) => (
                    "ws",
                    host.clone().unwrap_or_default(),
                    path.clone().unwrap_or_default(),
                ),
                Some(Transport::Grpc { service_name }) => (
                    "grpc",
                    String::new(),
                    service_name.clone().unwrap_or_default(),
                ),
            };
            let json = serde_json::json!({
                "v": "2",
                "ps": name,
                "add": server,
                "port": port.to_string(),
                "id": uuid,
                "aid": alter_id.to_string(),
                "scy": security.clone().unwrap_or_else(|| "auto".into()),
                "net": net,
                "host": host,
                "path": path,
                "tls": if tls.enabled { "tls" } else { "" },
                "sni": tls.sni.clone().unwrap_or_default()
            });
            format!(
                "vmess://{}",
                general_purpose::STANDARD_NO_PAD.encode(json.to_string())
            )
        }
        // socks/http без общепринятой share-ссылки → JSON sing-box outbound
        Outbound::Socks { .. } | Outbound::Http { .. } => {
            serde_json::to_string_pretty(&crate::config::outbound_to_singbox(outbound))
                .unwrap_or_default()
        }
        Outbound::AmneziaWg {
            config,
            server,
            port,
        } => amnezia_link(name, config, server, *port),
        // XDRIVE не имеет серверной части — дескриптор профиля едет в base64(JSON),
        // формат ключей совпадает с парсером `xdrive://` из `import.rs`.
        Outbound::Xdrive {
            service,
            remote_folder,
            secrets,
            uuid,
            encryption,
            ..
        } => {
            let descriptor = serde_json::json!({
                "v": 1, "ps": name, "service": service, "folder": remote_folder,
                "secrets": secrets, "id": uuid, "enc": encryption,
            });
            format!(
                "xdrive://{}",
                general_purpose::URL_SAFE_NO_PAD.encode(descriptor.to_string())
            )
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn xhttp_share_and_xray_config_roundtrip() {
        let link = "vless://11111111-1111-1111-1111-111111111111@example.test:443?security=tls&encryption=none&type=xhttp&mode=packet-up&path=%2Fdemo&extra=%7B%22noGRPCHeader%22%3Atrue%7D#Demo";
        let (name, outbound) = crate::import::parse(link).unwrap();
        assert!(outbound.uses_xhttp());
        let config = crate::config::xray_xhttp(&outbound, 2080).unwrap();
        let stream = &config["outbounds"][0]["streamSettings"];
        assert_eq!(stream["network"], "xhttp");
        assert_eq!(stream["xhttpSettings"]["mode"], "packet-up");
        assert_eq!(stream["xhttpSettings"]["path"], "/demo");
        assert_eq!(stream["xhttpSettings"]["extra"]["noGRPCHeader"], true);
        assert_eq!(crate::import::parse(&super::to_share(&name, &outbound)).unwrap().1, outbound);
        // `to_json` собирается через `xray_xhttp`, который добавляет дефолтный
        // xPaddingBytes (Phase A, A13) и uTLS-chrome (A1) — roundtrip их даёт.
        let mut expected = outbound.clone();
        if let crate::models::Outbound::Vless {
            tls,
            transport: Some(crate::models::Transport::Xhttp { extra: Some(extra), .. }),
            ..
        } = &mut expected
        {
            extra["xPaddingBytes"] = serde_json::json!("100-1000");
            tls.fingerprint = Some("chrome".into());
        }
        assert_eq!(crate::import::parse(&super::to_json(&outbound)).unwrap().1, expected);
        let shim = crate::config::xray_xhttp_tun_shim(
            &outbound, 2081, "192.0.2.1".parse().unwrap(), "test-secret",
        ).unwrap();
        assert_eq!(shim["inbounds"][0]["listen"], "127.0.0.1");
        assert_eq!(shim["inbounds"][0]["settings"]["auth"], "password");
        assert_eq!(shim["outbounds"][0]["settings"]["vnext"][0]["address"], "192.0.2.1");
        assert_eq!(shim["outbounds"][0]["streamSettings"]["tlsSettings"]["serverName"], "example.test");
    }
    #[test]
    fn xhttp_reality_share_and_xray_config_roundtrip() {
        // B7: XHTTP + Reality — ссылка и полный Xray-конфиг сохраняют профиль.
        let link = "vless://11111111-1111-1111-1111-111111111111@example.test:443\
?encryption=none&security=reality&type=xhttp&mode=auto&path=%2Fdemo\
&sni=www.example.com&fp=chrome&pbk=PUBKEY&sid=ab12#XR";
        let (name, outbound) = crate::import::parse(link).unwrap();
        assert!(outbound.uses_xhttp());

        let config = crate::config::xray_xhttp(&outbound, 2080).unwrap();
        let stream = &config["outbounds"][0]["streamSettings"];
        assert_eq!(stream["security"], "reality");
        assert!(stream.get("tlsSettings").is_none());
        assert_eq!(stream["realitySettings"]["serverName"], "www.example.com");
        assert_eq!(stream["realitySettings"]["publicKey"], "PUBKEY");
        assert_eq!(stream["realitySettings"]["shortId"], "ab12");

        // Ссылка обратима (имя + профиль байт-в-байт).
        assert_eq!(
            crate::import::parse(&super::to_share(&name, &outbound)).unwrap(),
            (name, outbound.clone())
        );

        // JSON-представление — тоже (xPaddingBytes и uTLS-chrome добавляются
        // генератором, поэтому ожидание правим точечно).
        let mut expected = outbound.clone();
        if let crate::models::Outbound::Vless {
            tls,
            transport: Some(crate::models::Transport::Xhttp { extra, .. }),
            ..
        } = &mut expected
        {
            *extra = Some(serde_json::json!({ "xPaddingBytes": "100-1000" }));
            tls.fingerprint = Some("chrome".into());
        }
        assert_eq!(
            crate::import::parse(&super::to_json(&outbound)).unwrap().1,
            expected
        );
    }

    #[test]
    fn naive_share_roundtrip() {
        let input = "naive+https://user:p%40ss@example.com#Na%C3%AFve";
        let (name, outbound) = crate::import::parse(input).unwrap();
        assert_eq!(name, "Naïve");
        let config = crate::config::outbound_to_singbox(&outbound);
        assert_eq!(config["type"], "naive");
        assert_eq!(config["server_port"], 443);
        assert_eq!(config["password"], "p@ss");
        assert_eq!(config["tls"]["enabled"], true);
        assert_eq!(
            crate::import::parse(&super::to_share(&name, &outbound)).unwrap(),
            (name, outbound)
        );
        assert!(crate::import::parse("naive+https://example.com").is_err());
    }
    use super::*;
    use crate::import;
    use std::io::Read;

    fn unpack_amnezia_link(link: &str) -> serde_json::Value {
        let packed = general_purpose::URL_SAFE_NO_PAD
            .decode(link.strip_prefix("vpn://").unwrap())
            .unwrap();
        let mut decoder = flate2::read::ZlibDecoder::new(&packed[4..]);
        let mut json = String::new();
        decoder.read_to_string(&mut json).unwrap();
        serde_json::from_str(&json).unwrap()
    }

    fn roundtrip(name: &str, ob: Outbound) {
        let link = to_share(name, &ob);
        let (parsed_name, parsed) = import::parse(&link).unwrap();
        assert_eq!(parsed_name, name, "link: {link}");
        assert_eq!(parsed, ob, "link: {link}");
    }

    #[test]
    fn roundtrip_hysteria2() {
        roundtrip(
            "HY2",
            Outbound::Hysteria2 {
                server: "ex.com".into(),
                port: 443,
                password: "pw".into(),
                sni: Some("sni.com".into()),
                insecure: true,
                obfs_password: Some("obf".into()),
                up_mbps: Some(100),
                down_mbps: Some(200),
            },
        );
    }

    #[test]
    fn roundtrip_vless_reality() {
        roundtrip(
            "VL",
            Outbound::Vless {
                server: "1.2.3.4".into(),
                port: 443,
                uuid: "11111111-1111-1111-1111-111111111111".into(),
                flow: Some("xtls-rprx-vision".into()),
                tls: TlsOpts {
                    enabled: true,
                    sni: Some("www.example.com".into()),
                    insecure: false,
                    alpn: vec![],
                    fingerprint: Some("chrome".into()),
                    reality_public_key: Some("PUBKEY".into()),
                    reality_short_id: Some("ab12".into()),
                    mux: None,
                },
                transport: Some(Transport::Ws {
                    path: Some("/p".into()),
                    host: Some("h.example".into()),
                }),
                bind: None,
            },
        );
    }

    #[test]
    fn roundtrip_ss_trojan_tuic() {
        roundtrip(
            "SS",
            Outbound::Shadowsocks {
                server: "1.2.3.4".into(),
                port: 8388,
                method: "aes-256-gcm".into(),
                password: "pw".into(),
            },
        );
        roundtrip(
            "TR",
            Outbound::Trojan {
                server: "ex.com".into(),
                port: 443,
                password: "secret".into(),
                tls: TlsOpts {
                    enabled: true,
                    sni: Some("ex.com".into()),
                    ..Default::default()
                },
                transport: None,
                bind: None,
            },
        );
        roundtrip(
            "TU",
            Outbound::Tuic {
                server: "ex.com".into(),
                port: 443,
                uuid: "uid".into(),
                password: "pw".into(),
                congestion_control: Some("bbr".into()),
                tls: TlsOpts {
                    enabled: true,
                    sni: Some("ex.com".into()),
                    ..Default::default()
                },
                bind: None,
            },
        );
    }

    #[test]
    fn roundtrip_vmess_ws() {
        roundtrip(
            "VM",
            Outbound::Vmess {
                server: "1.2.3.4".into(),
                port: 443,
                uuid: "uid".into(),
                alter_id: 0,
                security: Some("auto".into()),
                tls: TlsOpts {
                    enabled: true,
                    sni: Some("sni.com".into()),
                    ..Default::default()
                },
                transport: Some(Transport::Ws {
                    path: Some("/p".into()),
                    host: Some("host.com".into()),
                }),
                bind: None,
            },
        );
    }

    #[test]
    fn roundtrip_amneziawg_vpn_link() {
        let outbound = Outbound::AmneziaWg {
            config: "[Interface]\nAddress = 10.8.1.7/32\nPrivateKey = KEY\nJc = 5\nI1 = <b 0x01>\nI2 =\nHeaderProtectionKey = HEADER_KEY\nContentPaddingAddition = 16-64\nRandomTrailers = on\n[Peer]\nPublicKey = PUB\nEndpoint = 1.2.3.4:34196\nAllowedIPs = 0.0.0.0/0, ::/0\n".into(),
            server: "1.2.3.4".into(),
            port: 34196,
        };

        let link = to_share("FR-AWG", &outbound);
        assert!(link.starts_with("vpn://"));
        let container = unpack_amnezia_link(&link);
        assert_eq!(container["defaultContainer"], "amnezia-awg3");
        assert_eq!(container["containers"][0]["container"], "amnezia-awg3");
        assert_eq!(container["containers"][0]["awg"]["protocol_version"], 3);
        roundtrip("FR-AWG", outbound);
    }

    #[test]
    fn xdrive_share_roundtrip() {
        let o = Outbound::Xdrive{service:"google-drive".into(),remote_folder:"F1".into(),
            secrets:vec!["cid".into(),"csec".into(),"rt".into()],uuid:"U1".into(),encryption:"mlkem768x25519plus.native.0rtt.uUWqToWX_-DkXcgJtdmcmPwIr_BzVGQJPtASZ92Ku1I".into(),bind:None};
        let link = to_share("FR Drive", &o);
        assert!(link.starts_with("xdrive://"));
        let (name, back) = crate::import::parse(&link).unwrap();
        assert_eq!(name,"FR Drive"); assert_eq!(back, o);
        let json = to_json(&o);
        assert!(json.contains("\"xdrive\""));
        let (_n, from_json) = crate::import::parse(&json).unwrap();
        assert_eq!(from_json, o);
    }

    /// Имя с пробелами и unicode едет внутри base64(JSON) — не должно исказиться.
    #[test]
    fn xdrive_share_keeps_unicode_name() {
        let outbound = Outbound::Xdrive {
            service: "google-drive".into(),
            remote_folder: "Папка 1".into(),
            secrets: vec!["cid".into(), "csec".into(), "rt".into()],
            uuid: "U1".into(),
            encryption: "mlkem768x25519plus.native.0rtt.uUWqToWX_-DkXcgJtdmcmPwIr_BzVGQJPtASZ92Ku1I".into(),
            bind: None,
        };
        roundtrip("FR Drive 🚀", outbound);
    }

    #[test]
    fn legacy_amneziawg_export_stays_v2() {
        let config = "[Interface]\nPrivateKey = KEY\nJc = 5\nS3 = 19\n[Peer]\nPublicKey = PUB\nEndpoint = 1.2.3.4:34196\n";
        let container = unpack_amnezia_link(&amnezia_link("AWG", config, "1.2.3.4", 34196));

        assert_eq!(container["defaultContainer"], "amnezia-awg2");
        assert_eq!(container["containers"][0]["awg"]["protocol_version"], 2);
    }
}
