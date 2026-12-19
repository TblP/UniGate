//! Генератор конфигурации sing-box из профиля UniGate.
//!
//! Phase 3 (proxy mode): локальный `mixed`-inbound на 127.0.0.1:<port>
//! + один outbound, описанный профилем. Трафик: приложения → локальный
//! sing-box → сервер из профиля → интернет.
//!
//! Формат сверяется со схемой sing-box (зафиксированная версия — см. CLAUDE.md).

use crate::models::{
    AppMode, BindOpts, Mode, Outbound, Profile, Routing, TlsOpts, Transport, TunStack,
};
use serde_json::{json, Value};

/// Порт локального Clash API по умолчанию (fallback). Desktop выбирает
/// случайный порт на каждую сессию (`connection::SessionPorts`); константа
/// осталась дефолтом для Android/тестов.
pub const CLASH_API_PORT: u16 = 9090;
pub const XRAY_TRAFFIC_TAG: &str = "unigate-xhttp";

/// Публичные DoH-резолверы для проксируемого трафика. Один выбирается на
/// сессию (см. `pick_dns`): у всех пользователей одинаковый резолвер — лишний
/// признак для фильтрации, а разные адреса дают устойчивость к блокировке.
const REMOTE_DNS_POOL: [&str; 3] = ["1.1.1.1", "8.8.8.8", "9.9.9.9"];
/// Локальный резолвер (мимо TUN) на не-Windows. Только RU-надёжные DoH
/// (Яндекс/Google DoH): эти запросы идут напрямую, не через туннель, поэтому
/// 1.1.1.1/9.9.9.9 в пул не берём — в РФ они периодически подтормаживают и
/// RU-домены (bypass_ru) переставали бы резолвиться.
#[cfg_attr(target_os = "windows", allow(dead_code))]
const LOCAL_DNS_POOL: [&str; 2] = ["77.88.8.8", "8.8.8.8"];

/// Случайный элемент пула на текущую сессию. `RandomState` рандомизирован
/// на процесс, время добавляет разнообразие между переподключениями.
fn pick_dns(pool: &[&'static str]) -> &'static str {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0),
    );
    pool[(hasher.finish() as usize) % pool.len()]
}

/// Случайное число в диапазоне `[min, max]` (включительно) для «размытия»
/// параметров мультиплексирования на сессию. Тот же принцип, что у `pick_dns`:
/// `RandomState` рандомизирован на процесс, время добавляет разнообразие между
/// переподключениями. Криптостойкость не нужна — это обход отпечатка.
fn rand_in_range(min: u64, max: u64) -> u64 {
    debug_assert!(min <= max);
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    hasher.write_u64(nanos);
    min + hasher.finish() % (max - min + 1)
}

/// Полный конфиг sing-box по режиму. `geoip_ru` — путь к geoip-ru.srs (для RU-обхода).
/// `bootstrap_ips` — заранее разрезолвленные IP домена сервера (macOS TUN,
/// см. комментарий про DNS-бутстрап в `generate_tun`); пустой список = нет.
/// `tun_ipv6` — перехватывать ли IPv6 (только если у системы РЕАЛЬНО есть
/// IPv6-маршрут, см. комментарий у tun-адреса в `generate_tun`).
#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
pub fn generate(
    profile: &Profile,
    mode: Mode,
    local_port: u16,
    routing: &Routing,
    geoip_ru: Option<&str>,
    bootstrap_ips: &[std::net::IpAddr],
    tun_ipv6: bool,
    stack: TunStack,
) -> Value {
    generate_with_vpn_routes(
        profile,
        mode,
        local_port,
        CLASH_API_PORT,
        routing,
        geoip_ru,
        bootstrap_ips,
        tun_ipv6,
        stack,
        &[],
    )
}

/// Вариант [`generate`] с маршрутами уже активного стороннего VPN.
/// Они исключаются из TUN UniGate только при явно включённой
/// `vpn_compatibility`; default route сюда не передаётся.
/// `clash_port` — порт Clash API текущей сессии (desktop выбирает случайный).
pub fn generate_with_vpn_routes(
    profile: &Profile,
    mode: Mode,
    local_port: u16,
    clash_port: u16,
    routing: &Routing,
    geoip_ru: Option<&str>,
    bootstrap_ips: &[std::net::IpAddr],
    tun_ipv6: bool,
    stack: TunStack,
    vpn_route_excludes: &[String],
) -> Value {
    match mode {
        Mode::Proxy => generate_proxy(profile, local_port, clash_port),
        Mode::Tun => generate_tun(
            profile,
            routing,
            geoip_ru,
            bootstrap_ips,
            tun_ipv6,
            stack,
            vpn_route_excludes,
            clash_port,
        ),
    }
}

/// Домен сервера outbound, если это именно домен (IP-литерал → None).
/// AmneziaWG тоже участвует: awg-shim должен заранее узнать IP
/// endpoint, чтобы его UDP-сокет гарантированно шёл direct и не зацикливался.
pub fn server_domain(outbound: &Outbound) -> Option<&str> {
    let server = match outbound {
        Outbound::Socks { server, .. }
        | Outbound::Http { server, .. }
        | Outbound::Hysteria2 { server, .. }
        | Outbound::Shadowsocks { server, .. }
        | Outbound::Trojan { server, .. }
        | Outbound::Vless { server, .. }
        | Outbound::Vmess { server, .. }
        | Outbound::Naive { server, .. }
        | Outbound::Tuic { server, .. }
        | Outbound::AmneziaWg { server, .. } => server,
        // XDRIVE ходит через облачное хранилище — своего сервера у профиля нет.
        Outbound::Xdrive { .. } => return None,
    };
    if server.parse::<std::net::IpAddr>().is_ok() {
        None
    } else {
        Some(server)
    }
}

fn clash_api(port: u16) -> Value {
    json!({ "clash_api": { "external_controller": format!("127.0.0.1:{port}") } })
}

#[cfg(not(target_os = "android"))]
pub fn protect_clash_api(config: &mut Value, secret: &str) {
    config["experimental"]["clash_api"]["secret"] = json!(secret);
}

/// Proxy mode: локальный `mixed`-inbound + системный прокси (без админа).
/// `local_port` выделяется на сессию (см. `connection::SessionPorts`), чтобы
/// неавторизованный inbound не жил на well-known порту.
/// `clash_port` — тоже порт сессии: Clash API защищён токеном, но фиксированный
/// 9090 всё равно выдаёт наличие UniGate любому локальному процессу.
fn generate_proxy(profile: &Profile, local_port: u16, clash_port: u16) -> Value {
    json!({
        "log": { "level": "warn", "timestamp": true },
        "inbounds": [{
            "type": "mixed",
            "tag": "in",
            "listen": "127.0.0.1",
            "listen_port": local_port
        }],
        "outbounds": [ outbound_to_json(&profile.outbound) ],
        "experimental": clash_api(clash_port)
    })
}

/// TUN mode: виртуальный адаптер, весь трафик ОС идёт через профиль (нужен админ).
/// Схема sing-box 1.14 (новый DNS, default_domain_resolver, sniff+hijack-dns).
/// Правила split-tunneling строятся из `routing`.
fn generate_tun(
    profile: &Profile,
    routing: &Routing,
    geoip_ru: Option<&str>,
    bootstrap_ips: &[std::net::IpAddr],
    tun_ipv6: bool,
    stack: TunStack,
    vpn_route_excludes: &[String],
    clash_port: u16,
) -> Value {
    // «Весь трафик через туннель» (B3): убираем клиентский split целиком —
    // RU-обход и правила по приложениям. Мотив: когда часть трафика уходит
    // с домашнего IP, а часть — с VPN, один и тот же пользователь виден как
    // ДВА адреса (устойчивый отпечаток). LAN это не касается: она остаётся
    // нативной через `route_exclude_address` (иначе ломаются роутер/принтеры/RDP),
    // и `ip_is_private → direct` для этого не нужен.
    let strict = routing.strict;
    let use_ru = routing.bypass_ru && geoip_ru.is_some() && !strict;
    // RFC1918-исключения маршрутов остаются и в strict-режиме.
    let lan_excludes = routing.bypass_lan || strict;

    let mut rules: Vec<Value> = vec![
        json!({ "action": "sniff" }),
        json!({ "protocol": "dns", "action": "hijack-dns" }),
    ];
    // обходы (напрямую, мимо туннеля) — до правил по приложениям.
    // В strict-режиме direct-правила нет, но LAN по-прежнему исключена из
    // маршрутов TUN (см. `lan_excludes`).
    if routing.bypass_lan && !strict {
        rules.push(json!({ "ip_is_private": true, "outbound": "direct" }));
    }
    if use_ru {
        rules.push(json!({ "rule_set": ["geoip-ru"], "outbound": "direct" }));
        rules.push(json!({ "domain_suffix": [".ru", ".рф", ".su"], "outbound": "direct" }));
    }
    // split по приложениям (у каждого режима свой список). DNS следует той же
    // развилке: в Only непроксируемые приложения резолвятся локально, в Except
    // выбранные direct-приложения получают локальный DNS отдельным правилом.
    // Иначе direct-трафик зависел бы от DoH через VPN и мог получать ответы для
    // другого региона либо вообще терять резолв при проблемах туннеля.
    // В strict-режиме per-app split отключён полностью (режим Off).
    let app_mode = if strict { AppMode::Off } else { routing.app_mode };
    let (final_out, dns_final, app_dns_rules) = match app_mode {
        AppMode::Only if !routing.only_apps.is_empty() => {
            rules.extend(per_app_rules(&routing.only_apps, "proxy"));
            (
                "direct", // остальные — напрямую
                "local",  // и резолвятся через локальную сеть
                per_app_dns_rules(&routing.only_apps, "remote"),
            )
        }
        AppMode::Except if !routing.except_apps.is_empty() => {
            rules.extend(per_app_rules(&routing.except_apps, "direct"));
            (
                "proxy", // остальные — через туннель
                "remote",
                per_app_dns_rules(&routing.except_apps, "local"),
            )
        }
        _ => ("proxy", "remote", Vec::new()),
    };

    // DNS-серверы. `remote` — для проксируемого трафика (через туннель).
    // `local` — резолвер, ходящий мимо tun (бутстрап домена сервера + RU-домены).
    //
    // `remote` = DoH (`type:"https"`, 8.8.8.8, detour:"proxy") на ВСЕХ платформах.
    // Раньше на Windows тут был UDP:53 — но это самый хрупкий путь: при заторе
    // канала/стека UDP-пакеты молча теряются и резолв висит по 20-40 с (в логе —
    // «dns: exchange failed ... context deadline exceeded»), из-за чего под
    // нагрузкой «перестаёт открываться вообще всё». DoH — обычный TCP/TLS,
    // переживает потери куда лучше (ретраи, переиспользование соединения).
    //
    // `local`:
    // - Windows: `{type:"local"}` — системный резолвер, ходит мимо tun по
    //   underlying-сети. Работает стабильно (проверенный конфиг, не меняем).
    // - macOS/прочие: DoH (`type:"https"`, публичный upstream) БЕЗ detour.
    //   `{type:"local"}` там даёт дедлок при активном СТОРОННЕМ VPN (системный
    //   резолвер = его локальный стаб, молчит, когда наш tun перехватил трафик).
    //   DNS-серверы без detour ходят через default-dialer, привязанный
    //   `auto_detect_interface` к физическому интерфейсу и минующий tun.
    //   `detour:"direct"` тут НЕЛЬЗЯ — sing-box падает «detour to an empty
    //   direct outbound makes no sense». TCP/TLS (DoH) устойчивее UDP:53.
    // - `bootstrap` (только не-Windows) = hosts-сервер с заранее разрезолвленными
    //   IP домена сервера (резолвим в Rust ДО запуска ядра). Подъём туннеля не
    //   зависит от доступности внешнего резолвера (сети с фильтрацией DNS).
    #[cfg(target_os = "windows")]
    let local_dns = json!({ "type": "local", "tag": "local" });
    #[cfg(not(target_os = "windows"))]
    let local_dns = json!({
        "type": "https",
        "tag": "local",
        "server": pick_dns(&LOCAL_DNS_POOL)
    });
    let remote_dns = json!({
        "type": "https",
        "tag": "remote",
        "server": pick_dns(&REMOTE_DNS_POOL),
        "detour": "proxy"
    });

    #[cfg_attr(target_os = "windows", allow(unused_mut))]
    let mut servers = vec![remote_dns, local_dns];
    #[cfg_attr(target_os = "windows", allow(unused_mut))]
    let mut domain_resolver = "local";
    // hosts-сервер с заранее разрезолвленным IP домена сервера — на ВСЕХ ОС:
    // иначе ядро резолвит домен сервера системным резолвером, а это plaintext-
    // DNS к ISP уже после включения туннеля.
    // - macOS/прочие: он же глобальный `default_domain_resolver` (проверено).
    // - Windows: глобальный резолвер оставляем `local` (проверенная схема:
    //   direct/RU-split/DNS-правила работают как раньше), а hosts подключаем
    //   ТОЛЬКО к proxy-outbound через `domain_resolver` — там резолвится
    //   исключительно адрес сервера профиля.
    if !bootstrap_ips.is_empty() {
        if let Some(host) = server_domain(&profile.outbound) {
            let ips: Vec<String> = bootstrap_ips.iter().map(|ip| ip.to_string()).collect();
            servers.push(json!({
                "type": "hosts",
                "tag": "bootstrap",
                "predefined": { host: ips }
            }));
            #[cfg(not(target_os = "windows"))]
            {
                domain_resolver = "bootstrap";
            }
        }
    }

    // IPv6-утечка (B2): после ВСЕХ правил (sniff/hijack-dns, anti-loop шимов,
    // LAN, RU, per-app) весь оставшийся IPv6 отклоняем. Правило ОБЯЗАНО быть
    // последним: IPv6-трафик awg/xray-шимов (их endpoint'ы), LAN-IPv6 и
    // per-app direct должны матчиться раньше — иначе сломается собственный
    // транспорт ядра. Дальше reject: соединение закрывается вместо того, чтобы
    // утечь мимо туннеля через физический интерфейс.
    #[cfg(any(target_os = "windows", target_os = "android"))]
    if tun_ipv6 {
        rules.push(json!({ "ip_cidr": ["::/0"], "action": "reject" }));
    }

    let mut route = json!({
        "auto_detect_interface": true,
        "default_domain_resolver": { "server": domain_resolver },
        "final": final_out,
        "rules": rules
    });
    if use_ru {
        route["rule_set"] = json!([{
            "type": "local",
            "tag": "geoip-ru",
            "format": "binary",
            "path": geoip_ru.unwrap()
        }]);
    }

    let mut dns = json!({
        "servers": servers,
        "final": dns_final,
        "strategy": "ipv4_only"
    });
    // Про кэш DNS при split: один и тот же домен может резолвиться разными
    // серверами для разных приложений, и ответ из remote-кэша не должен
    // попасть в local-запрос (и наоборот). До 1.14 это включал
    // `independent_cache`; с 1.14 кэш всегда раздельный по тегу сервера, а
    // опция объявлена deprecated (удаление в 1.16) — поэтому её здесь нет.
    let mut dns_rules: Vec<Value> = Vec::new();
    // RU-домены резолвим напрямую (через `local`, мимо туннеля): адрес совпадает
    // с тем, куда пойдёт direct-трафик (route rule_set geoip-ru срабатывает), а
    // главное — резолв НЕ зависит от туннеля. Иначе .ru-домен (например,
    // gw-pvp.escapefromtarkov.ru) при заторе резолвится через забитый туннель и
    // висит по 20-40 с — игра не находит свой шлюз, хотя маршрут для неё direct.
    // Раньше было только на macOS; на Windows .ru молча резолвился через туннель.
    if use_ru {
        dns_rules.push(json!({
            "domain_suffix": [".ru", ".рф", ".su"],
            "action": "route",
            "server": "local"
        }));
    }
    // Глобальные обходы имеют тот же приоритет, что и в route: RU сначала,
    // затем правила выбранных приложений.
    dns_rules.extend(app_dns_rules);
    if !dns_rules.is_empty() {
        dns["rules"] = json!(dns_rules);
    }

    // Адрес tun берём из зарезервированной benchmark-сети 198.18.0.0/15, а не
    // из RFC1918. Иначе обход корпоративной сети 172.16.0.0/12 (OpenVPN)
    // одновременно исключает собственный 172.18.0.0/30 и ломает весь TUN.
    // macOS/прочие — плюс IPv6, но ТОЛЬКО если у системы реально есть
    // IPv6-маршрут (`tun_ipv6`):
    // - есть IPv6: без перехвата auto_route забирает только IPv4-маршрут, а
    //   IPv6-трафик (браузеры со своим DoH получают AAAA мимо нашего hijack-dns)
    //   уходит в обход туннеля → заблокированные сайты «иногда не открываются»;
    // - нет IPv6 (IPv4-only сеть): перехватывать нельзя — фейковый IPv6-маршрут
    //   заставляет приложения выбирать IPv6, а direct-обход (bypass_ru) не может
    //   его никуда доставить → мгновенный разрыв (ERR_CONNECTION_CLOSED на
    //   ya.ru при включённом RU-обходе). Утечь IPv6 тут и так не может.
    // Та же схема на Windows (B2): IPv6 в TUN поднимаем только при живом
    // IPv6-маршруте у системы, иначе поведение прежнее (IPv4-only).
    let tun_address = if tun_ipv6 {
        json!(["198.18.0.1/30", "fdfe:dcba:9876::1/126"])
    } else {
        json!(["198.18.0.1/30"])
    };

    let mut tun_inbound = json!({
        "type": "tun",
        "tag": "tun-in",
        "address": tun_address,
        "auto_route": true,
        // На Windows strict_route ставит WFP-фильтр, который запрещает DNS:53
        // через любой интерфейс кроме нашего TUN. Это несовместимо с OpenVPN
        // Connect: его DNS обязан идти через TAP/DCO. Отдельная опция
        // vpn_compatibility вместе с обходом LAN оставляет нативные маршруты
        // другого VPN и снимает только этот строгий DNS-фильтр; маршруты
        // UniGate по-прежнему задаёт auto_route.
        "strict_route": !(cfg!(target_os = "windows")
            && routing.bypass_lan
            && routing.vpn_compatibility),
        "stack": stack.as_singbox()
    });
    // IP сервера прокси исключаем из маршрутов TUN всегда (не только при
    // bypass_lan). Иначе собственный UDP-транспорт sing-box (QUIC/HTTP3 для
    // MASQUE, WireGuard, Xray-KCP) уходит в tun0, заворачивается сам в себя и
    // H3-соединение к прокси таймаутится: «masque: dial …: no recent network
    // activity». TCP при этом работает, т.к. идёт через outbound-dialer.
    let mut excludes: Vec<String> = bootstrap_ips
        .iter()
        .map(|ip| {
            let prefix = if ip.is_ipv4() { 32 } else { 128 };
            format!("{ip}/{prefix}")
        })
        .collect();
    if lan_excludes {
        // Исключаем RFC1918 из маршрутов TUN на уровне ОС, а не только выбираем
        // direct-outbound после захвата. Так более специфичные маршруты других
        // VPN (OpenVPN/TAP/Wintun) остаются нативными и не переоткрываются
        // sing-box через физический интерфейс. В частности, это сохраняет
        // рабочие сети 10.240.0.0/24 и 172.16.0.0/12 из OpenVPN.
        for prefix in [
            "10.0.0.0/8",
            "100.64.0.0/10",
            "169.254.0.0/16",
            "172.16.0.0/12",
            "192.168.0.0/16",
        ] {
            if !excludes.iter().any(|e| e == prefix) {
                excludes.push(prefix.to_string());
            }
        }
        // На Windows режим совместимости добавляет реальные маршруты
        // активного OpenVPN/WireGuard-клиента. Так работают не только
        // RFC1918, но и 100.64/10/публичные корпоративные подсети.
        if cfg!(target_os = "windows") && routing.vpn_compatibility {
            for prefix in vpn_route_excludes {
                if !excludes.contains(prefix) {
                    excludes.push(prefix.clone());
                }
            }
        }
    }
    if !excludes.is_empty() {
        tun_inbound["route_exclude_address"] = json!(excludes);
    }

    #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
    let mut proxy_outbound = outbound_to_json(&profile.outbound);
    // Windows: домен сервера резолвим через hosts-бутстрап (предрезолв в Rust по
    // DoH), а не системным резолвером — иначе имя VPN-сервера уходит plaintext
    // к ISP при каждом переподключении/истечении DNS-кэша.
    #[cfg(target_os = "windows")]
    if !bootstrap_ips.is_empty() && server_domain(&profile.outbound).is_some() {
        proxy_outbound["domain_resolver"] = json!("bootstrap");
    }

    json!({
        "log": { "level": "warn", "timestamp": true },
        "dns": dns,
        "inbounds": [tun_inbound],
        "outbounds": [
            proxy_outbound,
            { "type": "direct", "tag": "direct" }
        ],
        "route": route,
        "experimental": clash_api(clash_port)
    })
}

/// Route-правила split по приложениям. Windows: точное `process_name` («Foo.exe»).
/// macOS: сеть у бандла часто живёт НЕ в процессе с именем бандла — у
/// Chromium/Electron это хелперы («Google Chrome Helper»), а исполняемый файл
/// может называться иначе (Visual Studio Code.app → `Electron`), поэтому одного
/// `process_name` мало. Добавляем правило по пути исполняемого файла:
/// `process_path_regex` на `/<Name>.app/` покрывает ВСЕ процессы внутри бандла
/// независимо от каталога установки. Правила в списке объединяются по ИЛИ.
fn per_app_rules(apps: &[String], outbound: &str) -> Vec<Value> {
    let rules = vec![json!({ "process_name": apps, "outbound": outbound })];
    #[cfg(target_os = "macos")]
    let rules = {
        let mut rules = rules;
        let patterns: Vec<String> = apps.iter().map(|a| app_bundle_regex(a)).collect();
        rules.push(json!({ "process_path_regex": patterns, "outbound": outbound }));
        rules
    };
    rules
}

/// DNS-правила split по приложениям. Повторяют process-matching route-правил,
/// но выбирают DNS-сервер вместо outbound.
fn per_app_dns_rules(apps: &[String], server: &str) -> Vec<Value> {
    let rules = vec![json!({
        "process_name": apps,
        "action": "route",
        "server": server
    })];
    #[cfg(target_os = "macos")]
    let rules = {
        let mut rules = rules;
        let patterns: Vec<String> = apps.iter().map(|a| app_bundle_regex(a)).collect();
        rules.push(json!({
            "process_path_regex": patterns,
            "action": "route",
            "server": server
        }));
        rules
    };
    rules
}

/// Regex для пути внутри бандла `<name>.app` (метасимволы имени экранируем).
#[cfg(any(target_os = "macos", test))]
fn app_bundle_regex(name: &str) -> String {
    let mut escaped = String::with_capacity(name.len());
    for c in name.chars() {
        if matches!(
            c,
            '.' | '+' | '*' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '^' | '$' | '\\'
        ) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    format!("/{escaped}\\.app/")
}

/// Публичный маппинг Outbound → sing-box outbound-объект (для экспорта в JSON).
pub fn outbound_to_singbox(outbound: &Outbound) -> Value {
    outbound_to_json(outbound)
}

/// Маппинг доменного `Outbound` в outbound-объект sing-box.
fn outbound_to_json(outbound: &Outbound) -> Value {
    match outbound {
        Outbound::Socks {
            server,
            port,
            username,
            password,
        } => {
            let mut v = json!({
                "type": "socks",
                "tag": "proxy",
                "server": server,
                "server_port": port,
                "version": "5"
            });
            // sing-box: для socks аутентификация задаётся парой username/password
            if let (Some(u), Some(p)) = (username, password) {
                v["username"] = json!(u);
                v["password"] = json!(p);
            }
            v
        }
        Outbound::Http {
            server,
            port,
            username,
            password,
            tls,
        } => {
            let mut v = json!({
                "type": "http",
                "tag": "proxy",
                "server": server,
                "server_port": port
            });
            if let Some(u) = username {
                v["username"] = json!(u);
            }
            if let Some(p) = password {
                v["password"] = json!(p);
            }
            if *tls {
                v["tls"] = json!({ "enabled": true });
            }
            v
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
            let mut tls = json!({ "enabled": true });
            if let Some(s) = sni {
                tls["server_name"] = json!(s);
            }
            if *insecure {
                tls["insecure"] = json!(true);
            }
            // Hysteria2 не имеет TlsOpts — uTLS fingerprint всегда "chrome":
            // QUIC-транспорт иначе выдаёт себя отпечатком Go.
            tls["utls"] = json!({ "enabled": true, "fingerprint": "chrome" });
            let mut v = json!({
                "type": "hysteria2",
                "tag": "proxy",
                "server": server,
                "server_port": port,
                "password": password,
                "tls": tls
            });
            if let Some(op) = obfs_password {
                v["obfs"] = json!({ "type": "salamander", "password": op });
            }
            if let Some(up) = up_mbps {
                v["up_mbps"] = json!(up);
            }
            if let Some(down) = down_mbps {
                v["down_mbps"] = json!(down);
            }
            v
        }
        Outbound::Shadowsocks {
            server,
            port,
            method,
            password,
        } => json!({
            "type": "shadowsocks",
            "tag": "proxy",
            "server": server,
            "server_port": port,
            "method": method,
            "password": password
        }),
        Outbound::Trojan {
            server,
            port,
            password,
            tls,
            transport,
            bind,
        } => {
            let mut v = json!({
                "type": "trojan",
                "tag": "proxy",
                "server": server,
                "server_port": port,
                "password": password
            });
            apply_tls(&mut v, tls);
            apply_transport(&mut v, transport);
            apply_multiplex(&mut v, tls);
            apply_bind(&mut v, bind.as_ref());
            v
        }
        Outbound::Vless {
            server,
            port,
            uuid,
            flow,
            tls,
            transport,
            bind,
        } => {
            let mut v = json!({
                "type": "vless",
                "tag": "proxy",
                "server": server,
                "server_port": port,
                "uuid": uuid
            });
            if let Some(f) = flow {
                v["flow"] = json!(f);
            }
            apply_tls(&mut v, tls);
            apply_transport(&mut v, transport);
            apply_multiplex(&mut v, tls);
            apply_bind(&mut v, bind.as_ref());
            v
        }
        Outbound::Vmess {
            server,
            port,
            uuid,
            alter_id,
            security,
            tls,
            transport,
            bind,
        } => {
            let mut v = json!({
                "type": "vmess",
                "tag": "proxy",
                "server": server,
                "server_port": port,
                "uuid": uuid,
                "alter_id": alter_id
            });
            if let Some(s) = security {
                v["security"] = json!(s);
            }
            apply_tls(&mut v, tls);
            apply_transport(&mut v, transport);
            apply_multiplex(&mut v, tls);
            apply_bind(&mut v, bind.as_ref());
            v
        }
        Outbound::Naive { server, port, username, password } => json!({
            "type": "naive",
            "tag": "proxy",
            "server": server,
            "server_port": port,
            "username": username,
            "password": password,
            // Без uTLS: sing-box отвергает `utls` на naive-outbound (HTTP/2
            // CONNECT поверх Chromium-совместимого TLS-стека).
            "tls": { "enabled": true }
        }),
        Outbound::Tuic {
            server,
            port,
            uuid,
            password,
            congestion_control,
            tls,
            bind,
        } => {
            let mut v = json!({
                "type": "tuic",
                "tag": "proxy",
                "server": server,
                "server_port": port,
                "uuid": uuid,
                "password": password
            });
            if let Some(c) = congestion_control {
                v["congestion_control"] = json!(c);
            }
            // TUIC всегда поверх TLS
            let mut tls = tls.clone();
            tls.enabled = true;
            apply_tls(&mut v, &tls);
            // `multiplex` здесь НЕ эмитим: sing-box 1.14 отвергает это поле на
            // TUIC (FATAL: unknown field "multiplex") — QUIC не мультиплексируется.
            apply_bind(&mut v, bind.as_ref());
            v
        }
        // AmneziaWG идёт через собственный движок (amneziawg.exe), не через sing-box —
        // сюда поток не доходит (менеджер подключения ветвится раньше).
        Outbound::AmneziaWg { .. } => json!({}),
        // XDRIVE обслуживается движком Xray (как XHTTP) — sing-box outbound'а нет.
        Outbound::Xdrive { .. } => json!({}),
    }
}

/// Добавляет в outbound объект `tls`, если TLS включён.
fn apply_tls(v: &mut Value, tls: &TlsOpts) {
    if !tls.enabled {
        return;
    }
    let mut t = json!({ "enabled": true });
    if let Some(s) = &tls.sni {
        t["server_name"] = json!(s);
    }
    if tls.insecure {
        t["insecure"] = json!(true);
    }
    if !tls.alpn.is_empty() {
        t["alpn"] = json!(tls.alpn);
    }
    // uTLS включаем ВСЕГДА: для TLS-протоколов sing-box без uTLS отправляет
    // обычный Go-ClientHello, который легко отличить от браузерного (и ТСПУ
    // это делает). Явный fingerprint из профиля/ссылки имеет приоритет,
    // иначе — "chrome" (fallback, не меняет уже настроенные профили).
    t["utls"] = json!({
        "enabled": true,
        "fingerprint": tls.fingerprint.as_deref().unwrap_or("chrome")
    });
    if let Some(pbk) = &tls.reality_public_key {
        let mut r = json!({ "enabled": true, "public_key": pbk });
        if let Some(sid) = &tls.reality_short_id {
            r["short_id"] = json!(sid);
        }
        t["reality"] = r;
    }
    v["tls"] = t;
}

/// B6: opt-in мультиплексирование smux. Эмитится ТОЛЬКО при `mux == Some(true)`:
/// без флага ключа `multiplex` в конфиге нет (прежнее поведение байт-в-байт).
/// `max_connections`/`min_streams` рандомизируются на сессию (2..=6), чтобы
/// параметры не были одинаковыми у всех пользователей UniGate.
fn apply_multiplex(v: &mut Value, tls: &TlsOpts) {
    if tls.mux != Some(true) {
        return;
    }
    v["multiplex"] = json!({
        "enabled": true,
        "protocol": "smux",
        "max_connections": rand_in_range(2, 6),
        "min_streams": rand_in_range(2, 6),
        "padding": true
    });
}

/// B8: opt-in привязка к интерфейсу/IP. Оба поля необязательные; пустая строка
/// считается «не задано». Без `bind` outbound не меняется.
fn apply_bind(v: &mut Value, bind: Option<&BindOpts>) {
    let Some(bind) = bind else { return };
    if let Some(iface) = bind.bind_interface.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        v["bind_interface"] = json!(iface);
    }
    if let Some(addr) = bind
        .inet4_bind_address
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        v["inet4_bind_address"] = json!(addr);
    }
}

/// Xray: привязка источника задаётся `sendThrough` (только IPv4-адрес;
/// интерфейс Xray так не пиннит — `bind_interface` там игнорируется).
fn apply_xray_send_through(v: &mut Value, bind: Option<&BindOpts>) {
    let Some(addr) = bind
        .and_then(|b| b.inet4_bind_address.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    v["sendThrough"] = json!(addr);
}

/// Включает сбор статистики Xray и её HTTP-эндпоинт на `127.0.0.1:metrics_port`.
///
/// Порт передаётся вызывающим (`connect()` выбирает случайный высокий порт):
/// у metrics Xray нет авторизации, поэтому фиксированный 9090 был бы открыт
/// любому локальному процессу. sing-box и Xray в сессии взаимоисключающие.
pub fn enable_xray_traffic(config: &mut Value, metrics_port: u16) {
    config["outbounds"][0]["tag"] = json!(XRAY_TRAFFIC_TAG);
    config["stats"] = json!({});
    config["policy"]["system"] = json!({
        "statsOutboundUplink": true,
        "statsOutboundDownlink": true,
    });
    // The two cores are mutually exclusive within a session.
    config["metrics"] = json!({ "listen": format!("127.0.0.1:{metrics_port}") });
}

pub fn xray_xhttp(outbound: &Outbound, local_port: u16) -> Result<Value, String> {
    let Outbound::Vless {
        server, port, uuid, flow: None, tls,
        transport: Some(Transport::Xhttp { path, host, mode, extra }),
        bind,
    } = outbound else {
        return Err("Ожидался профиль VLESS + TLS + XHTTP".into());
    };
    if !tls.enabled {
        return Err("Для XHTTP в этой сборке UniGate нужен TLS".into());
    }
    let mut transport = json!({});
    for (key, value) in [("path", path), ("host", host), ("mode", mode)] {
        if let Some(value) = value { transport[key] = json!(value); }
    }
    // xPaddingBytes маскирует размеры XHTTP-пакетов (иначе длины запросов
    // выдают прокси). Профиль без `extra` или без этого поля получает
    // дефолт 100-1000, остальное (`mode`, `downloadSettings`) не трогаем.
    const XHTTP_PADDING: &str = "100-1000";
    match extra {
        Some(value) => {
            let mut value = value.clone();
            if value.is_object() && value.get("xPaddingBytes").is_none() {
                value["xPaddingBytes"] = json!(XHTTP_PADDING);
            }
            transport["extra"] = value;
        }
        None => transport["extra"] = json!({ "xPaddingBytes": XHTTP_PADDING }),
    }
    let mut stream = json!({ "network": "xhttp", "xhttpSettings": transport });
    if let Some(public_key) = &tls.reality_public_key {
        // Reality: Xray ждёт `security:"reality"` + `realitySettings` (serverName —
        // домен маскировки, publicKey/shortId — из профиля). uTLS-fingerprint
        // обязателен, дефолт тот же chrome (иначе Go ClientHello — JA3-палево).
        let server_name = tls
            .sni
            .as_deref()
            .map(str::trim)
            .filter(|sni| !sni.is_empty())
            .unwrap_or(server);
        let mut reality_settings = json!({
            "serverName": server_name,
            "publicKey": public_key,
            "fingerprint": tls.fingerprint.as_deref().unwrap_or("chrome")
        });
        if let Some(sid) = tls.reality_short_id.as_deref().filter(|sid| !sid.is_empty()) {
            reality_settings["shortId"] = json!(sid);
        }
        stream["security"] = json!("reality");
        stream["realitySettings"] = reality_settings;
    } else {
        let mut tls_settings = json!({ "allowInsecure": tls.insecure });
        if let Some(sni) = &tls.sni { tls_settings["serverName"] = json!(sni); }
        // uTLS по умолчанию chrome — иначе Go ClientHello (JA3-палево).
        tls_settings["fingerprint"] = json!(tls.fingerprint.as_deref().unwrap_or("chrome"));
        if !tls.alpn.is_empty() { tls_settings["alpn"] = json!(tls.alpn); }
        stream["security"] = json!("tls");
        stream["tlsSettings"] = tls_settings;
    }
    let mut proxy = json!({
        "protocol": "vless",
        "settings": { "vnext": [{ "address": server, "port": port, "users": [{"id": uuid, "encryption": "none"}] }] },
        "streamSettings": stream
    });
    apply_xray_send_through(&mut proxy, bind.as_ref());
    // SOCKS inbound с UDP: VLESS-исходящий Xray сам упаковывает UDP в XUDP
    // (cone включён по умолчанию), поэтому mux.cool не нужен — с XHTTP он
    // несовместим. Сервер Xray принимает XUDP без дополнительных настроек.
    Ok(json!({
        "log": { "loglevel": "warning", "access": "none" },
        "inbounds": [{
            "listen": "127.0.0.1", "port": local_port, "protocol": "socks",
            "settings": { "auth": "noauth", "udp": true }
        }],
        "outbounds": [proxy]
    }))
}

/// XDRIVE-шим Xray поднимает SOCKS без UDP: proxy-outbound sing-box
/// ограничиваем TCP, иначе UDP-сессии уходили бы в шим и висели.
/// XHTTP-шиму это не нужно — там SOCKS принимает UDP (VLESS XUDP).
pub fn force_tcp_proxy(config: &mut Value) {
    if let Some(proxy) = config["outbounds"]
        .as_array_mut()
        .and_then(|outbounds| outbounds.iter_mut().find(|outbound| outbound["tag"] == "proxy"))
    {
        proxy["network"] = json!("tcp");
    }
}

pub fn xray_xhttp_tun_shim(
    outbound: &Outbound,
    port: u16,
    ip: std::net::IpAddr,
    password: &str,
) -> Result<Value, String> {
    let mut cfg = xray_xhttp(outbound, port)?;
    let stream = &mut cfg["outbounds"][0]["streamSettings"];
    if stream.pointer("/xhttpSettings/extra/downloadSettings").is_some_and(|v| !v.is_null()) {
        return Err("XHTTP с отдельным адресом загрузки пока доступен только в режиме прокси".into());
    }
    let Outbound::Vless { server, .. } = outbound else { unreachable!() };
    // serverName живёт в том объекте, который выбрала ветка TLS/Reality —
    // дописывать `tlsSettings` в Reality-стрим нельзя (`security:"reality"`).
    let security = if stream["security"] == "reality" {
        "realitySettings"
    } else {
        "tlsSettings"
    };
    if stream[security].get("serverName").is_none() {
        stream[security]["serverName"] = json!(server);
    }
    cfg["outbounds"][0]["settings"]["vnext"][0]["address"] = json!(ip.to_string());
    cfg["inbounds"][0]["settings"] = json!({
        "auth": "password",
        "accounts": [{ "user": "unigate", "pass": password }],
        "udp": true
    });
    Ok(cfg)
}

/// XDRIVE-конфиг для Xray: транспорт поверх облачного хранилища.
/// address/port в settings — только плейсхолдеры, XDRIVE никогда их не дозванивает:
/// единственный внешний канал — API хранилища (свой TLS внутри).
/// mux.cool обязателен (транспорт мультиплексирует потоки внутри одного сеанса),
/// flow/Reality/tlsSettings не используются. tag нужен для статистики Xray.
///
/// B6: `concurrency` mux рандомизируется в 4..=8 на сессию (Xray по умолчанию 8) —
/// одинаковое значение у всех пользователей UniGate само по себе отпечаток.
/// Поле называется именно `concurrency` (проверено `xray run -test` на 26.11.9:
/// `max_concurrency` не распознаётся и молча игнорируется).
pub fn xray_xdrive(outbound: &Outbound, local_port: u16) -> Result<Value, String> {
    let Outbound::Xdrive { service, remote_folder, secrets, uuid, encryption, bind } = outbound else {
        return Err("Ожидался профиль XDRIVE".into());
    };
    let mut proxy = json!({
        "protocol": "vless",
        "tag": XRAY_TRAFFIC_TAG,
        "settings": {
            "address": "127.0.0.1",
            "port": 443,
            "id": uuid,
            "encryption": encryption
        },
        "mux": { "enabled": true, "concurrency": rand_in_range(4, 8) },
        "streamSettings": {
            "network": "xdrive",
            "xdriveSettings": {
                "service": service,
                "remoteFolder": remote_folder,
                "secrets": secrets
            }
        }
    });
    // B8: у XDRIVE нет своего сервера, но источник можно пиннить (`sendThrough`).
    apply_xray_send_through(&mut proxy, bind.as_ref());
    Ok(json!({
        "log": { "loglevel": "warning", "access": "none" },
        "inbounds": [{
            "listen": "127.0.0.1", "port": local_port, "protocol": "socks",
            "settings": { "auth": "noauth", "udp": false }
        }],
        "outbounds": [proxy]
    }))
}

/// Xray-шим XDRIVE поднимает SOCKS без UDP: proxy-outbound sing-box
/// ограничиваем TCP, иначе UDP-сессии уходили бы в шим и висели.
/// Пиннить адрес выхода нечего — у XDRIVE нет своего сервера.
pub fn xray_xdrive_tun_shim(
    outbound: &Outbound,
    port: u16,
    password: &str,
) -> Result<Value, String> {
    let mut cfg = xray_xdrive(outbound, port)?;
    cfg["inbounds"][0]["settings"] = json!({
        "auth": "password",
        "accounts": [{ "user": "unigate", "pass": password }],
        "udp": false
    });
    Ok(cfg)
}

/// XDRIVE на Android: обход DNS для API хранилища — по ИМЕНИ хоста, не по пакету.
///
/// Транспорт google-drive резолвит `www.googleapis.com`/`oauth2.googleapis.com`
/// ПО ИМЕНИ (drive.go), а DNS-запрос на Android отправляет СИСТЕМНЫЙ резолвер
/// (netd) через cgo `getaddrinfo`, а не приложение: пакет несёт UID netd, поэтому
/// `package_name`-матч на `com.unigate.app` НЕ срабатывает (кодбаза уже кодирует
/// это в VpnLocalConfig.kt: «Android's DNS resolver may own the socket on behalf
/// of the app», поэтому там используется invert). Без обхода запрос входил бы в
/// TUN → `hijack-dns` → `dns.final=remote` (DoH через `proxy` = тот же Xray) →
/// рекурсия и «Connected» без трафика в режимах Off/Except.
///
/// Ключуем по имени: google-drive диалит ровно две compile-time константы
/// (`oauth2.googleapis.com/token`, `www.googleapis.com/drive|upload`). Матч в
/// DNS-роутере не зависит от владельца сокета и работает на API<29 (где
/// `findConnectionOwner` бросает). `local` (UDP 77.88.8.8, без detour) защищён
/// libbox и минует TUN → ответ возвращается Xray без петли.
///
/// Route-правило НЕ добавляем: сокеты Xray/libbox уже protected на уровне ОС
/// (`VpnService.protect`), а обход всего пакета UniGate увёл бы его собственный
/// reqwest-трафик (обновление подписок/проверка обновлений) мимо туннеля —
/// desktop исключает только процесс xray, не всё приложение.
///
/// ОГРАНИЧЕНИЯ (TODO polish, не blocking):
/// - `local` = 77.88.8.8 (Яндекс.DNS). В сетях с фильтрацией стороннего DNS
///   (отели/некоторые операторы) резолв этих хостов недоступен → XDRIVE не
///   подключится. Робастный фикс — предрезолв двух хостов в Rust ДО подъёма TUN
///   (как XHTTP-ветка android/connection.rs) + hosts-DNS-сервер вместо `local`;
///   пока зависимость документирована (на Beeline LTE 77.88.8.8 доступен).
/// - Набор из двух хостов полон для текущего xray (drive.go:40-42). Если Google
///   ответит редиректом `alt=media` на другой хост (напр. googleusercontent.com),
///   его DNS не обойдён → петля. Для малых packet-файлов XDRIVE редиректа нет;
///   при апгрейде Xray сверять набор хостов с drive.go.
pub fn xdrive_android_dns_bypass(cfg: &mut Value) {
    let dns_rule = json!({
        "domain": ["www.googleapis.com", "oauth2.googleapis.com"],
        "action": "route",
        "server": "local"
    });
    match cfg["dns"]["rules"].as_array_mut() {
        Some(rules) => rules.insert(0, dns_rule),
        None => cfg["dns"]["rules"] = json!([dns_rule]),
    }
}

/// Добавляет в outbound объект `transport`, если он задан (ws/grpc).
fn apply_transport(v: &mut Value, transport: &Option<Transport>) {
    let Some(transport) = transport else { return };
    v["transport"] = match transport {
        // XHTTP обслуживается ТОЛЬКО движком Xray (см. `xray_xhttp`), в конфиг
        // sing-box этот транспорт попадать не должен: sing-box не знает тип
        // "xhttp" и падает на проверке конфига. connect()/export() ветвятся на
        // Xray раньше, здесь оставляем no-op как страховку.
        Transport::Xhttp { .. } => return,
        Transport::Ws { path, host } => {
            let mut t = json!({ "type": "ws" });
            if let Some(p) = path {
                t["path"] = json!(p);
            }
            if let Some(h) = host {
                t["headers"] = json!({ "Host": h });
            }
            t
        }
        Transport::Grpc { service_name } => {
            let mut t = json!({ "type": "grpc" });
            if let Some(s) = service_name {
                t["service_name"] = json!(s);
            }
            t
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn socks_profile() -> Profile {
        Profile {
            id: "x".into(),
            name: "t".into(),
            outbound: Outbound::Socks {
                server: "1.2.3.4".into(),
                port: 1080,
                username: None,
                password: None,
            },
            subscription_id: None,
        }
    }

    #[test]
    fn proxy_uses_chosen_session_ports() {
        // Desktop выделяет оба порта на сессию: mixed-inbound и Clash API не
        // должны оставаться на well-known 2080/9090.
        let local_port = 23_456;
        let clash_port = 45_678;
        let cfg = generate_with_vpn_routes(
            &socks_profile(),
            Mode::Proxy,
            local_port,
            clash_port,
            &Routing::default(),
            None,
            &[],
            false,
            TunStack::Gvisor,
            &[],
        );
        assert_eq!(cfg["inbounds"][0]["listen_port"], local_port);
        assert_eq!(
            cfg["experimental"]["clash_api"]["external_controller"],
            format!("127.0.0.1:{clash_port}")
        );
    }

    /// Полноценная проверка схемы ядром (sing-box check) на proxy-конфиге с
    /// случайными портами сессии. Запускается вручную: требует бинарник ядра
    /// в src-tauri/binaries (в git он не хранится).
    #[cfg(windows)]
    #[test]
    #[ignore = "требует sing-box в src-tauri/binaries (fetch-singbox.ps1)"]
    fn generated_proxy_config_passes_singbox_check() {
        let local_port = 23_456;
        let clash_port = 45_678;
        let cfg = generate_with_vpn_routes(
            &socks_profile(),
            Mode::Proxy,
            local_port,
            clash_port,
            &Routing::default(),
            None,
            &[],
            false,
            TunStack::Gvisor,
            &[],
        );
        let exe = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("binaries")
            .join("sing-box-x86_64-pc-windows-msvc.exe");
        assert!(exe.exists(), "бинарник sing-box не найден: {}", exe.display());
        let path = std::env::temp_dir().join("unigate-proxy-session-ports.json");
        std::fs::write(&path, serde_json::to_vec_pretty(&cfg).unwrap()).unwrap();
        let output = std::process::Command::new(&exe)
            .arg("check")
            .arg("-c")
            .arg(&path)
            .output()
            .expect("запуск sing-box check");
        let _ = std::fs::remove_file(&path);
        assert!(
            output.status.success(),
            "sing-box check failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// Полноценная проверка TUN-схем ядром (sing-box check): plain,
    /// RU+LAN+per-app, strict/IPv6, system-стек.
    #[cfg(windows)]
    #[test]
    #[ignore = "требует sing-box в src-tauri/binaries (fetch-singbox.ps1)"]
    fn generated_tun_configs_pass_singbox_check() {
        let binaries = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("binaries");
        let exe = binaries.join("sing-box-x86_64-pc-windows-msvc.exe");
        assert!(exe.exists(), "бинарник sing-box не найден: {}", exe.display());
        let geoip_path = binaries.join("geoip-ru.srs");
        assert!(geoip_path.exists(), "нет geoip-ru.srs: {}", geoip_path.display());
        let geoip = geoip_path.to_string_lossy().into_owned();
        let bootstrap: Vec<std::net::IpAddr> = vec!["1.2.3.4".parse().unwrap()];

        let full_tunnel = Routing {
            bypass_lan: true,
            vpn_compatibility: true,
            bypass_ru: true,
            strict: false,
            app_mode: AppMode::Only,
            only_apps: vec!["telegram.exe".into()],
            except_apps: vec![],
            ..Routing::default()
        };
        let strict = Routing {
            bypass_lan: true,
            bypass_ru: true,
            strict: true,
            ..Routing::default()
        };
        let cases = [
            ("plain", Routing::default(), false, TunStack::Gvisor),
            ("full", full_tunnel, true, TunStack::Gvisor),
            ("strict", strict, false, TunStack::System),
        ];
        for (name, routing, tun_ipv6, stack) in cases {
            let cfg = generate(
                &socks_profile(),
                Mode::Tun,
                2080,
                &routing,
                Some(&geoip),
                &bootstrap,
                tun_ipv6,
                stack,
            );
            let path = std::env::temp_dir().join(format!("unigate-tun-{name}.json"));
            std::fs::write(&path, serde_json::to_vec_pretty(&cfg).unwrap()).unwrap();
            let output = std::process::Command::new(&exe)
                .arg("check")
                .arg("-c")
                .arg(&path)
                .output()
                .expect("запуск sing-box check");
            let _ = std::fs::remove_file(&path);
            assert!(
                output.status.success(),
                "sing-box check ({name}) failed:\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[test]
    fn tun_routing_ru_lan_apps_only() {
        let routing = Routing {
            bypass_lan: true,
            vpn_compatibility: true,
            bypass_ru: true,
            strict: false,
            app_mode: AppMode::Only,
            only_apps: vec!["telegram.exe".into()],
            except_apps: vec![],
            ..Routing::default()
        };
        let cfg = generate(
            &socks_profile(),
            Mode::Tun,
            2080,
            &routing,
            Some("C:/x/geoip-ru.srs"),
            &[],
            false,
            TunStack::Gvisor,
        );
        let s = serde_json::to_string(&cfg).unwrap();
        assert!(s.contains("ip_is_private"));
        assert!(s.contains("geoip-ru"));
        assert!(s.contains("telegram.exe"));
        assert_eq!(cfg["route"]["final"], "direct"); // Only → остальные напрямую
        assert_eq!(cfg["inbounds"][0]["address"][0], "198.18.0.1/30");
        #[cfg(target_os = "windows")]
        assert_eq!(cfg["inbounds"][0]["strict_route"], false);
        assert!(cfg["inbounds"][0]["route_exclude_address"]
            .as_array()
            .unwrap()
            .iter()
            .any(|value| value == "172.16.0.0/12"));
        assert!(cfg["route"]["rule_set"].is_array());
        // RU-домены имеют приоритет и резолвятся напрямую; DNS выбранного
        // приложения идёт через VPN, DNS остальных — локально.
        assert_eq!(cfg["dns"]["final"], "local");
        assert!(cfg["dns"]["independent_cache"].is_null());
        assert_eq!(cfg["dns"]["rules"][0]["server"], "local");
        assert_eq!(cfg["dns"]["rules"][1]["process_name"][0], "telegram.exe");
        assert_eq!(cfg["dns"]["rules"][1]["server"], "remote");
    }

    #[test]
    fn tun_routing_apps_except_splits_dns_too() {
        let routing = Routing {
            bypass_lan: false,
            vpn_compatibility: false,
            bypass_ru: false,
            strict: false,
            app_mode: AppMode::Except,
            only_apps: vec![],
            except_apps: vec!["horizon-client.exe".into()],
            ..Routing::default()
        };
        let cfg = generate(
            &socks_profile(),
            Mode::Tun,
            2080,
            &routing,
            None,
            &[],
            false,
            TunStack::Gvisor,
        );
        assert_eq!(cfg["route"]["final"], "proxy");
        assert_eq!(cfg["dns"]["final"], "remote");
        assert!(cfg["dns"]["independent_cache"].is_null());
        assert_eq!(
            cfg["dns"]["rules"][0]["process_name"][0],
            "horizon-client.exe"
        );
        assert_eq!(cfg["dns"]["rules"][0]["server"], "local");
    }

    #[test]
    fn tun_stack_selectable() {
        // по умолчанию gvisor; system прокидывается в inbound
        let cfg = generate(&socks_profile(), Mode::Tun, 2080, &Routing::default(), None, &[], false, TunStack::Gvisor);
        assert_eq!(cfg["inbounds"][0]["stack"], "gvisor");
        let cfg = generate(&socks_profile(), Mode::Tun, 2080, &Routing::default(), None, &[], false, TunStack::System);
        assert_eq!(cfg["inbounds"][0]["stack"], "system");
        let cfg = generate(&socks_profile(), Mode::Tun, 2080, &Routing::default(), None, &[], false, TunStack::Mixed);
        assert_eq!(cfg["inbounds"][0]["stack"], "mixed");
    }

    #[test]
    fn tun_routing_off_defaults_to_proxy() {
        let cfg = generate(&socks_profile(), Mode::Tun, 2080, &Routing::default(), None, &[], false, TunStack::Gvisor);
        assert_eq!(cfg["route"]["final"], "proxy");
        assert_eq!(cfg["dns"]["final"], "remote");
        assert!(cfg["route"].get("rule_set").is_none());
        assert!(cfg["dns"].get("rules").is_none());
        assert!(cfg["inbounds"][0].get("route_exclude_address").is_none());
        assert_eq!(cfg["inbounds"][0]["strict_route"], true);
    }

    /// B3: «весь трафик через туннель» убирает клиентский split целиком
    /// (RU-обход и per-app), но LAN остаётся нативной на уровне маршрутов ОС.
    #[test]
    fn tun_strict_drops_ru_and_app_split_but_keeps_lan_native() {
        let routing = Routing {
            bypass_lan: true,
            vpn_compatibility: false,
            bypass_ru: true,
            strict: true,
            app_mode: AppMode::Only,
            only_apps: vec!["telegram.exe".into()],
            except_apps: vec![],
            ..Routing::default()
        };
        let cfg = generate(
            &socks_profile(),
            Mode::Tun,
            2080,
            &routing,
            Some("C:/x/geoip-ru.srs"),
            &[],
            false,
            TunStack::Gvisor,
        );
        let s = serde_json::to_string(&cfg).unwrap();
        assert!(cfg["route"].get("rule_set").is_none(), "strict: без geoip-ru rule_set");
        assert!(!s.contains("geoip-ru"));
        assert!(!s.contains("domain_suffix"));
        assert!(!s.contains("process_name"));
        assert!(!s.contains("telegram.exe"));
        assert!(!s.contains("ip_is_private"));
        assert_eq!(cfg["route"]["final"], "proxy");
        assert_eq!(cfg["dns"]["final"], "remote");
        assert!(cfg["dns"].get("rules").is_none(), "strict: без DNS-правил split");
        // LAN не входит в отпечаток и обязана остаться нативной.
        let excludes = cfg["inbounds"][0]["route_exclude_address"]
            .as_array()
            .unwrap();
        for prefix in ["10.0.0.0/8", "100.64.0.0/10", "169.254.0.0/16", "172.16.0.0/12", "192.168.0.0/16"] {
            assert!(excludes.iter().any(|value| value == prefix), "нет {prefix}");
        }
        // Правило `ip_is_private → direct` не эмитится, но strict_route прежний.
        assert_eq!(cfg["inbounds"][0]["strict_route"], true);

        // strict сам по себе (без bypass_lan) тоже сохраняет LAN нативной:
        // иначе пропадут роутер/принтеры/RDP у пользователя, который включил
        // только «весь трафик через туннель».
        let routing = Routing {
            strict: true,
            bypass_ru: true,
            app_mode: AppMode::Except,
            except_apps: vec!["game.exe".into()],
            ..Routing::default()
        };
        let cfg = generate(&socks_profile(), Mode::Tun, 2080, &routing, Some("C:/x/geoip-ru.srs"), &[], false, TunStack::Gvisor);
        let excludes = cfg["inbounds"][0]["route_exclude_address"].as_array().unwrap();
        assert!(excludes.iter().any(|value| value == "192.168.0.0/16"));
        assert!(excludes.iter().any(|value| value == "10.0.0.0/8"));
        assert!(!serde_json::to_string(&cfg).unwrap().contains("game.exe"));
    }

    #[test]
    fn tun_excludes_proxy_server_ip_without_lan_bypass() {
        // UDP-транспорт прокси (MASQUE/H3, WireGuard, Xray) не должен
        // заворачиваться в собственный TUN: IP сервера исключается всегда.
        let ips = vec![
            "48.102.255.20".parse::<std::net::IpAddr>().unwrap(),
            "2001:db8::1".parse::<std::net::IpAddr>().unwrap(),
        ];
        let cfg = generate(
            &domain_profile(),
            Mode::Tun,
            2080,
            &Routing::default(),
            None,
            &ips,
            false,
            TunStack::System,
        );
        let excludes = cfg["inbounds"][0]["route_exclude_address"]
            .as_array()
            .unwrap();
        assert!(excludes.iter().any(|value| value == "48.102.255.20/32"));
        assert!(excludes.iter().any(|value| value == "2001:db8::1/128"));
        // RFC1918 добавляются только при bypass_lan.
        assert!(!excludes.iter().any(|value| value == "10.0.0.0/8"));
    }

    /// B2: при живом IPv6-маршруте TUN получает IPv6-адрес, а последним
    /// route-правилом идёт `::/0 → reject`. Именно последним: anti-loop шимов,
    /// LAN и per-app direct матчатся раньше.
    #[cfg(any(target_os = "windows", target_os = "android"))]
    #[test]
    fn tun_ipv6_is_captured_and_leftover_ipv6_rejected_last() {
        let cfg = generate(&socks_profile(), Mode::Tun, 2080, &Routing::default(), None, &[], true, TunStack::Gvisor);
        let addrs = cfg["inbounds"][0]["address"].as_array().unwrap();
        assert!(addrs.iter().any(|v| v == "198.18.0.1/30"));
        assert!(addrs.iter().any(|v| v == "fdfe:dcba:9876::1/126"), "IPv6-адрес TUN");
        let rules = cfg["route"]["rules"].as_array().unwrap();
        let last = rules.last().unwrap();
        assert_eq!(last["action"], "reject");
        assert_eq!(last["ip_cidr"][0], "::/0");
        assert_eq!(cfg["dns"]["strategy"], "ipv4_only");
        // Reject ровно один — и он последний даже при включённых обходах.
        let routing = Routing {
            bypass_lan: true,
            bypass_ru: true,
            app_mode: AppMode::Except,
            except_apps: vec!["game.exe".into()],
            ..Routing::default()
        };
        let cfg = generate(&socks_profile(), Mode::Tun, 2080, &routing, Some("C:/x/geoip-ru.srs"), &[], true, TunStack::Gvisor);
        let rules = cfg["route"]["rules"].as_array().unwrap();
        assert_eq!(rules.last().unwrap()["ip_cidr"][0], "::/0");
        assert_eq!(rules.last().unwrap()["action"], "reject");
        let rejects = rules.iter().filter(|r| r["action"] == "reject").count();
        assert_eq!(rejects, 1, "единственное reject-правило должно быть последним");
        // Первые правила — sniff/hijack-dns, дальше обходы: reject их не обгоняет.
        assert_eq!(rules[0]["action"], "sniff");
        assert_eq!(rules[1]["action"], "hijack-dns");

        // IPv4-only сеть: IPv6 не перехватываем и reject не нужен.
        let cfg = generate(&socks_profile(), Mode::Tun, 2080, &Routing::default(), None, &[], false, TunStack::Gvisor);
        assert_eq!(cfg["inbounds"][0]["address"].as_array().unwrap().len(), 1);
        assert!(cfg["route"]["rules"]
            .as_array()
            .unwrap()
            .iter()
            .all(|rule| rule["action"] != "reject"));
    }

    #[test]
    fn tun_lan_bypass_keeps_strict_dns_without_vpn_compatibility() {
        let routing = Routing {
            bypass_lan: true,
            ..Routing::default()
        };
        let cfg = generate(
            &socks_profile(),
            Mode::Tun,
            2080,
            &routing,
            None,
            &[],
            false,
            TunStack::Gvisor,
        );
        assert_eq!(cfg["inbounds"][0]["strict_route"], true);
        assert!(cfg["inbounds"][0]["route_exclude_address"].is_array());
    }

    #[test]
    fn vpn_compatibility_adds_detected_routes_without_replacing_unigate_default() {
        let routing = Routing {
            bypass_lan: true,
            vpn_compatibility: true,
            ..Routing::default()
        };
        let detected = vec!["100.96.0.0/11".to_string(), "203.0.113.0/24".to_string()];
        let cfg = generate_with_vpn_routes(
            &socks_profile(),
            Mode::Tun,
            2080,
            CLASH_API_PORT,
            &routing,
            None,
            &[],
            false,
            TunStack::Gvisor,
            &detected,
        );
        let excludes = cfg["inbounds"][0]["route_exclude_address"]
            .as_array()
            .unwrap();
        assert!(excludes.iter().any(|value| value == "100.64.0.0/10"));
        #[cfg(target_os = "windows")]
        {
            assert!(excludes.iter().any(|value| value == "100.96.0.0/11"));
            assert!(excludes.iter().any(|value| value == "203.0.113.0/24"));
        }
        assert!(!excludes.iter().any(|value| value == "0.0.0.0/0"));
        assert_eq!(cfg["route"]["final"], "proxy");
    }

    #[test]
    fn old_routing_settings_default_vpn_compatibility_to_off() {
        let routing: Routing = serde_json::from_value(json!({
            "bypassLan": true,
            "bypassRu": true,
            "appMode": "off",
            "onlyApps": [],
            "exceptApps": []
        }))
        .unwrap();
        assert!(!routing.vpn_compatibility);
    }

    #[test]
    fn app_bundle_regex_escapes_meta() {
        assert_eq!(app_bundle_regex("Google Chrome"), "/Google Chrome\\.app/");
        assert_eq!(app_bundle_regex("Foo.Bar (1)+"), "/Foo\\.Bar \\(1\\)\\+\\.app/");
    }

    #[test]
    fn tun_dns_bootstrap_goes_direct() {
        let cfg = generate(&socks_profile(), Mode::Tun, 2080, &Routing::default(), None, &[], false, TunStack::Gvisor);
        let servers = cfg["dns"]["servers"].as_array().unwrap();
        // `remote` — через туннель
        assert_eq!(servers[0]["detour"], "proxy");
        // `local` — явный публичный upstream БЕЗ detour (default-dialer мимо tun);
        // НЕ системный резолвер (дедлок при стороннем VPN) и НЕ detour:direct (fatal).
        // На не-Windows это DoH (устойчивее UDP:53); на Windows — системный.
        #[cfg(not(target_os = "windows"))]
        {
            assert_eq!(servers[1]["type"], "https");
            assert!(servers[1]["server"].is_string());
        }
        #[cfg(target_os = "windows")]
        assert_eq!(servers[1]["type"], "local");
        assert!(servers[1].get("detour").is_none());
        assert_eq!(cfg["route"]["default_domain_resolver"]["server"], "local");
    }

    /// Профиль с доменом сервера (не IP) — для проверки предрезолва.
    fn domain_profile() -> Profile {
        Profile {
            id: "x".into(),
            name: "t".into(),
            outbound: Outbound::Socks {
                server: "vpn.example.com".into(),
                port: 1080,
                username: None,
                password: None,
            },
            subscription_id: None,
        }
    }

    #[test]
    fn server_domain_skips_ip_literals() {
        assert_eq!(server_domain(&domain_profile().outbound), Some("vpn.example.com"));
        assert_eq!(server_domain(&socks_profile().outbound), None); // 1.2.3.4
        let awg = Outbound::AmneziaWg {
            config: String::new(),
            server: "awg.example.com".into(),
            port: 51820,
        };
        assert_eq!(server_domain(&awg), Some("awg.example.com"));
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn tun_preresolved_bootstrap_uses_hosts_server() {
        let ips = vec!["5.6.7.8".parse::<std::net::IpAddr>().unwrap()];
        let cfg = generate(&domain_profile(), Mode::Tun, 2080, &Routing::default(), None, &ips, true, TunStack::Gvisor);
        let servers = cfg["dns"]["servers"].as_array().unwrap();
        // remote — DoH через туннель (не UDP: тот хрупок поверх TCP-прокси)
        assert_eq!(servers[0]["type"], "https");
        // hosts-сервер с предрезолвленным IP; бутстрап через него
        let hosts = servers.iter().find(|s| s["type"] == "hosts").unwrap();
        assert_eq!(hosts["predefined"]["vpn.example.com"][0], "5.6.7.8");
        assert_eq!(cfg["route"]["default_domain_resolver"]["server"], "bootstrap");
        // tun перехватывает и IPv6 (иначе обход туннеля в IPv6-сетях)
        let addr = cfg["inbounds"][0]["address"].as_array().unwrap();
        assert_eq!(addr.len(), 2);

        // IP-литерал сервера или пустой предрезолв → обычный фолбэк `local`
        let cfg = generate(&socks_profile(), Mode::Tun, 2080, &Routing::default(), None, &ips, true, TunStack::Gvisor);
        assert_eq!(cfg["route"]["default_domain_resolver"]["server"], "local");

        // IPv4-only сеть (tun_ipv6=false): IPv6 НЕ перехватываем — фейковый
        // маршрут ломает direct-обход (ERR_CONNECTION_CLOSED на RU-сайтах)
        let cfg = generate(&domain_profile(), Mode::Tun, 2080, &Routing::default(), None, &ips, false, TunStack::Gvisor);
        let addr = cfg["inbounds"][0]["address"].as_array().unwrap();
        assert_eq!(addr.len(), 1);
    }

    /// Windows TUN: предрезолв домена сервера (DoH в Rust) обязан попасть в
    /// конфиг, иначе ядро резолвит имя VPN-сервера системным резолвером
    /// (plaintext-утечка к ISP). Глобальный резолвер при этом прежний (`local`),
    /// hosts подключается только к proxy-outbound.
    #[cfg(target_os = "windows")]
    #[test]
    fn tun_windows_preresolved_bootstrap_pins_server_domain() {
        let ips = vec!["5.6.7.8".parse::<std::net::IpAddr>().unwrap()];
        let cfg = generate(
            &domain_profile(),
            Mode::Tun,
            2080,
            &Routing::default(),
            None,
            &ips,
            false,
            TunStack::Gvisor,
        );
        let servers = cfg["dns"]["servers"].as_array().unwrap();
        let hosts = servers
            .iter()
            .find(|s| s["type"] == "hosts")
            .expect("hosts-сервер с предрезолвленным IP");
        assert_eq!(hosts["predefined"]["vpn.example.com"][0], "5.6.7.8");
        // Глобальная схема Windows не меняется.
        assert_eq!(cfg["route"]["default_domain_resolver"]["server"], "local");
        // Только proxy-outbound резолвит адрес сервера через бутстрап.
        assert_eq!(cfg["outbounds"][0]["domain_resolver"], "bootstrap");
        // Anti-loop: IP сервера исключён из маршрутов TUN.
        let excludes = cfg["inbounds"][0]["route_exclude_address"]
            .as_array()
            .unwrap();
        assert!(excludes.iter().any(|value| value == "5.6.7.8/32"));
        assert_eq!(cfg["inbounds"][0]["strict_route"], true);

        // IP-литерал сервера / пустой предрезолв → ни hosts, ни domain_resolver.
        let cfg = generate(
            &socks_profile(),
            Mode::Tun,
            2080,
            &Routing::default(),
            None,
            &ips,
            false,
            TunStack::Gvisor,
        );
        assert!(cfg["dns"]["servers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["type"] != "hosts"));
        assert!(cfg["outbounds"][0].get("domain_resolver").is_none());
    }

    #[test]
    fn xdrive_proxy_config_shape() {
        let o = Outbound::Xdrive { service:"google-drive".into(), remote_folder:"F1".into(),
            secrets:vec!["a".into(),"b".into(),"c".into()], uuid:"U1".into(), encryption:"ENC1".into(), bind: None };
        let c = xray_xdrive(&o, 2080).unwrap();
        assert_eq!(c["inbounds"][0]["protocol"], "socks");
        assert_eq!(c["inbounds"][0]["port"], 2080);
        assert_eq!(c["inbounds"][0]["settings"]["udp"], false);
        let ob = &c["outbounds"][0];
        assert_eq!(ob["protocol"], "vless");
        assert_eq!(ob["tag"], XRAY_TRAFFIC_TAG);
        assert_eq!(ob["settings"]["id"], "U1");
        assert_eq!(ob["settings"]["encryption"], "ENC1"); // VLESS Encryption обязателен
        assert_eq!(ob["mux"]["enabled"], true);            // mux.cool обязателен
        // B6: concurrency рандомизируется в 4..=8 (не дефолтные 8 у всех).
        let conc = ob["mux"]["concurrency"].as_u64().expect("mux.concurrency");
        assert!((4..=8).contains(&conc), "concurrency вне диапазона: {conc}");
        assert!(ob["mux"].get("max_concurrency").is_none());
        assert_eq!(ob["streamSettings"]["network"], "xdrive");
        assert_eq!(ob["streamSettings"]["xdriveSettings"]["service"], "google-drive");
        assert_eq!(ob["streamSettings"]["xdriveSettings"]["remoteFolder"], "F1");
        assert_eq!(ob["streamSettings"]["xdriveSettings"]["secrets"].as_array().unwrap().len(), 3);
    }
    #[test]
    fn xdrive_tun_shim_auth() {
        let o = Outbound::Xdrive { service:"google-drive".into(), remote_folder:"F1".into(),
            secrets:vec!["a".into(),"b".into(),"c".into()], uuid:"U1".into(), encryption:"ENC1".into(), bind: None };
        let c = xray_xdrive_tun_shim(&o, 2081, "PASS").unwrap();
        assert_eq!(c["inbounds"][0]["settings"]["auth"], "password");
        assert_eq!(c["inbounds"][0]["settings"]["accounts"][0]["user"], "unigate");
        assert_eq!(c["inbounds"][0]["settings"]["accounts"][0]["pass"], "PASS");
        assert_eq!(c["inbounds"][0]["settings"]["udp"], false);
        assert_eq!(c["outbounds"][0]["streamSettings"]["network"], "xdrive");
        // TUN-шим НЕ должен поднимать metrics/stats/policy: иначе Xray занял бы
        // :9090 и конфликтнул с Clash API sing-box (criterion-2 invariant).
        assert!(c["metrics"].is_null(), "shim без metrics");
        assert!(c["stats"].is_null(), "shim без stats");
        assert!(c["policy"].is_null(), "shim без policy");
    }
    #[test]
    fn xdrive_wrong_variant_err() {
        let o = Outbound::Socks{server:"x".into(),port:1,username:None,password:None};
        assert!(xray_xdrive(&o, 2080).is_err());
    }

    #[test]
    fn xdrive_android_dns_bypass_by_host() {
        // dns.rules уже есть (RU) — правило хоста становится первым, RU сохранён.
        let mut cfg = json!({
            "dns": { "servers": [], "final": "remote", "rules": [
                { "domain_suffix": [".ru"], "action": "route", "server": "local" }
            ]},
            "route": { "rules": [ {"action":"sniff"}, {"protocol":"dns","action":"hijack-dns"} ] }
        });
        xdrive_android_dns_bypass(&mut cfg);
        let dr = cfg["dns"]["rules"].as_array().unwrap();
        assert_eq!(dr.len(), 2);
        assert_eq!(dr[0], json!({
            "domain": ["www.googleapis.com", "oauth2.googleapis.com"],
            "action": "route", "server": "local"
        }));
        assert_eq!(dr[1], json!({ "domain_suffix": [".ru"], "action": "route", "server": "local" }));
        // route.rules НЕ трогаем: сокеты Xray уже protected, обход всего пакета
        // увёл бы reqwest (подписки/обновления) мимо туннеля.
        assert_eq!(cfg["route"]["rules"].as_array().unwrap().len(), 2);

        // Нет dns.rules (дефолтная маршрутизация) — создаём массив с правилом.
        let mut cfg2 = json!({ "dns": { "servers": [], "final": "remote" } });
        xdrive_android_dns_bypass(&mut cfg2);
        assert_eq!(cfg2["dns"]["rules"], json!([{
            "domain": ["www.googleapis.com", "oauth2.googleapis.com"],
            "action": "route", "server": "local"
        }]));
    }

    /// A1: uTLS включён всегда; явный fingerprint из профиля/ссылки главнее.
    #[test]
    fn utls_defaults_to_chrome_and_keeps_explicit_fingerprint() {
        let mut v = json!({});
        apply_tls(&mut v, &TlsOpts { enabled: true, ..TlsOpts::default() });
        assert_eq!(v["tls"]["utls"], json!({ "enabled": true, "fingerprint": "chrome" }));

        let mut v = json!({});
        apply_tls(
            &mut v,
            &TlsOpts {
                enabled: true,
                fingerprint: Some("firefox".into()),
                ..TlsOpts::default()
            },
        );
        assert_eq!(v["tls"]["utls"]["fingerprint"], "firefox");

        // TLS выключен — ни tls, ни utls не появляются
        let mut v = json!({});
        apply_tls(&mut v, &TlsOpts::default());
        assert!(v.get("tls").is_none());
    }

    fn hysteria2_profile() -> Profile {
        Profile {
            id: "h".into(),
            name: "h".into(),
            outbound: Outbound::Hysteria2 {
                server: "1.2.3.4".into(),
                port: 443,
                password: "pw".into(),
                sni: Some("ex.com".into()),
                insecure: false,
                obfs_password: None,
                up_mbps: None,
                down_mbps: None,
            },
            subscription_id: None,
        }
    }

    /// A2: Hysteria2 (без TlsOpts) получает uTLS chrome жёстко.
    #[test]
    fn hysteria2_gets_chrome_utls() {
        let cfg = generate(
            &hysteria2_profile(),
            Mode::Proxy,
            2080,
            &Routing::default(),
            None,
            &[],
            false,
            TunStack::Gvisor,
        );
        let tls = &cfg["outbounds"][0]["tls"];
        assert_eq!(tls["enabled"], true);
        assert_eq!(tls["utls"], json!({ "enabled": true, "fingerprint": "chrome" }));
    }

    fn xhttp_outbound() -> Outbound {
        Outbound::Vless {
            server: "1.2.3.4".into(),
            port: 443,
            uuid: "uuid".into(),
            flow: None,
            tls: TlsOpts {
                enabled: true,
                sni: Some("ex.com".into()),
                ..TlsOpts::default()
            },
            transport: Some(Transport::Xhttp {
                path: Some("/x".into()),
                host: Some("ex.com".into()),
                mode: Some("auto".into()),
                extra: None,
            }),
            bind: None,
        }
    }

    /// A4: транспорт XHTTP не должен попадать в одиночный конфиг sing-box.
    #[test]
    fn xhttp_transport_never_reaches_singbox_config() {
        let profile = Profile {
            id: "x".into(),
            name: "x".into(),
            outbound: xhttp_outbound(),
            subscription_id: None,
        };
        let cfg = generate(
            &profile,
            Mode::Proxy,
            2080,
            &Routing::default(),
            None,
            &[],
            false,
            TunStack::Gvisor,
        );
        assert!(
            serde_json::to_string(&cfg).unwrap().find("xhttp").is_none(),
            "в конфиге sing-box не должно быть строки xhttp"
        );
        assert!(cfg["outbounds"][0].get("transport").is_none());
        // Остальной outbound при этом цел: это всё ещё VLESS+TLS.
        assert_eq!(cfg["outbounds"][0]["type"], "vless");
        assert_eq!(cfg["outbounds"][0]["tls"]["utls"]["fingerprint"], "chrome");
    }

    /// A5: порт metrics Xray передаётся вызывающим (не фиксированный 9090).
    #[test]
    fn xray_metrics_uses_provided_port() {
        let mut cfg = json!({ "outbounds": [{ "tag": "proxy" }] });
        enable_xray_traffic(&mut cfg, 41234);
        assert_eq!(cfg["metrics"]["listen"], "127.0.0.1:41234");
        assert_eq!(cfg["outbounds"][0]["tag"], XRAY_TRAFFIC_TAG);
    }

    /// A12: выбор резолвера на сессию всегда из пула.
    #[test]
    fn dns_resolver_pools_return_members() {
        for _ in 0..100 {
            assert!(REMOTE_DNS_POOL.contains(&pick_dns(&REMOTE_DNS_POOL)));
            assert!(LOCAL_DNS_POOL.contains(&pick_dns(&LOCAL_DNS_POOL)));
        }
    }

    /// A10/A12: DNS-серверы TUN-конфига берутся из пулов; на не-Windows
    /// локальный резолвер — DoH без detour, на Windows — системный.
    #[test]
    fn tun_dns_servers_come_from_pools() {
        let cfg = generate(
            &socks_profile(),
            Mode::Tun,
            2080,
            &Routing::default(),
            None,
            &[],
            false,
            TunStack::Gvisor,
        );
        let servers = cfg["dns"]["servers"].as_array().unwrap();
        assert_eq!(servers[0]["type"], "https");
        assert!(REMOTE_DNS_POOL.contains(&servers[0]["server"].as_str().unwrap()));
        assert_eq!(servers[0]["detour"], "proxy");
        #[cfg(not(target_os = "windows"))]
        {
            assert_eq!(servers[1]["type"], "https");
            assert!(LOCAL_DNS_POOL.contains(&servers[1]["server"].as_str().unwrap()));
            assert!(servers[1].get("detour").is_none());
        }
        #[cfg(target_os = "windows")]
        assert_eq!(servers[1]["type"], "local");
    }

    /// A13: XHTTP без `extra` получает дефолтный xPaddingBytes, mode не меняется.
    #[test]
    fn xhttp_extra_gets_default_padding() {
        let cfg = xray_xhttp(&xhttp_outbound(), 2080).unwrap();
        let xhttp = &cfg["outbounds"][0]["streamSettings"]["xhttpSettings"];
        assert_eq!(xhttp["extra"]["xPaddingBytes"], "100-1000");
        assert_eq!(xhttp["mode"], "auto");

        // extra есть, но без xPaddingBytes — поле добавляется, остальное цело.
        let mut o = xhttp_outbound();
        if let Outbound::Vless { transport, .. } = &mut o {
            *transport = Some(Transport::Xhttp {
                path: None,
                host: None,
                mode: None,
                extra: Some(json!({ "downloadSettings": { "address": "dl.example" } })),
            });
        }
        let cfg = xray_xhttp(&o, 2080).unwrap();
        let xhttp = &cfg["outbounds"][0]["streamSettings"]["xhttpSettings"];
        assert_eq!(xhttp["extra"]["xPaddingBytes"], "100-1000");
        assert_eq!(xhttp["extra"]["downloadSettings"]["address"], "dl.example");
    }

    /// Профиль VLESS + XHTTP: `reality` — добавить Reality-ключи.
    fn xhttp_outbound_with(reality: bool) -> Outbound {
        let mut o = xhttp_outbound();
        if reality {
            if let Outbound::Vless { tls, .. } = &mut o {
                tls.reality_public_key =
                    Some("u6A3yQdgW4Cs3Kr9PVrCOqCr-M838rU3JaSOZvn3kXE".into());
                tls.reality_short_id = Some("0cfc236c".into());
                tls.fingerprint = Some("chrome".into());
            }
        }
        o
    }

    /// B7: Reality-профиль XHTTP отдаёт `security:"reality"` + `realitySettings`
    /// и НЕ содержит `tlsSettings`; flow остаётся None.
    #[test]
    fn xray_xhttp_reality_emits_reality_settings() {
        let cfg = xray_xhttp(&xhttp_outbound_with(true), 2080).unwrap();
        let ob = &cfg["outbounds"][0];
        let stream = &ob["streamSettings"];
        assert_eq!(stream["network"], "xhttp");
        assert_eq!(stream["security"], "reality");
        assert!(stream.get("tlsSettings").is_none(), "tlsSettings не должен эмититься");
        let reality = &stream["realitySettings"];
        assert_eq!(reality["serverName"], "ex.com");
        assert_eq!(reality["publicKey"], "u6A3yQdgW4Cs3Kr9PVrCOqCr-M838rU3JaSOZvn3kXE");
        assert_eq!(reality["shortId"], "0cfc236c");
        assert_eq!(reality["fingerprint"], "chrome");
        assert!(ob["settings"]["vnext"][0]["users"][0].get("flow").is_none());

        // Без SNI serverName падает на адрес сервера (Xray требует непустой).
        let mut o = xhttp_outbound_with(true);
        if let Outbound::Vless { tls, .. } = &mut o {
            tls.sni = None;
        }
        let cfg = xray_xhttp(&o, 2080).unwrap();
        let reality = &cfg["outbounds"][0]["streamSettings"]["realitySettings"];
        assert_eq!(reality["serverName"], "1.2.3.4");

        // Без shortId поле не эмитится.
        let mut o = xhttp_outbound_with(true);
        if let Outbound::Vless { tls, .. } = &mut o {
            tls.reality_short_id = None;
        }
        let cfg = xray_xhttp(&o, 2080).unwrap();
        assert!(cfg["outbounds"][0]["streamSettings"]["realitySettings"]
            .get("shortId")
            .is_none());
    }

    /// B7: обычный (не Reality) XHTTP продолжает эмитить `security:"tls"` +
    /// `tlsSettings` и не содержит `realitySettings`.
    #[test]
    fn xray_xhttp_plain_tls_keeps_tls_settings() {
        let cfg = xray_xhttp(&xhttp_outbound(), 2080).unwrap();
        let stream = &cfg["outbounds"][0]["streamSettings"];
        assert_eq!(stream["security"], "tls");
        assert_eq!(stream["tlsSettings"]["serverName"], "ex.com");
        assert_eq!(stream["tlsSettings"]["fingerprint"], "chrome");
        assert!(stream.get("realitySettings").is_none());
    }

    /// UDP через VLESS+XHTTP: SOCKS inbound (proxy и TUN-шим) принимает UDP,
    /// Xray сам упаковывает его в XUDP; mux.cool с XHTTP не включаем.
    #[test]
    fn xray_xhttp_enables_udp_without_mux() {
        let cfg = xray_xhttp(&xhttp_outbound(), 2080).unwrap();
        assert_eq!(cfg["inbounds"][0]["settings"]["udp"], true);
        assert!(cfg["outbounds"][0].get("mux").is_none(), "mux.cool несовместим с XHTTP");
        assert!(cfg["outbounds"][0]["settings"].get("multiplex").is_none());

        let shim = xray_xhttp_tun_shim(
            &xhttp_outbound_with(true),
            2081,
            "192.0.2.1".parse().unwrap(),
            "test-secret",
        )
        .unwrap();
        assert_eq!(shim["inbounds"][0]["settings"]["udp"], true);
        assert_eq!(shim["inbounds"][0]["settings"]["auth"], "password");
        assert!(shim["outbounds"][0].get("mux").is_none());
    }

    /// B7: TUN-шим Reality-профиля не дописывает `tlsSettings` (иначе
    /// `security:"reality"` и лишний объект рядом), serverName — в realitySettings.
    #[test]
    fn xray_xhttp_tun_shim_reality_has_no_tls_settings() {
        let cfg = xray_xhttp_tun_shim(
            &xhttp_outbound_with(true),
            2081,
            "192.0.2.1".parse().unwrap(),
            "test-secret",
        )
        .unwrap();
        let stream = &cfg["outbounds"][0]["streamSettings"];
        assert_eq!(stream["security"], "reality");
        assert!(stream.get("tlsSettings").is_none());
        assert_eq!(stream["realitySettings"]["serverName"], "ex.com");
        assert_eq!(
            cfg["outbounds"][0]["settings"]["vnext"][0]["address"],
            "192.0.2.1"
        );
    }

    fn vless_profile(mux: Option<bool>, bind: Option<BindOpts>) -> Profile {
        Profile {
            id: "v".into(),
            name: "v".into(),
            outbound: Outbound::Vless {
                server: "1.2.3.4".into(),
                port: 443,
                uuid: "uuid".into(),
                flow: None,
                tls: TlsOpts { enabled: true, mux, ..TlsOpts::default() },
                transport: None,
                bind,
            },
            subscription_id: None,
        }
    }

    /// B6: `multiplex` появляется ровно при `mux == Some(true)`, параметры
    /// рандомизированы в 2..=6; без флага (None/false) ключа в конфиге нет.
    #[test]
    fn multiplex_emitted_only_when_opted_in() {
        for mux in [None, Some(false)] {
            let cfg = generate(
                &vless_profile(mux, None),
                Mode::Proxy,
                2080,
                &Routing::default(),
                None,
                &[],
                false,
                TunStack::Gvisor,
            );
            assert!(cfg["outbounds"][0].get("multiplex").is_none(), "mux={mux:?}");
            assert!(!serde_json::to_string(&cfg).unwrap().contains("multiplex"));
        }

        let cfg = generate(
            &vless_profile(Some(true), None),
            Mode::Proxy,
            2080,
            &Routing::default(),
            None,
            &[],
            false,
            TunStack::Gvisor,
        );
        let m = &cfg["outbounds"][0]["multiplex"];
        assert_eq!(m["enabled"], true);
        assert_eq!(m["protocol"], "smux");
        assert_eq!(m["padding"], true);
        for key in ["max_connections", "min_streams"] {
            let n = m[key].as_u64().unwrap_or_else(|| panic!("нет {key}"));
            assert!((2..=6).contains(&n), "{key}={n} вне 2..=6");
        }
    }

    /// B6: TUIC (QUIC) не принимает `multiplex` в sing-box 1.14 — не эмитим,
    /// иначе ядро падает `unknown field "multiplex"`.
    #[test]
    fn multiplex_not_emitted_for_tuic() {
        let profile = Profile {
            id: "t".into(),
            name: "t".into(),
            outbound: Outbound::Tuic {
                server: "1.2.3.4".into(),
                port: 443,
                uuid: "uuid".into(),
                password: "pw".into(),
                congestion_control: None,
                tls: TlsOpts { enabled: true, mux: Some(true), ..TlsOpts::default() },
                bind: None,
            },
            subscription_id: None,
        };
        let cfg = generate(&profile, Mode::Proxy, 2080, &Routing::default(), None, &[], false, TunStack::Gvisor);
        assert!(cfg["outbounds"][0].get("multiplex").is_none());
    }

    /// B8: привязка эмитится только когда задана (и только непустые поля).
    #[test]
    fn bind_emitted_only_when_set() {
        let cfg = generate(
            &vless_profile(None, None),
            Mode::Proxy,
            2080,
            &Routing::default(),
            None,
            &[],
            false,
            TunStack::Gvisor,
        );
        let ob = &cfg["outbounds"][0];
        assert!(ob.get("bind_interface").is_none());
        assert!(ob.get("inet4_bind_address").is_none());

        let bind = BindOpts {
            bind_interface: Some("Ethernet".into()),
            inet4_bind_address: Some("192.168.1.50".into()),
        };
        let cfg = generate(
            &vless_profile(None, Some(bind)),
            Mode::Proxy,
            2080,
            &Routing::default(),
            None,
            &[],
            false,
            TunStack::Gvisor,
        );
        let ob = &cfg["outbounds"][0];
        assert_eq!(ob["bind_interface"], "Ethernet");
        assert_eq!(ob["inet4_bind_address"], "192.168.1.50");

        // Пустые строки = «не задано» (UI может прислать пустые поля).
        let empty = BindOpts {
            bind_interface: Some("  ".into()),
            inet4_bind_address: Some(String::new()),
        };
        let cfg = generate(
            &vless_profile(None, Some(empty)),
            Mode::Proxy,
            2080,
            &Routing::default(),
            None,
            &[],
            false,
            TunStack::Gvisor,
        );
        assert!(cfg["outbounds"][0].get("bind_interface").is_none());
        assert!(cfg["outbounds"][0].get("inet4_bind_address").is_none());
    }

    /// B8: Xray-ветки получают `sendThrough` из `inet4_bind_address`.
    #[test]
    fn xray_send_through_only_when_set() {
        let mut xhttp = xhttp_outbound();
        if let Outbound::Vless { bind, .. } = &mut xhttp {
            *bind = Some(BindOpts {
                bind_interface: Some("Ethernet".into()),
                inet4_bind_address: Some("192.168.1.50".into()),
            });
        }
        let cfg = xray_xhttp(&xhttp, 2080).unwrap();
        assert_eq!(cfg["outbounds"][0]["sendThrough"], "192.168.1.50");
        let cfg = xray_xhttp(&xhttp_outbound(), 2080).unwrap();
        assert!(cfg["outbounds"][0].get("sendThrough").is_none());

        let xdrive = Outbound::Xdrive {
            service: "google-drive".into(),
            remote_folder: "F1".into(),
            secrets: vec!["a".into(), "b".into(), "c".into()],
            uuid: "U1".into(),
            encryption: "ENC1".into(),
            bind: Some(BindOpts {
                bind_interface: None,
                inet4_bind_address: Some("192.168.1.50".into()),
            }),
        };
        let cfg = xray_xdrive(&xdrive, 2080).unwrap();
        assert_eq!(cfg["outbounds"][0]["sendThrough"], "192.168.1.50");
    }

    /// Схемная проверка РЕАЛЬНЫМИ ядрами (как `generated_proxy_config_passes_singbox_check`):
    /// VLESS с multiplex+padding+bind валиден для sing-box, XDRIVE с рандомизированным
    /// mux.cool и sendThrough — для Xray. Запускается вручную: бинарники в git не хранятся.
    #[cfg(windows)]
    #[test]
    #[ignore = "требует sing-box/xray в src-tauri/binaries (fetch-singbox.ps1)"]
    fn optional_mux_and_bind_pass_core_checks() {
        let bin = |name: &str| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("binaries")
                .join(name)
        };
        let sbox = bin("sing-box-x86_64-pc-windows-msvc.exe");
        let xray = bin("xray-x86_64-pc-windows-msvc.exe");
        assert!(sbox.exists(), "нет sing-box: {}", sbox.display());
        assert!(xray.exists(), "нет xray: {}", xray.display());

        let bind = BindOpts {
            bind_interface: Some("Ethernet".into()),
            inet4_bind_address: Some("192.168.1.50".into()),
        };
        let cfg = generate(
            &vless_profile(Some(true), Some(bind.clone())),
            Mode::Proxy,
            2080,
            &Routing::default(),
            None,
            &[],
            false,
            TunStack::Gvisor,
        );
        let path = std::env::temp_dir().join("unigate-mux-bind.json");
        std::fs::write(&path, serde_json::to_vec_pretty(&cfg).unwrap()).unwrap();
        let out = std::process::Command::new(&sbox)
            .arg("check")
            .arg("-c")
            .arg(&path)
            .output()
            .expect("запуск sing-box check");
        let _ = std::fs::remove_file(&path);
        assert!(
            out.status.success(),
            "sing-box check failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );

        let xdrive = Outbound::Xdrive {
            service: "google-drive".into(),
            remote_folder: "F1".into(),
            secrets: vec!["a".into(), "b".into(), "c".into()],
            uuid: "U1".into(),
            encryption: "mlkem768x25519plus.native.0rtt.uUWqToWX_-DkXcgJtdmcmPwIr_BzVGQJPtASZ92Ku1I".into(),
            bind: Some(bind),
        };
        let cfg = xray_xdrive(&xdrive, 2080).unwrap();
        let path = std::env::temp_dir().join("unigate-xdrive-mux-bind.json");
        std::fs::write(&path, serde_json::to_vec_pretty(&cfg).unwrap()).unwrap();
        let out = std::process::Command::new(&xray)
            .args(["run", "-test", "-c"])
            .arg(&path)
            .output()
            .expect("запуск xray run -test");
        let _ = std::fs::remove_file(&path);
        assert!(
            out.status.success(),
            "xray run -test failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// B7: XHTTP+Reality и XHTTP+TLS валидны для настоящего Xray
    /// (`xray run -test`). Запускается вручную: бинарники в git не хранятся.
    #[cfg(windows)]
    #[test]
    #[ignore = "требует xray в src-tauri/binaries (fetch-singbox.ps1)"]
    fn optional_xhttp_reality_passes_xray_check() {
        let xray = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("binaries")
            .join("xray-x86_64-pc-windows-msvc.exe");
        assert!(xray.exists(), "нет xray: {}", xray.display());

        let reality = xhttp_outbound_with(true);
        let cases = [
            ("reality", xray_xhttp(&reality, 2080).unwrap()),
            ("tls", xray_xhttp(&xhttp_outbound(), 2080).unwrap()),
            (
                "reality-shim",
                xray_xhttp_tun_shim(&reality, 2081, "192.0.2.1".parse().unwrap(), "pw").unwrap(),
            ),
        ];

        for (name, mut cfg) in cases {
            enable_xray_traffic(&mut cfg, 19091);
            let path = std::env::temp_dir().join(format!("unigate-xhttp-{name}.json"));
            std::fs::write(&path, serde_json::to_vec_pretty(&cfg).unwrap()).unwrap();
            let out = std::process::Command::new(&xray)
                .args(["run", "-test", "-c"])
                .arg(&path)
                .output()
                .expect("запуск xray run -test");
            let _ = std::fs::remove_file(&path);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success(),
                "xray run -test ({name}) failed:\nstdout: {stdout}\nstderr: {stderr}"
            );
            assert!(
                stdout.contains("Configuration OK"),
                "xray run -test ({name}): stdout={stdout} stderr={stderr}"
            );
            println!("[{name}] stdout tail: {}", stdout.trim());
        }
    }
}
