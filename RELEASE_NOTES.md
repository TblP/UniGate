# UniGate 1.2.8 — XDRIVE и отзывчивая плитка Android

## Что нового

### XDRIVE — новый транспорт

- Поддержка **XDRIVE** — транспорта Xray-core поверх Google Drive. Трафик уходит на адреса Google, а не на «сожжённый» IP выходного сервера, поэтому обход IP-бана ТСПУ больше не зависит от блокировки конкретного VPS. Работает на **Windows, macOS и Android**.
- В режиме TUN сохраняются split-tunneling (LAN / RU / по приложениям) и статистика Clash API: XDRIVE поднимается как локальный SOCKS-шим, а маршрутизацией и статистикой по-прежнему управляет sing-box.
- Профиль создаётся **только импортом** (ручной формы нет): share-ссылкой `xdrive://…` или полным Xray JSON. Экспорт — та же ссылка `xdrive://` и полный JSON; в диалоге «Поделиться» показывается предупреждение, что ссылка/JSON содержат OAuth-секреты.
- Анти-петля: на Windows/macOS трафик процесса Xray уводится мимо туннеля; на Android сокеты транспорта защищены через `VpnService.protect`, а его DNS-запросы обходятся по имени хоста.
- Первое соединение после холодного старта может не установиться (рукопожатие) — достаточно повторить.

### Android: отзывчивость плитки и виджета

- Переключение через плитку быстрых настроек / виджет больше не подтормаживает: локализованный контекст кэшируется (AssetManager не пересоздаётся на каждый текст), на горячем пути настройки пишутся через `apply()` вместо синхронного `commit()`, а обновление виджетов вынесено с главного потока.

### Укрепление безопасности (по ревью)

- Импорт XDRIVE отсекает некорректный VLESS Encryption (`mlkem…`), который раньше ронял Xray паникой, и требует ровно 3 секрета google-drive.
- На Android выставлено `allowBackup="false"` — OAuth refresh-token больше не попадают в облачный бэкап и перенос на новое устройство.
- Конфиг Xray с секретами удаляется при отключении и выходе.
- `"Google Drive"` нормализуется в `"google-drive"` (Xray объявил старое значение deprecated).

### Проверено

- Windows: proxy и TUN вживую.
- Android: XDRIVE на реальном устройстве (выход через чистый IP, RU-обход, split по приложениям), плитка/виджет без лага.
- macOS: сборка проходит; XDRIVE на macOS пока не проверялся на устройстве (функция opt-in, остальные режимы macOS не затронуты).

---

## English

### XDRIVE — new transport

- Adds **XDRIVE**, an Xray-core transport over Google Drive. Traffic goes to Google's addresses rather than the burned exit-server IP, so bypassing TSPU IP bans no longer depends on a single VPS address. Works on **Windows, macOS and Android**.
- In TUN mode split-tunneling (LAN / RU / per-app) and Clash API stats are preserved: XDRIVE runs as a local SOCKS shim while sing-box keeps routing and statistics.
- The profile is created by **import only** (no manual form): an `xdrive://…` share link or a full Xray JSON. Export produces the same `xdrive://` link and full JSON; the Share dialog warns that the link/JSON contains OAuth secrets.
- Anti-loop: on Windows/macOS the Xray process traffic is routed outside the tunnel; on Android the transport's sockets are protected via `VpnService.protect` and its DNS queries are bypassed by host name.
- The first connection after a cold start may fail (handshake) — just retry.

### Android: tile & widget responsiveness

- Toggling via the Quick Settings tile / widget no longer lags: the localized context is cached (AssetManager is not recreated per string), preferences use `apply()` instead of a synchronous `commit()` on the hot path, and widget updates run off the main thread.

### Security hardening (from review)

- XDRIVE import rejects malformed VLESS Encryption (`mlkem…`) that previously crashed Xray with a panic, and requires exactly 3 google-drive secrets.
- Android sets `allowBackup="false"` — OAuth refresh tokens are no longer eligible for cloud backup or device-to-device transfer.
- The Xray config with secrets is removed on disconnect and exit.
- `"Google Drive"` is normalized to `"google-drive"` (Xray marked the former deprecated).

### Verified

- Windows: proxy and TUN live.
- Android: XDRIVE on a real device (egress via a clean IP, RU bypass, per-app split), tile/widget without lag.
- macOS: builds; XDRIVE on macOS is not device-tested yet (opt-in feature, other macOS modes unaffected).
