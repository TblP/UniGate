# UniGate 1.3.3 — sing-box 1.14.10 и UDP (XUDP) для VLESS+XHTTP

## Что нового

### UDP (XUDP) для VLESS + XHTTP
- Профили **VLESS + XHTTP** теперь пропускают **UDP**: DNS, QUIC, звонки (WebRTC/STUN), игры. В proxy-режиме SOCKS-inbound Xray слушает `udp: true`, в TUN-режиме шим Xray тоже принимает UDP.
- VLESS-исходящий Xray сам упаковывает UDP в **XUDP** (cone включён по умолчанию), поэтому `mux.cool` с XHTTP не включается — он несовместим с XHTTP.
- TUN-режим: `force_tcp_proxy` больше не режет XHTTP до TCP (остался только для XDRIVE, чей шим UDP не поддерживает) — на Windows, macOS и Android.
- На стороне сервера ничего менять не пришлось — UDP уже проходит.

### sing-box 1.14.10
- Обновлено ядро **sing-box 1.14.10** (официальный релиз SagerNet) на Windows/macOS (sidecar) и Android (libbox).
- Удалён кастомный форк `TblP/sing-box` (CONNECT-UDP поверх HTTP/3 для NaiveProxy) — NaiveProxy больше не используется; поле `udp_over_http3` убрано из профиля, импорта и генератора конфига (старые сохранённые профили загружаются).
- `fetch-singbox.ps1/.sh` тянут официальные ассеты SagerNet с закреплёнными SHA256; Android-libbox собирается из тега `v1.14.10` (добавлен тег сборки `http2legacy`).
- libbox 1.14.10 расширил `PlatformInterface` методом `underAppStore()` — заглушка добавлена в `UniGateVpnService`.

### Исправление гонки при отключении VPN (Windows)
- При повторном/одновременном отключении (ручной disconnect и выход/смена профиля) второй обработчик мог не найти уже завершённый процесс ядра и возвращал ошибку `не удалось завершить ... (код 5)`. Теперь `ACCESS_DENIED` для уже завершившегося процесса (подтверждено `WaitForSingleObject`) считается успешным завершением.

## Проверено
- `cargo test --lib` — 93 теста, 0 падений; `tsc --noEmit` — 0 ошибок.
- `sing-box check` 1.14.10: proxy- и TUN-конфиги (plain, RU+LAN+per-app, strict/IPv6, system-стек) — OK; `xray run -test` XHTTP+Reality (proxy и TUN-шим) — OK.
- Android `libbox.aar` (sing-box 1.14.10 + awg-shim + xray-android-bridge) собран успешно.

## Не затронуто
Остальные протоколы и маршрутизация работают как раньше. XDRIVE по-прежнему TCP-only (его SOCKS-шим не принимает UDP). Профили NaiveProxy работают через официальный sing-box без UDP поверх HTTP/3.

---

## English

### UDP (XUDP) for VLESS + XHTTP
- **VLESS + XHTTP** profiles now carry **UDP**: DNS, QUIC, calls (WebRTC/STUN), games. In proxy mode Xray's SOCKS inbound listens with `udp: true`; in TUN mode the Xray shim also accepts UDP.
- Xray's VLESS outbound automatically wraps UDP into **XUDP** (cone is enabled by default), so `mux.cool` is not enabled with XHTTP (incompatible).
- TUN mode: `force_tcp_proxy` no longer limits XHTTP to TCP (kept only for XDRIVE, whose shim does not support UDP) on Windows, macOS and Android.
- No server-side changes were needed — UDP already passes through.

### sing-box 1.14.10
- Core updated to **sing-box 1.14.10** (official SagerNet release) for Windows/macOS sidecars and Android libbox.
- Removed the custom `TblP/sing-box` fork (NaiveProxy CONNECT-UDP over HTTP/3) — NaiveProxy is no longer used; the `udp_over_http3` field was removed from profile, import and config generation (old saved profiles still load).
- `fetch-singbox.ps1/.sh` download official SagerNet assets with pinned SHA256; Android libbox is built from tag `v1.14.10` (added `http2legacy` build tag).
- libbox 1.14.10 added `PlatformInterface.underAppStore()` — stub added to `UniGateVpnService`.

### Windows VPN disconnect race fix
- On repeated/concurrent disconnect (manual disconnect plus exit/profile switch) the second handler could miss an already-terminated core process and return `не удалось завершить ... (код 5)`. `ACCESS_DENIED` for an already-exited process (confirmed by `WaitForSingleObject`) is now treated as success.

### Verified
- `cargo test --lib` — 93 tests, 0 failures; `tsc --noEmit` — 0 errors.
- `sing-box check` 1.14.10: proxy and TUN configs (plain, RU+LAN+per-app, strict/IPv6, system stack) — OK; `xray run -test` XHTTP+Reality (proxy and TUN shim) — OK.
- Android `libbox.aar` (sing-box 1.14.10 + awg-shim + xray-android-bridge) builds successfully.

### Unchanged
All other protocols and routing behave as before. XDRIVE stays TCP-only (its SOCKS shim does not accept UDP). NaiveProxy profiles work through the official sing-box without HTTP/3 UDP.
