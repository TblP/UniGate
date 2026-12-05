# UniGate 1.3.1 — настройка TLS в UI, предупреждение о DNS, мультиплексирование и привязка к интерфейсу

## Что нового

### Правка TLS-параметров в форме
- Для импортированных профилей **VLESS / Trojan / VMess / TUIC** теперь можно менять **SNI, TLS-отпечаток (uTLS)** и флаг `insecure` прямо в интерфейсе — без переимпорта. Полезно, чтобы починить домен маскировки Reality (SNI) или отпечаток.
- Остальные поля профиля (транспорт, Reality-ключи, flow, XHTTP path и т.п.) сохраняются без изменений.

### Предупреждение о DNS вне туннеля
- Новый флаг **«DNS только через шифрованный канал»** (по умолчанию включён) и предупреждение в «Маршрутизации», когда DNS уходит мимо туннеля: при обходе RU, режиме «только выбранные приложения» или совместимости с другим VPN (OpenVPN). Сам механизм DNS не меняется — это информирование о компромиссе.

### Мультиплексирование (по желанию)
- Опция **мультиплексирования (smux)** для Trojan/VLESS/VMess: несколько логических потоков в одном соединении, со **случайными** `max_connections`/`min_streams` и паддингом (чтобы параметры не были одинаковыми у всех). По умолчанию выключено.
- У XDRIVE параметр `mux.concurrency` теперь рандомизируется на сессию (было фиксированное 8).

### Привязка к интерфейсу / IP (для продвинутых)
- Опциональная привязка исходящего соединения к интерфейсу или IPv4-адресу: `bind_interface` / `inet4_bind_address` для sing-box, `sendThrough` для Xray. По умолчанию выключено; спрятано в разделе «для продвинутых» с предупреждением (привязка к интерфейсу ломается при переходе Wi-Fi↔LTE). Опечатка в IP ловится при сохранении, а не падением ядра.

## Проверено
- `cargo test --lib` — 87 тестов, 0 падений; `tsc` — 0 ошибок.
- Сгенерированные конфиги с mux+bind проходят `sing-box check` и `xray run -test`. Без новых опций конфиг прежний (байт-в-байт).

## Не затронуто
Существующие профили и маршрутизация работают как раньше (все новые опции выключены по умолчанию). TUIC не мультиплексируется (QUIC) — sing-box это отвергает.

---

## English

### Edit TLS params in the form
- For imported **VLESS / Trojan / VMess / TUIC** profiles you can now change **SNI, TLS fingerprint (uTLS)** and `insecure` in the UI — no re-import needed. Useful to fix a Reality masquerade SNI or fingerprint.
- All other profile fields (transport, Reality keys, flow, XHTTP path, etc.) are preserved.

### Warning about DNS outside the tunnel
- New **"DNS only over an encrypted channel"** flag (on by default) and a warning in Routing when DNS leaves the tunnel: RU bypass, "only selected apps" mode, or other-VPN (OpenVPN) compatibility. The DNS mechanism itself is unchanged — this is transparency about the trade-off.

### Multiplexing (opt-in)
- **smux multiplexing** for Trojan/VLESS/VMess with **random** `max_connections`/`min_streams` and padding. Off by default.
- XDRIVE `mux.concurrency` is now randomized per session (was fixed 8).

### Interface / IP binding (advanced)
- Optional outbound source binding to an interface or IPv4 address: `bind_interface` / `inet4_bind_address` for sing-box, `sendThrough` for Xray. Off by default; hidden under "advanced" with a Wi-Fi↔LTE warning. A bad IP is rejected on save instead of crashing the core.

### Verified
- `cargo test --lib` — 87 tests, 0 failures; `tsc` — 0 errors.
- Generated mux+bind configs pass `sing-box check` and `xray run -test`. With no new options the config is unchanged (byte-for-byte).

### Unchanged
Existing profiles and routing behave as before (all new options are off by default). TUIC is not multiplexed (QUIC) — sing-box rejects it.
