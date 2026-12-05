# UniGate 1.3.2 — VLESS XHTTP + Reality

## Что нового

### XHTTP поверх Reality
- Профиль **VLESS + XHTTP** теперь поддерживает **Reality** — раньше XHTTP принимал только обычный TLS.
- В Xray-конфиг для такого профиля генерируется `security: "reality"` + `realitySettings` (`serverName`, `publicKey`, `shortId`, `fingerprint`), без `tlsSettings`. Обычный TLS-XHTTP не изменился (байт-в-байт).
- Импорт: ссылка `vless://...&type=xhttp&security=reality&pbk=...&sid=...&sni=...` и Xray JSON с `network: "xhttp"` + `security: "reality"` разбираются в профиль. Reality-ссылка без `pbk` отвергается.
- TUN-режим: `serverName` пишется в `realitySettings` (раньше в Reality-поток мог попасть лишний `tlsSettings`).

## Проверено
- `cargo test --lib` — 92 теста, 0 падений; `tsc` — 0 ошибок.
- Сгенерированные XHTTP-конфиги (Reality, обычный TLS, Reality-TUN-шим) проходят `xray run -test` на 26.11.9.
- Сквозной тест: клиент XHTTP+Reality → RU-вход → reverse-туннель → зарубежный выход; egress совпадает с выходным сервером.

## Не затронуто
Существующие профили (включая VLESS Reality без XHTTP) работают как раньше.

---

## English

### XHTTP over Reality
- **VLESS + XHTTP** profiles now support **Reality** (previously plain TLS only).
- The generated Xray config uses `security: "reality"` + `realitySettings` (`serverName`, `publicKey`, `shortId`, `fingerprint`) and no `tlsSettings`. Plain-TLS XHTTP is unchanged (byte-for-byte).
- Import: `vless://...&type=xhttp&security=reality&pbk=...&sid=...&sni=...` links and Xray JSON with `network: "xhttp"` + `security: "reality"` parse into a profile. A Reality link without `pbk` is rejected.
- TUN mode: `serverName` is written into `realitySettings` (a stray `tlsSettings` could previously be injected into a Reality stream).

### Verified
- `cargo test --lib` — 92 tests, 0 failures; `tsc` — 0 errors.
- Generated XHTTP configs (Reality, plain TLS, Reality TUN shim) pass `xray run -test` on 26.11.9.
- End-to-end: XHTTP+Reality client → RU entry → reverse tunnel → foreign exit; egress matches the exit server.

### Unchanged
Existing profiles (including VLESS Reality without XHTTP) behave as before.
