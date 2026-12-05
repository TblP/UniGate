# UniGate 1.2.9 — усиление маскировки и приватности

Релиз без новых протоколов: закрыты слабые места, по которым ТСПУ/DPI цепляется к трафику и по которым приложение «сдаёт» VPN. Всё — по итогам аудита против модели конца 2026.

## Что изменилось

### Маскировка TLS / протокола
- **uTLS-отпечаток браузера по умолчанию.** Все TLS-протоколы (VLESS/Trojan/VMess/TUIC), Hysteria2 и XHTTP теперь по умолчанию используют `fingerprint: chrome` — больше нет характерного отпечатка Go-TLS (JA3/JA4-палево), даже если в ссылке отпечаток не указан.
- **XHTTP — рандомный паддинг по умолчанию** (`xPaddingBytes`), чтобы размеры пакетов не выдавали туннель.
- **Валидация Reality SNI.** Профиль Reality без домена маскировки или с IP в SNI теперь отклоняется при импорте/подключении. Self-steal (свой домен, отдающий реальный сайт на том же сервере) — разрешён.

### DNS без утечек
- **Домен VPN-сервера резолвится через DoH**, а не системным резолвером — раньше при каждом подключении имя сервера уходило в plaintext к провайдеру.
- **Теперь и на Windows**: предварительный DoH-резолв выполняется для всех TUN-протоколов, а не только для AWG/XHTTP. Схема маршрутизации и совместимость с другим VPN (OpenVPN) не тронуты.
- **Локальный резолвер (RU/обход) — через DoH**, плюс выбор резолвера из пула на сессию (нет одинаковой у всех пары `8.8.8.8 + 77.88.8.8`).

### Гигиена секретов и локальных портов
- **Метрики Xray — на случайном порту** (больше нет открытого фиксированного `:9090`).
- **Секретные файлы — только для владельца (`0600`)** на macOS/Linux; `running-config.json` живёт лишь пока подключено; ключ AmneziaWG (`awg-shim.conf`) удаляется сразу после запуска движка.
- **Валидация профилей при сохранении** (создание/правка/подписки). В подписке один битый сервер больше не валит всю подписку — он пропускается и попадает в счётчик пропущенных.

## Проверено
- `cargo test --lib` — 72 теста, 0 падений; `tsc` — 0 ошибок.
- Сгенерированные конфиги проходят `sing-box check` (в т.ч. новый Windows-TUN с hosts-бутстрапом) и `xray run -test`.

## Не затронуто
Совместимость с другим VPN (OpenVPN), маршрутизация/сплит (LAN/RU/по приложениям), режимы proxy/TUN и все существующие протоколы работают как раньше.

---

## English

### TLS / protocol masquerade
- **Browser uTLS fingerprint by default.** All TLS protocols (VLESS/Trojan/VMess/TUIC), Hysteria2 and XHTTP now default to `fingerprint: chrome` — no more Go-TLS (JA3/JA4) tell, even when a link omits the fingerprint.
- **Random XHTTP padding by default** (`xPaddingBytes`) so packet sizes don't give away the tunnel.
- **Reality SNI validation.** A Reality profile without a masquerade domain, or with an IP as SNI, is rejected on import/connect. Self-steal (own domain serving a real site on the same server) is allowed.

### DNS without leaks
- **The VPN server domain is resolved via DoH**, not the system resolver — previously the server name leaked in plaintext to the ISP on every connect.
- **Now on Windows too**: the DoH pre-resolve runs for all TUN protocols, not only AWG/XHTTP. Routing and other-VPN (OpenVPN) compatibility are unchanged.
- **Local resolver (RU/bypass) uses DoH**, plus a per-session resolver picked from a pool (no identical `8.8.8.8 + 77.88.8.8` pair for everyone).

### Secret & local-port hygiene
- **Xray metrics on a random port** (no fixed open `:9090`).
- **Secret files are owner-only (`0600`)** on macOS/Linux; `running-config.json` exists only while connected; the AmneziaWG key (`awg-shim.conf`) is deleted right after the engine starts.
- **Profile validation on save** (create/edit/subscriptions). One broken server in a subscription no longer fails the whole subscription — it is skipped and counted.

### Verified
- `cargo test --lib` — 72 tests, 0 failures; `tsc` — 0 errors.
- Generated configs pass `sing-box check` (incl. the new Windows-TUN hosts-bootstrap) and `xray run -test`.

### Unchanged
Other-VPN (OpenVPN) compatibility, routing/split (LAN/RU/per-app), proxy/TUN modes and all existing protocols behave as before.
