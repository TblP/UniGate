# UniGate 1.3.0 — полный туннель, защита от IPv6-утечек, случайные локальные порты

## Что нового

### Полный туннель без клиентского split
- Новый переключатель **«Весь трафик через туннель (без клиентского split)»** (Маршрутизация). Когда включён — весь трафик клиента идёт в VPN, а обход RU и разбивка по приложениям отключаются. Это убирает отпечаток «один пользователь с двумя IP» (браузер через VPN + RU-приложение напрямую) — один из признаков VPN для цензора.
- LAN (RFC1918 / 100.64/10 / 169.254/16) остаётся **нативной**, чтобы не ломались роутеры, принтеры и RDP. Деление RU/по-приложениям, если нужно, лучше делать на сервере (каскад), а не на клиенте.

### IPv6 без утечек (Windows и Android)
- В режиме TUN IPv6 теперь **захватывается в туннель**, а «остаточный» IPv6 отбрасывается правилом `::/0 → reject` (оно идёт последним, чтобы не задеть LAN-IPv6 и анти-петлю шимов). Раньше на IPv6-сетях часть трафика могла уходить мимо VPN.
- Захват включается только при **реальном IPv6-маршруте** (на Windows — по `route print -6`); на IPv4-only сети поведение прежнее. macOS, как и раньше, тоннелирует IPv6.

### Случайные локальные порты
- Локальные порты (system-proxy/mixed, Clash API, шимы) теперь выбираются **случайно на каждое подключение** (диапазон 20000–60000) вместо фиксированных 2080/9090/2081/2082. Сторонний процесс на той же машине больше не может рассчитывать на известный порт.
- «Залипший» системный прокси после краха снимается при следующем старте: по сохранённому порту сессии, а если файла нет — по loopback-эвристике (снимаем только прокси на 127.0.0.1, чужие не трогаем).

## Проверено
- `cargo test --lib` — 79 тестов, 0 падений; `tsc` — 0 ошибок.
- `sing-box check` на сгенерированных конфигах (proxy/TUN, RU+LAN, per-app, strict, IPv6) — OK.

## Не затронуто
Протоколы, режимы proxy/TUN, совместимость с другим VPN (OpenVPN), статистика. Android использует TUN и защищённые паролем шимы — порты там оставлены фиксированными.

---

## English

### Full tunnel without client split
- New **"All traffic through the tunnel (no client split)"** toggle (Routing). When on, all client traffic goes through the VPN and RU bypass / per-app split are disabled. This removes the "one user, two IPs" fingerprint (browser via VPN + RU app direct).
- LAN (RFC1918 / 100.64/10 / 169.254/16) stays **native** so routers, printers and RDP keep working. RU/per-app split, if needed, is better done server-side (cascade).

### IPv6 leak protection (Windows and Android)
- In TUN mode IPv6 is now **captured into the tunnel** and leftover IPv6 is dropped by a `::/0 → reject` rule (emitted last so LAN-IPv6 and shim anti-loop are unaffected). Previously, on IPv6 networks, some traffic could escape the VPN.
- Capture activates only when a **real IPv6 route** exists (Windows via `route print -6`); on IPv4-only networks behaviour is unchanged. macOS already tunnels IPv6.

### Random local ports
- Local ports (system-proxy/mixed, Clash API, shims) are now chosen **randomly per connection** (range 20000–60000) instead of fixed 2080/9090/2081/2082. A same-machine process can no longer rely on a known port.
- A stale system proxy left by a crash is cleared on the next start: from the saved session port, or — if the file is missing — via a loopback heuristic (only a 127.0.0.1 proxy is cleared; foreign proxies are never touched).

### Verified
- `cargo test --lib` — 79 tests, 0 failures; `tsc` — 0 errors.
- `sing-box check` on generated configs (proxy/TUN, RU+LAN, per-app, strict, IPv6) — OK.

### Unchanged
Protocols, proxy/TUN modes, other-VPN (OpenVPN) compatibility, statistics. Android uses TUN with password-protected shims — its shim ports stay fixed.
