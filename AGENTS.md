# AGENTS.md — UniGate

Рабочий контекст проекта для Codex. Держим этот файл в актуальном состоянии: при смене решений — правим здесь.

## Что это

**UniGate** — кроссплатформенный (Windows → macOS → Linux) open-source клиент для VPN/прокси/туннелей с единым интерфейсом. Подробности и цели — в [README.md](README.md).

Главный архитектурный принцип: **протоколы мы не реализуем сами**. Все перечисленные в README протоколы (Hysteria 2, SOCKS5, HTTP(S), Shadowsocks, VMess, VLESS, Trojan, TUIC, AmneziaWG) умеет **sing-box** — один Go-бинарник. UniGate выступает оболочкой: хранит профили, генерирует для sing-box JSON-конфиг, запускает его дочерним процессом и читает статистику. Это проверенный подход (nekoray, Hiddify, sing-box GUI).

## Стек

| Слой | Технология | Причина |
|------|-----------|---------|
| GUI-оболочка | **Tauri 2** (Rust backend) | Минимальное потребление ресурсов (нативный webview ОС, бинарник ~10–15 МБ) — прямо по целям проекта |
| Фронтенд | **React + TypeScript + Vite** | Богатая экосистема UI, быстрый dev-цикл |
| Бэкенд/IPC | **Rust** (внутри Tauri) | Управление процессами, конфигами, правами, хранилище |
| Сетевое ядро | **sing-box** (бинарник-sidecar) | Покрывает все протоколы из README одним движком |
| Стейт фронта | TBD на Phase 1 (Zustand — кандидат) | Лёгкий, без бойлерплейта |
| Хранилище | JSON-файлы → при росте SQLite | Профили, настройки |

### Установлено в окружении
Node 22, npm 10, Python 3.10, .NET 9, cmake, git. **Rust — нужно доустановить** (`rustup`). Go не нужен (sing-box берём готовым бинарником, не собираем).

## Структура репозитория (целевая)

```
UniGate/
├── src/                  # фронтенд (React + TS)
│   ├── components/        # UI-компоненты
│   ├── features/          # профили, подключение, статистика, настройки
│   ├── store/             # стейт-менеджмент
│   └── lib/               # вызовы Tauri IPC, типы
├── src-tauri/            # бэкенд (Rust)
│   ├── src/
│   │   ├── core/          # менеджер процесса sing-box
│   │   ├── config/        # генератор sing-box JSON из профиля
│   │   ├── profiles/      # CRUD + хранилище
│   │   ├── stats/         # чтение Clash API статистики
│   │   └── commands.rs    # #[tauri::command] — мост во фронт
│   ├── binaries/          # sing-box-<target-triple>(.exe) — sidecar
│   └── tauri.conf.json
└── AGENTS.md
```

## Архитектура подключения

```
React UI  --IPC-->  Rust (Tauri)  --spawn/JSON-->  sing-box  --сеть-->  интернет
   ^                     |                              |
   |   статистика  <-- Clash API (localhost HTTP) <-----+
```

Два режима работы (важно для плана — растут по сложности прав):
- **Proxy mode** — sing-box поднимает локальный SOCKS/HTTP inbound, ставим системный прокси. **Прав администратора не нужно.** Делаем первым.
- **TUN mode** — полноценный VPN с маршрутизацией и split-tunneling. **Нужны admin (Win) / root-хелпер (macOS).** Сложный, делаем позже.

## План разработки (от простого к сложному)

> Принцип: каждая фаза заканчивается чем-то работающим и проверяемым. Не уходим в следующую, пока текущая не запускается.

### Phase 0 — Bootstrap ⚙️ ✅ ГОТОВО
- [x] Установить Rust (`rustup`) + проверить `cargo` (1.96, stable-msvc)
- [x] Скаффолд Tauri 2 + React + TS + Vite, запуск окна (`npm run tauri dev`)
- [x] Положить бинарник sing-box в `src-tauri/binaries/`, настроить как sidecar (`externalBin` + scope в capabilities)
- [x] Из Rust вызвать `sing-box version` (команда `singbox_version`) и показать версию в UI
- **Готово:** окно открывается, UI показывает версию sing-box v1.13.14.

### Phase 1 — Базовая архитектура 🏗️ ✅ ГОТОВО
- [x] Доменные модели: `Profile`, `Outbound`, `ConnectionState`, `Settings` ([models.rs](src-tauri/src/models.rs)) + зеркало в TS ([types.ts](src/lib/types.ts))
- [x] Стейт-менеджмент на фронте (Zustand, [useAppStore.ts](src/store/useAppStore.ts)) + типобезопасный IPC-слой ([ipc.ts](src/lib/ipc.ts))
- [x] Хранилище настроек на диске (атомарная запись JSON в app config dir, [settings.rs](src-tauri/src/settings.rs))
- [x] Каркас IPC-команд ([commands.rs](src-tauri/src/commands.rs)): `singbox_version`, `get_settings`, `save_settings`
- **Готово:** мост фронт↔Rust типобезопасен; настройки сохраняются на диск (`%APPDATA%/com.unigate.app/settings.json`) и переживают перезапуск.
- **Примечание:** тема пока только хранится, не применяется к UI — применение перенесено в Phase 9.

### Phase 2 — Управление профилями 👤 ✅ ГОТОВО
- [x] CRUD профилей в UI (создать/редактировать/удалить/дублировать) — [ProfilesPanel.tsx](src/features/profiles/ProfilesPanel.tsx), [ProfileForm.tsx](src/features/profiles/ProfileForm.tsx)
- [x] Персист профилей на диск (`profiles.json`, общий атомарный слой [storage.rs](src-tauri/src/storage.rs))
- [x] Список профилей, выбор/снятие активного (хранится в `settings.activeProfileId`)
- **Готово:** профили создаются/редактируются/удаляются/дублируются, активный выбирается и снимается; всё переживает перезапуск. Команды: `list/create/update/delete/duplicate_profile`.

### Phase 3 — Первое подключение (proxy mode) 🚀 ✅ ГОТОВО
- [x] Генератор sing-box config (SOCKS5/HTTP, валиден по схеме) — [config.rs](src-tauri/src/config.rs)
- [x] Менеджер процесса: spawn / kill sing-box, managed state, события, watch падений — [connection.rs](src-tauri/src/connection.rs)
- [x] Локальный `mixed`-inbound (127.0.0.1:2080) + системный прокси Windows (winreg + WinInet refresh, без админа) — [sysproxy.rs](src-tauri/src/sysproxy.rs)
- [x] Кнопка Connect/Disconnect + индикатор состояния — [ConnectionPanel.tsx](src/features/connection/ConnectionPanel.tsx)
- [x] Cleanup при выходе (kill + снять прокси) через `RunEvent::Exit`
- **Готово:** проверено реально — трафик идёт через профиль (выходной IP = адрес прокси). Команды: `connect/disconnect/get_connection_state/local_proxy_addr`, событие `connection-state`.
- **Заметки на будущее:** локальный порт пока фиксированный (2080) — сделать настраиваемым/динамическим; статистику скорости добавит Phase 5 (Clash API).

### Phase 4 — Hysteria 2 + импорт ⚡ ✅ ГОТОВО
- [x] Outbound::Hysteria2 в моделях + генератор конфига (tls/sni/insecure/obfs/up-down) — валиден по схеме
- [x] Реальное подключение к Hysteria 2 серверу — проверено (egress через туннель)
- [x] Импорт профиля из ссылки `hysteria2://` (формат Happ) и JSON sing-box — [import.rs](src-tauri/src/import.rs), команда `import_profile`, [ImportDialog.tsx](src/features/profiles/ImportDialog.tsx)
- [x] Hysteria2 в форме профиля; необязательные поля (SNI/obfs/insecure/скорости) свёрнуты в «Дополнительно»
- [x] **Доп. устойчивость:** реконсиляция системного прокси на старте (`reconcile_startup`) — снимает «зависший» прокси после нештатного выхода
- **Готово:** Hysteria 2 подключается; профили создаются и руками, и импортом ссылки/JSON.
- **На будущее (Phase 6):** ссылки остальных протоколов (vless/vmess/ss/trojan/tuic) + подписки.

### Phase 5 — Статистика и мониторинг 📊 ✅ ГОТОВО
- [x] Clash API sing-box на localhost (`experimental.clash_api`, порт 9090) — [config.rs](src-tauri/src/config.rs)
- [x] Опрос `/connections` раз в секунду, расчёт скорости из дельты, события `traffic` (reqwest) — [stats.rs](src-tauri/src/stats.rs)
- [x] Реалтайм ↓/↑ скорость + суммарный трафик за сессию в ConnectionPanel; сброс при отключении
- **Готово:** в UI бежит живая статистика — проверено реально.
- **Заметки:** Clash API слушает localhost и требует случайный токен подключения; порт 9090 фиксированный — при конфликте сделать настраиваемым.

### Phase 6 — Импорт / экспорт / подписки 💾 ✅ ГОТОВО
- [x] Парсинг share-ссылок: `hysteria2://`, `vless://`, `vmess://`, `ss://`, `trojan://`, `tuic://` + `vpn://` Amnezia (Phase 4 + 8 + 7c, [import.rs](src-tauri/src/import.rs))
- [x] **Экспорт** профиля в share-ссылку (socks/http → JSON, AmneziaWG → `vpn://base64url(qCompress(JSON))`) — [export.rs](src-tauri/src/export.rs), команда `export_profile`, кнопка «Поделиться»; для AWG интерфейс показывает только ссылку, сырой `.conf` не выводит; round-trip юнит-тесты
- [x] **Подписки** (subscription URL) — [subscriptions.rs](src-tauri/src/subscriptions.rs): reqwest+rustls, скачивание, base64/plain-парсинг списка ссылок → профили (с `subscriptionId`); команды `list/add/update/delete_subscription`, [SubscriptionsPanel.tsx](src/features/subscriptions/SubscriptionsPanel.tsx). Парсер покрыт тестами.
- **Готово:** профиль создаётся вставкой подписки (список серверов, обновление); профили экспортируются в ссылку.

### Phase 7 — TUN mode + split tunneling + AmneziaWG 🔀 (самая сложная) ✅ ГОТОВО
Требует прав администратора и реально перенаправляет весь трафик ОС. Разбита на под-этапы:

**7a — TUN-режим (sing-box):** ✅ ГОТОВО
- [x] wintun.dll рядом с sidecar (в git не коммитим, как и sing-box)
- [x] `Settings.mode` (proxy/tun) + ветка генератора TUN-конфига ([config.rs](src-tauri/src/config.rs) `generate_tun`)
- [x] Повышение прав: `is_elevated` + relaunch elevated (UAC) ([elevation.rs](src-tauri/src/elevation.rs)); в TUN системный прокси НЕ ставим
- [x] UI: переключатель режима + предупреждение про админа ([App.tsx](src/App.tsx))
- **Готово:** TUN проверен реально (Hysteria 2 + SOCKS5 под админом) — весь трафик через туннель. Лог ядра пишется в `sing-box.log` (level warn).

**7b — Split-tunneling:** ✅ ГОТОВО
- [x] `Settings.routing` (bypass_lan/bypass_ru/app_mode/apps) + генерация route-правил в [config.rs](src-tauri/src/config.rs) `generate_tun` (только TUN)
- [x] Обход LAN (`ip_is_private`) и RU (`geoip-ru.srs` rule-set + домены `.ru/.рф/.su`) → direct. При `bypass_lan` в `tun.route_exclude_address` всегда идут RFC1918 + `100.64.0.0/10` + `169.254.0.0/16`. На Windows при `vpn_compatibility` до старта TUN дополнительно обнаруживаем конкретные IPv4-маршруты активных OpenVPN/WireGuard/корпоративных VPN-адаптеров. Default/half-default и префиксы шире `/8` отбрасываются: обычный интернет по-прежнему перекрывает UniGate, а за вторым VPN остаются только его корпоративные сети.
- [x] Служебная IPv4-сеть TUN — `198.18.0.1/30` (benchmark range), а не прежняя `172.18.0.1/30`: корпоративный маршрут OpenVPN `172.16.0.0/12` иначе пересекался с TUN UniGate и при одновременном подключении убивал интернет.
- [x] Опциональная совместимость DNS с OpenVPN Connect на Windows: отдельная настройка `routing.vpn_compatibility` (UI «Совместимость с другим VPN», по умолчанию выключена и требует `bypass_lan`). Только при её включении выключаем `strict_route`, после создания TUN очищаем его служебный DNS и ставим метрику 5000. Windows выбирает DNS TAP/DCO OpenVPN, а обычный трафик остаётся в более специфичных auto-route маршрутах UniGate. Компромисс явно показан в UI: системный DNS идёт вне UniGate.
- [x] По приложениям (`process_name`): режимы Only (только выбранные через VPN) / Except (выбранные напрямую)
- [x] **Android 1.2.5:** в режиме «Только выбранные» системный список пакетов дополняется правилом `package_name` в sing-box на Android 10+. `VpnService` передаёт все имена пакетов владельца соединения в libbox. Ядро отклоняет обычные соединения из TUN при неизвестном или неразрешённом владельце. DNS-запросы из TUN без подтверждённого пакета используют настроенный прямой резолвер. Если Android не принял ни одного выбранного пакета, подключение прерывается. Режим «Только Chrome» проверен на Android 16 через RKNHardering.
- [x] DNS следует split по приложениям: в Only выбранные используют remote DNS через VPN, остальные — local; в Except выбранные используют local, остальные — remote. Кэши DNS-серверов разделены, чтобы remote-ответ не попадал в direct-приложение. Исключение: при включённой Windows-настройке совместимости с другим VPN системный DNS осознанно передаётся ОС/OpenVPN.
- [x] UI [RoutingPanel.tsx](src/features/routing/RoutingPanel.tsx): тогглы + список приложений; **выбор .exe** нативным диалогом (tauri-plugin-dialog) → берём имя процесса (точный регистр)
- [x] Проверено реально: RU-сайты напрямую (реальный IP на 2ip.ru), остальное через VPN; per-app работает
- **Заметки:** geosite-ru официального нет → RU по geoip-ru (IP) + `.ru/.рф/.su` (домены). `geoip-ru.srs` в `binaries/` в git не коммитим. Fetch-скрипты теперь всегда скачивают свежую базу через temp + проверку magic/size; при подключении `prepare_geoip()` раз в сутки обновляет кэш в app config dir, а при офлайне/ошибке берёт прежний кэш или bundled-копию. Split — только sing-box в TUN, не legacy AmneziaWG.

**7c — Amnezia `vpn://` импорт + AmneziaWG:**
- [x] Декодер контейнера `vpn://` Amnezia (base64url → qCompress[4 байта BE длина]+zlib → JSON) — [import.rs](src-tauri/src/import.rs) `from_amnezia`, крейт `flate2`
- [x] Маппинг контейнера `amnezia-xray` (встроенный Xray-конфиг) → наш Outbound (vless/vmess/trojan/ss, вкл. Reality/ws/grpc) — `xray_to_outbound`; юнит-тест `amnezia_vpn_xray_vless`
- [x] **Находка:** реальный `vpn://` пользователя — это `amnezia-xray` с **VLESS+Reality**, а НЕ AmneziaWG → работает через sing-box прямо сейчас (proxy+TUN). Импорт уже доступен через существующий диалог «Импорт».
- [x] Контейнеры `amnezia-awg`/`wireguard` → движок **amneziawg.exe** (amneziawg-windows-client 3.1.0). Импорт awg-контейнера: берём `awg.last_config.config` (готовый `.conf`), подставляем DNS (`dns1`/`dns2`), добавляем `MTU` из `last_config.mtu`. Модель `Outbound::AmneziaWg{config,server,port}`; ветка движка в [connection.rs](src-tauri/src/connection.rs) (`/installtunnelservice`/`/uninstalltunnelservice`). Формат 3.1 с `HeaderProtectionKey`, padding/timing ranges, `RandomTrailers` и `DisableCookies` сохраняется без потерь.
- **Готово:** `vpn://` импортируется и подключается — xray (VLESS) через sing-box ✅, AmneziaWG через amneziawg.exe ✅.

**AmneziaWG через awg-shim — split-tunneling и статистика (июль 2026; шим проверен standalone реально, связка в приложении ⏳ ждёт проверки):**
- **Архитектура:** свой Go-шим [awg-shim/](awg-shim/) — userspace AmneziaWG (`amneziawg-go` + gVisor netstack, БЕЗ TUN-адаптера и прав) торчит локальным **SOCKS5 с TCP CONNECT и UDP ASSOCIATE** на 127.0.0.1:2081. sing-box остаётся мозгом маршрутизации: для него AWG-профиль превращается в socks-outbound ([connection.rs](src-tauri/src/connection.rs) `gen_profile`) → **весь split (LAN/RU/per-app), статистика Clash API и proxy-режим (без админа!) работают для AmneziaWG** как для остальных протоколов.
- **Защита локальных интерфейсов (1.2.4):** для SOCKS5 AmneziaWG UniGate генерирует пароль на каждое подключение. UDP передаётся через тот же авторизованный TCP-транспорт между sing-box и помощником. Android применяет защиту при старте VPN, включая восстановление старых сохранённых подключений.
- **Анти-петля:** трафик самого шима обязан идти мимо TUN — в route.rules вставляются (после sniff/hijack-dns) правила `process_name=<имя шима>` → direct и `ip_cidr=<IP сервера>/32` → direct.
- **Windows + доменный AWG Endpoint:** перед запуском TUN домен резолвится системным DNS, выбранный IP закрепляется в рабочем конфиге шима на эту сессию и добавляется в `tun.route_exclude_address` вместе с direct-правилом. На следующем подключении DNS проверяется снова. Если IP определить не удалось, подключение прерывается до создания TUN, чтобы не зациклить трафик.
- **Windows release-сборка:** `tauri.windows.conf.json` пересобирает `awg-shim` перед сборкой фронтенда. Нельзя упаковывать старый бинарник из `src-tauri/binaries`: версия `amneziawg-go v0.2.19` отвергает диапазон `PersistentKeepalive = 25-35` из AWG 3.1, из-за чего не запускаются даже профили с IP endpoint. Интеграционный Go-тест проверяет передачу диапазона до `device.IpcSet`.
- **Lifecycle:** шим запускается ДО ядра (endpoint резолвится системным резолвером, пока наш TUN не активен), READY по stdout; stdin-пайп = «умер UniGate → шим выходит сам». Убивается в disconnect/cleanup/при падении ядра (`kill_shim`).
- **Fallback:** если бинаря шима нет рядом — старый путь (`amneziawg.exe /installtunnelservice` / awg-quick), полный туннель без split; UI показывает «статистика недоступна» только для legacy (команда `awg_shim_available`).
- **Сборка:** [scripts/build-awg-shim.ps1](scripts/build-awg-shim.ps1) (вызывается из fetch-singbox.ps1; сам скачивает портативный Go в `%LOCALAPPDATA%\unigate-tools\go`, если Go нет). CI: setup-go до fetch-шага. Бинарь — externalBin `binaries/awg-shim` (в git не коммитится, как все бинарники).
- **⚠️ Зависимости Go:** shim обновлён на модуль `amneziawg-go/v3` **v3.1.20260814**. Он поддерживает прежние AWG-поля и параметры 3.1; конфиговые booleans `on/off` нормализуются в UAPI `true/false`, а `HeaderProtectionKey` переводится из base64 в hex.
- **Проверено standalone на реальном AWG 1.5 конфиге (Jc..I5):** READY, TCP через туннель (egress = IP AWG-сервера), UDP ASSOCIATE (DNS-ответ 8.8.8.8 через туннель). Первый CONNECT после холодного старта может отвалиться (рукопожатие) — повтор проходит.
- **macOS:** awg-shim собирается в `fetch-awg-macos.sh` и бандлится как sidecar. AmneziaWG идёт через sing-box, поэтому RU/LAN/per-app split и Clash API статистика доступны как на Windows. `awg-quick` остаётся fallback, если shim отсутствует. Связка ждёт реального теста на Mac.

**AmneziaWG-движок (legacy, полный туннель) — важные находки (проверено реально):**
- **wintun.dll обязана лежать РЯДОМ с `amneziawg.exe`**, который прописывается в сервис тоннеля — иначе сервис падает с `exit code 3` (не может создать Wintun-адаптер). Поэтому запускаем копию из `src-tauri/binaries/` (там wintun.dll), а НЕ из `target/debug/` (куда Tauri кладёт sidecar без wintun.dll) — см. `awg_exe()` в connection.rs.
- Вызывать `amneziawg.exe` через **`std::process::Command`** (как консоль), а НЕ через Tauri-sidecar `.output()` — GUI-exe с перенаправлением stdout/`CREATE_NO_WINDOW` не стартует сервис.
- `/tunnelservice` вручную не запускается (нужен SCM) — тоннель поднимает только сервис.
- У AmneziaWG **нет Clash API** → статистики скорости/трафика нет (в UI помечено «статистика недоступна»); при желании — опрос `awg.exe show`.
- **Production-сборка (решено):** `wintun.dll` и `geoip-ru.srs` бандлятся через `bundle.resources` с target `""` → кладутся **прямо рядом с exe** (проверено извлечением MSI: `Program Files\UniGate\` содержит `unigate.exe`+`sing-box.exe`+`amneziawg.exe`+`wintun.dll`+`geoip-ru.srs`). Резолверы `awg_exe`/`binaries_file` находят их через `current_exe().parent()`. Сборка: `npm run tauri build` → MSI + NSIS в `src-tauri/target/release/bundle/`.

**Структура AmneziaWG-контейнера `amnezia-awg2` (декодировано из реального `vpn://`, protocol_version 2 = AmneziaWG 1.5):**
- Поле `awg.config` — **готовый `.conf`** в формате AmneziaWG (то, что ест `amneziawg-go`/awg-tools):
  ```
  [Interface] Address=10.8.1.7/32, PrivateKey, DNS=$PRIMARY_DNS,$SECONDARY_DNS,
              Jc, Jmin, Jmax, S1, S2, S3, S4, H1..H4, I1 (hex-blob), I2..I5
  [Peer]      PublicKey, PresharedKey, AllowedIPs=0.0.0.0/0,::/0,
              Endpoint=<server-ip>:34196, PersistentKeepalive=25
  ```
  Плюс `mtu` (1376), `dns1`/`dns2` на верхнем уровне (подставить в `$PRIMARY_DNS`/`$SECONDARY_DNS`).
- Параметры обфускации: Jc=5, Jmin=10, Jmax=50, S1=95, S2=88, S3=19, S4=17, H1–H4 (вида "39764355-903914978"), I1 = `<b 0x...>` (фейковый DNS-ответ для маскировки).
- **План движка (7c-2):** встроить движок AmneziaWG. Кандидаты: `amneziawg-windows` (форк wireguard-windows — сервис `/installtunnelservice <conf>`, делает TUN+роуты+DNS сам) ИЛИ `amneziawg-go` + ручной UAPI/роутинг. Нужны: TUN+admin (есть из 7a), bundling бинаря, lifecycle через сервис/sidecar. Импорт awg-контейнера → берём `awg.config`, подставляем DNS → профиль AmneziaWG.

### Phase 8 — Расширение протоколов 🔓 ✅ ГОТОВО (AmneziaWG → перенесён в Phase 7c)
- [x] Прокси-протоколы: Shadowsocks, Trojan, VLESS (вкл. Reality), VMess, TUIC — модели, генератор конфига (общие TlsOpts/Transport), парсеры ссылок `ss://`/`trojan://`/`vless://`/`vmess://`/`tuic://`
- [x] Проверено: конфиги валидны (`sing-box check`), парсеры покрыты юнит-тестами (`cargo test`, 7 шт.)
- [x] Эти протоколы добавляются **импортом** (ссылка/JSON/подписка); ручная форма — для SOCKS/HTTP/Hysteria2, у остальных «Изменить» скрыт
- **AmneziaWG вынесен в Phase 7c** — sing-box его НЕ поддерживает (см. находки ниже), нужен отдельный TUN-движок.

### Phase 9 — Полировка 🎨 ✅ ГОТОВО (кроме отложенного)
- [x] **Редизайн**: дизайн-система (CSS-переменные), боковая навигация с вкладками, тёмная/светлая тема (реально применяется, `system` следит за ОС) — [App.tsx](src/App.tsx)/[App.css](src/App.css)
- [x] **System tray** + меню (Показать/Скрыть/Выход) + клик по иконке; **сворачивание в трей** при закрытии окна (`minimizeToTray`) — VPN живёт в фоне — [lib.rs](src-tauri/src/lib.rs)
- [x] **Автозапуск** при старте Windows (tauri-plugin-autostart) + **автоподключение** к активному профилю
- [x] **Автозапуск стартует в трее** (июль 2026, ⏳ ждёт проверки на Windows): автозапуск регистрируется с аргументом `--autostart`; окно создаётся скрытым (`visible:false` в [tauri.conf.json](src-tauri/tauri.conf.json)) и показывается в setup, только если запуск НЕ автостартовый ([lib.rs](src-tauri/src/lib.rs) `launched_via_autostart`). Связка с adminLaunch: задача Планировщика запускает exe без аргументов, поэтому редиректящий процесс оставляет файл-маркер `autostart-redirect.flag` (одноразовый, TTL 120 с) — elevated-инстанс читает его и остаётся в трее ([elevation.rs](src-tauri/src/elevation.rs) `admin_launch_startup`). Старые записи автозапуска без аргумента самолечатся на старте (`refresh_autostart` — enable() поверх включённого). Бонус: исчез флеш окна у редиректящего процесса.
- [x] **Production-сборка** (MSI + NSIS), бандлинг wintun/geoip рядом с exe — проверено на установленном приложении (все режимы)
- [x] Скролл длинных списков (профили/подписки/приложения)
- [x] **Локализация RU/EN:** общий `src/lib/translations.json` + `useI18n()` для desktop и Android React UI; `settings.language` переключает язык сразу и сохраняется. Единицы трафика и даты учитывают язык. Меню трея обновляется из Rust, Android уведомления/виджет/плитка используют локализованные ресурсы. Технические ошибки Rust сохраняются в консоли, а в английском UI показывается понятное краткое сообщение.
- [ ] **Отложено (по решению пользователя):** автообновление ядра sing-box.
- [x] **Обновления приложения:** sidebar проверяет последний GitHub Release. Windows скачивает и запускает подписанный Tauri updater-пакет; macOS и Android открывают страницу релиза (на macOS автоматическая замена отключена до Developer ID/notarization). CI подписывает Windows NSIS отдельным updater-ключом и публикует `latest.json`.

### Phase 10 — macOS, затем Linux 🍎🐧 🚧 В РАБОТЕ (на реальном Mac, Apple Silicon)
**Workflow (проверено):** на Mac → поставить Rust (`rustup`)/Node/Xcode CLI → `npm install` → `bash scripts/fetch-singbox.sh` (тянет sing-box+geoip под macOS) → `npm run tauri dev`. Кросс-компиляции с Windows нет — собираем на реальном Mac. Окружение подтверждено: Rust 1.96.1 `aarch64-apple-darwin`, sing-box 1.13.14 darwin-arm64.

**Задел уже сделан (с Windows, чтобы mac-сборка не падала):**
- [x] `amneziawg`/`wintun` вынесены в [tauri.windows.conf.json](src-tauri/tauri.windows.conf.json) (Windows-only externalBin/resources); база — только `sing-box`+`geoip-ru.srs` (кроссплатформенно). На маке базовый конфиг собирается (`cargo check`/`build` ок).
- [x] Платформенные модули под `#[cfg(...)]`: [sysproxy.rs](src-tauri/src/sysproxy.rs), [elevation.rs](src-tauri/src/elevation.rs).
- [x] [scripts/fetch-singbox.sh](scripts/fetch-singbox.sh) — sing-box+geoip для macOS/Linux.

**Модель прав на macOS (важно):** на современных macOS **и proxy, и TUN требуют root** — `networksetup -set*proxy` возвращает exit 14 «Command requires admin privileges», а TUN и подавно (utun+маршруты). Принцип «proxy без прав» на новых macOS недостижим. Рабочая модель — **как на Windows: запускать приложение с правами администратора** (в dev — `sudo npm run tauri dev`). Тогда `is_elevated()`=true → и `networksetup` (proxy), и прямой запуск sing-box (TUN) проходят. **Проверено пользователем: proxy-режим работает (egress через профиль).**

**⚠️ macOS TCC — критичная находка (подтверждено логом):** папки `~/Desktop`/`~/Documents`/`~/Downloads` закрыты TCC. Процесс sing-box (даже от root, запущенный приложением — другая цепочка ответственности TCC) **не может читать оттуда data-файлы**: `open .../binaries/geoip-ru.srs: operation not permitted` → ядро падает `FATAL initialize router` → TUN не поднимается. Проект лежал на Рабочем столе → RU-обход (`bypass_ru`, грузит `geoip-ru.srs`) ронял TUN. **Фикс:** общий `prepare_geoip()` для всех desktop-ОС держит проверенную копию geoip в app config dir (`~/Library/Application Support/com.unigate.app/` — под TCC НЕ попадает) и подставляет этот путь в конфиг ([connection.rs](src-tauri/src/connection.rs)). `running-config.json`/`sing-box.log` изначально там же — читаются/пишутся нормально.

**Сделано на маке (компилируется; ✅ ГОТОВО помечаем после проверки пользователем):**
- [x] **AmneziaWG устойчивость сети (1.1.2):** при отсутствии системного IPv6-маршрута из рабочей копии профиля убираются IPv6 `AllowedIPs`. Системный DNS-этап `awg-quick` выполняется best-effort: ошибки/пустые ответы `networksetup` для отдельных сервисов (включая USB Ethernet) больше не откатывают уже поднятый `utun` и IPv4-маршруты. Сохранённый профиль не меняется.
- [x] **Системный прокси** через `networksetup` — [sysproxy.rs](src-tauri/src/sysproxy.rs): web/secure/socks на 127.0.0.1:2080 на все ВКЛючённые физические сервисы (en0/en9/…), отключённые (`*`)/VPN-псевдосервисы (пустой `Device`) пропускаем; снятие — на всех, `is_enabled_for` для реконсиляции. **Требует root** (запускать приложение от админа). ✅ проверено пользователем.
- [x] **`elevation::is_elevated`** для Unix (`geteuid()==0`, крейт `libc`).
- [x] **TUN-режим** — [connection.rs](src-tauri/src/connection.rs): если приложение УЖЕ root (`is_elevated`) — sing-box запускаем обычным дочерним sidecar-процессом (наследует root, есть отслеживание падений), как на Windows. Если НЕ root — фолбэк `connect_tun_macos`: sing-box от root через `osascript ... with administrator privileges` + lifecycle через сигнальный файл `tun-run.lock` (root-watcher снимает туннель при удалении файла, без повторного пароля). ⏳ ждёт ретеста после фикса geoip/TCC.
- [x] **Кроссплатформенный UI**: выбор `.app` вместо `.exe` в split ([RoutingPanel.tsx](src/features/routing/RoutingPanel.tsx), из бандла `Foo.app` берём имя процесса `Foo`); текст про TUN на маке ([SettingsPanel.tsx](src/features/settings/SettingsPanel.tsx)); определение ОС — [platform.ts](src/lib/platform.ts).

**⚠️ TUN DNS-дедлок при бутстрапе (подтверждено логом, исправлено):** после фикса TCC TUN поднимался, но валился на резолве домена сервера: `open connection ... hysteria2[proxy]: lookup *.ru: context deadline exceeded` + `resolve error: lookup ... on 127.0.0.53:53: no such host`. Причина: DNS-сервер `local` был типа `{type:local}` (системный резолвер). При активном СТОРОННЕМ VPN (Happ/AmneziaWG) системный резолвер = локальный стаб `127.0.0.53`, который не отвечает, когда наш TUN перехватил трафик → домен сервера не резолвится → туннель не встаёт → всё виснет. Первая попытка фикса — `8.8.8.8` через `detour:"direct"` — тоже падала: sing-box отвергает detour на «пустой» direct-outbound (`detour to an empty direct outbound makes no sense`). **Рабочий фикс** ([config.rs](src-tauri/src/config.rs) `generate_tun`): `local` DNS = `{type:"udp", server:"77.88.8.8"}` **БЕЗ detour** — DNS-серверы без detour ходят через default-dialer, который при `auto_detect_interface` привязан к физическому интерфейсу и минует tun (штатный бутстрап-механизм); `default_domain_resolver` резолвит домен сервера через него ДО подъёма туннеля. Upstream — Яндекс.DNS `77.88.8.8` (доступен из RU напрямую). Плюс DNS-rule: `.ru/.рф/.su` → `local` при `bypass_ru` (IP совпадает с direct-маршрутом, geoip-ru срабатывает корректно). **Windows НЕ трогаем:** там `local` остаётся `{type:local}` и DNS-правила для RU нет (проверенный рабочий конфиг) — новый бутстрап под `#[cfg(not(target_os="windows"))]`, Windows-ветка байт-в-байт прежняя. **При тесте TUN на маке выключать сторонние VPN** — они держат свой DNS-стаб и дерутся за маршрут по умолчанию.

**Диагностика падений ядра (добавлено):** `sing-box.log` обнуляется перед каждым запуском; при падении ядра хвост лога (последние 5 строк) попадает в сообщение об ошибке в UI ([connection.rs](src-tauri/src/connection.rs) `log_tail`). macOS non-root TUN-путь (`connect_tun_macos`) больше не рапортует «Connected» по факту получения PID: через 1.5 с проверяем, что root-процесс жив (`kill -0`, EPERM = жив), иначе — Error с хвостом лога; дальше фоновый watcher поллит PID раз в 2 с и переводит в Error при неожиданной смерти (у root-процесса нет CommandChild-событий).

**⚠️ Split по приложениям на macOS (найдено при ретесте):** одного `process_name` мало — у Chromium/Electron-приложений сеть живёт в хелперах («Google Chrome Helper»), а исполняемый файл бандла может называться иначе, чем сам бандл (Visual Studio Code.app → `Electron`), поэтому правило по имени бандла не совпадало. **Фикс** ([config.rs](src-tauri/src/config.rs) `per_app_rules`): на macOS к `process_name` добавляется правило `process_path_regex` на `/<Name>.app/` — путь покрывает все процессы внутри бандла независимо от каталога установки (правила объединяются по ИЛИ). Windows-ветка не изменилась (точное `process_name` c `.exe`). **Известное ограничение:** Safari и часть системных приложений ходят в сеть через внебандловые хелперы (`com.apple.WebKit.Networking` в /System/Library) — их split по приложению не поймает, это ограничение подхода как такового.

**⚠️ «Иногда не открываются сайты» на macOS — исправлено (июль 2026, ✅ подтверждено пользователем: TUN + RU-обход работают; ветка «IPv6-сеть» (раздача с iPhone) пока не проверялась):** три независимые причины, все чинятся только в macOS/прочих ветках (Windows-ветка генератора байт-в-байт прежняя):
1. **DNS через туннель был UDP:53** (`remote` 8.8.8.8 udp, detour proxy) — самый хрупкий путь: у TCP-протоколов (VLESS/Trojan) это UDP-over-TCP, часто теряется/таймаутит → «домен не резолвится». Теперь `remote` = **DoH** (`type:"https"`, 8.8.8.8, detour proxy) — обычный TLS через туннель, работает поверх любого протокола.
2. **IPv6 уходил мимо туннеля**: tun имел только IPv4-адрес → auto_route перехватывал только IPv4-маршрут. Браузеры со своим DoH (secure DNS) получают AAAA мимо нашего hijack-dns и ходят по IPv6 напрямую → в IPv6-сетях (раздача с iPhone и т.п.) заблокированные сайты «иногда не открываются». Теперь tun-адрес + `fdfe:dcba:9876::1/126`, **но только при реальном IPv6 у системы** (см. ниже).
   **⚠️ Найдено при ручном тесте:** безусловный перехват IPv6 на **IPv4-only сети** ломает RU-обход — фейковый IPv6-маршрут заставляет приложения выбирать IPv6 (ya.ru имеет AAAA), правило bypass_ru шлёт его в `direct`, а доставить IPv6 некуда → мгновенный разрыв, в браузере `ERR_CONNECTION_CLOSED` именно на RU-сайтах (через туннель IPv6 работал — у VPN-сервера IPv6 есть, поэтому «без RU-обхода всё работает»). **Фикс:** `has_ipv6_route()` в [connection.rs](src-tauri/src/connection.rs) (`route -n get -inet6 default`, смотрим stdout на `interface:` — код возврата всегда 0) → флаг `tun_ipv6` в генератор: IPv6-адрес tun добавляется только при живом IPv6-маршруте. На IPv4-only сети утечка IPv6 и так невозможна.
3. **Бутстрап зависел от захардкоженного 77.88.8.8**: сети с фильтрацией стороннего DNS (отели, мобильные операторы) роняли резолв домена сервера. Теперь домен сервера **предрезолвится в Rust системным резолвером ДО запуска ядра** (`resolve_server_ips` в [connection.rs](src-tauri/src/connection.rs), таймаут 4 с) и попадает в конфиг hosts-DNS-сервером (`type:"hosts"`, тег `bootstrap`) → `default_domain_resolver`. Дедлока со сторонним VPN нет (в момент предрезолва наш tun ещё не поднят). Фолбэк при неудаче предрезолва — прежняя схема 77.88.8.8. Схемы провалидированы `sing-box check` (1.13.14 darwin-arm64).

**Запуск без прав администратора на macOS (сделано, июль 2026):** `sudo npm run tauri dev` больше НЕ нужен:
- **Проверено на живом маке (macOS 26):** `networksetup -set*proxy` у админ-пользователя работает **без root** (exit 0) — «exit 14» из ранних заметок был особенностью другой машины/версии. На случай exit 14 в [sysproxy.rs](src-tauri/src/sysproxy.rs) добавлен фолбэк: весь батч networksetup-команд одним `osascript ... with administrator privileges` (один запрос пароля).
- Proxy-режим теперь ставит и **bypass-домены** (localhost/127.0.0.1/*.local/169.254/16/10/172.16/192.168 — аналог ProxyOverride на Windows), иначе локальные адреса шли через прокси.
- **TUN** — как и было: пароль запрашивается при подключении (osascript), не при запуске приложения.
- **AmneziaWG на macOS больше не требует root-приложения**: `awg-quick up` от root через osascript + сигнальный файл `awg-run.lock` (root-watcher снимает тоннель при его удалении — disconnect/выход без второго пароля), зеркально TUN-механизму (`spawn_awg_quick_root` в [connection.rs](src-tauri/src/connection.rs)). Жёсткое требование `is_elevated` осталось только на Windows.
- **Самолечение App Support после sudo-запусков**: если каталог/файлы принадлежат root (наследие `sudo npm run tauri dev`), обычный запуск не мог сохранять настройки и создавать сигнальные файлы — пользователь был вынужден снова запускать от root. `heal_config_dir_ownership` ([connection.rs](src-tauri/src/connection.rs)) на старте обнаруживает это и чинит владельца одним `chown -R` через osascript.
- Общий helper `elevation::osascript_admin` ([elevation.rs](src-tauri/src/elevation.rs)) — единая точка «выполнить shell от root с нативным диалогом пароля».

**Запуск от администратора без UAC на Windows (реализовано, ⏳ НЕ тестировалось — писалось на маке):** настройка `Settings.admin_launch` + переключатель в UI («Запускаться от администратора без запроса UAC», только Windows). Механика — модуль `admin_task` в [elevation.rs](src-tauri/src/elevation.rs): задача Планировщика `UniGate` с `RunLevel=HighestAvailable`, создаётся из elevated-процесса через `schtasks /Create /XML` (XML в UTF-16LE с BOM; без триггеров; `ExecutionTimeLimit=PT0S` — иначе планировщик убьёт процесс через 72 ч; `MultipleInstancesPolicy=Parallel` — иначе `/Run` откажет). Логика на старте (`admin_launch_startup`, вызывается первым в setup [lib.rs](src-tauri/src/lib.rs)): включено+elevated → пересоздать задачу под текущий exe (самолечение); включено+не elevated+задача есть → `schtasks /Run` и exit(0) — элевация без UAC (работает и для автозапуска: Run-key стартует обычный процесс, тот мгновенно редиректит); выключено+elevated → удалить задачу. Включение из UI: не elevated → один UAC-перезапуск (`relaunch_elevated`), задачу создаст elevated-инстанс на старте. **Проверить на Windows:** создание задачи, редирект, автозапуск, выключение. На **macOS решено НЕ делать** нулевой пароль для TUN: без подписи Apple безопасного способа нет (SMAppService-хелперы только для подписанных приложений; root-демон/NOPASSWD-sudoers, исполняющие пользовательский конфиг = локальная эскалация привилегий). Текущий UX: пароль один раз при подключении.

**⚠️ Установленный .app (из .dmg): «proxy падает, RU-обход пропал» (июль 2026, исправлено — в dev не воспроизводилось):** две независимые причины, найдены по `running-config.json`/логам живого установленного приложения:
1. **RU-обход молча отключался в бандле**: `bundle.resources` на macOS кладёт `geoip-ru.srs` в `Contents/Resources/`, а `binaries_file()` искал только рядом с exe (`Contents/MacOS/`) и в `exe_dir/resources` (виндовая раскладка). Файл не находился → `use_ru=false` → в конфиге НИ geoip-правила, НИ `.ru`-domain_suffix, ни DNS-rule (при `bypassRu:true` в настройках!). **Фикс**: кандидат `exe_dir/../Resources` в `binaries_file` ([connection.rs](src-tauri/src/connection.rs)) + общий `prepare_geoip()` использует проверенный кэш из App Support, а при его отсутствии — bundled-копию вместо тихого отключения. На Windows раскладка прежняя (рядом с exe), не воспроизводилось.
2. **Proxy-режим падал «bind: address already in use» (Clash API 9090)**: отключение macOS TUN асинхронное — GUI удаляет сигнальный файл, root-watcher поллил его раз в 1 с и только потом убивал ядро. Мгновенный reconnect (TUN→disconnect→proxy connect) натыкался на живой старый sing-box, держащий 9090 → новое ядро FATAL (воспроизведено вручную на живом залипшем root-процессе; также залипание случается при обновлении .app — старое root-ядро переживает установку новой версии). **Фиксы**: watcher поллит раз в 0.3 с; `disconnect()` после удаления сигнального файла ЖДЁТ реальной смерти root-PID (до 5 с, poll 100 мс); пре-флайт в `connect()` — перед запуском ядра ждём освобождения 9090 (и 2080 в proxy) до 3 с (`wait_port_free`, bind-проверка), иначе понятная ошибка вместо «код 1»; при падении сайдкара без файлового лога в ошибку UI попадает хвост stderr ядра (FATAL занятого порта печатается до настройки file-лога).

**Осталось на маке:**
- [x] **Ретест TUN** после фиксов TCC+DNS: весь трафик, RU-обход, LAN — работает (подтверждено пользователем).
- [x] **Split по приложениям** после фикса `process_path_regex` — работает (подтверждено пользователем).
- [~] **AmneziaWG под macOS:** legacy `awg-quick` реально подключается (подтверждено пользователем). Основной путь теперь `awg-shim` → локальный SOCKS5 → sing-box, что даёт RU/LAN/per-app split и Clash API статистику. [scripts/fetch-awg-macos.sh](scripts/fetch-awg-macos.sh) собирает shim под текущую Apple-архитектуру; [tauri.macos.conf.json](src-tauri/tauri.macos.conf.json) бандлит его как sidecar. При отсутствии shim сохраняется рабочий fallback на `amneziawg-go v3.1.20260814` + `awg/awg-quick v3.1.20260812`, но без split/статистики. Новая shim-связка ждёт реального теста на Mac. После установки неподписанного `.app` один рекурсивный `xattr -dr com.apple.quarantine /Applications/UniGate.app` охватывает и вложенные движки.
- **Bash на macOS:** системный `/bin/bash` = 3.2, а upstream `awg-quick v1.0.20260223` требует Bash 4 из-за ассоциативных массивов и `$BASHPID`. Во время fetch применяется [awg-quick-bash3.patch](scripts/awg-quick-bash3.patch): DNS-map заменён параллельными индексными массивами, PID берётся через дочерний `sh`, а вызовы `wg` перенаправляются в упакованный `awg`. Патч совместим и с Bash 4/5; Homebrew пользователю не нужен.
- **Пустые AWG 2.0 `I1–I5` на macOS:** Unix-утилита `awg setconf` отвергает явно пустые строки (`Line unrecognized: I2=`), хотя отсутствие параметра имеет то же нулевое значение. Перед записью runtime-конфига `normalize_awg_config_for_macos` удаляет только пустые `I1–I5`; заполненные concealment-пакеты и сохранённый/экспортируемый профиль не меняются. `fetch-awg-macos.sh` включает hash локального bash-патча в stamp и проверяет подмену `wg -> awg`, поэтому старый движок с теми же upstream-тегами больше не переиспользуется.
- **Upstream runtime-path bug на macOS:** тот же `darwin.bash` создавал name/socket в `/var/run/amneziawg`, но проверял timestamp name-файла и удалял интерфейс через устаревший `/var/run/wireguard`. Поэтому свежесозданный `utun` считался невалидным и `up` завершался с кодом 1. Наш patch приводит все три места к `/var/run/amneziawg`. Конфиг перед запуском получает mode `0600`, чтобы `awg-quick` не предупреждал о world-accessible ключе.
- **Пустой DNS-ответ USB-Ethernet на macOS:** некоторые сервисы `networksetup` (проверено по логу с `AX88179B`) успешно возвращают пустую строку для `-getdnsservers`/`-getsearchdomains`. Upstream `[[ -n $response ]] && assignment` при `set -e` из-за этого аварийно завершал `awg-quick up` и trap откатывал уже поднятый `utun`. [awg-quick-bash3.patch](scripts/awg-quick-bash3.patch) теперь сохраняет `Empty` и продолжает запуск. Сообщения `route ... -inet6 ... Network is unreachable` на IPv4-only интерфейсе сами по себе не инициируют откат: macOS `route` в этом случае возвращает успешный status.
- [x] **Сборка `.dmg`** под macOS (CI, [build-installers.yml](.github/workflows/build-installers.yml), Apple Silicon).
- **Подпись/нотаризация — решено НЕ делать** (запарно, Apple Developer $99/год не нужен). `.dmg` неподписанный → Gatekeeper: «ПКМ → Открыть» при первом запуске. Аналогично Windows-инсталлеры без подписи (SmartScreen).
- [ ] **Linux** (TUN обычно проще — CAP_NET_ADMIN/pkexec).
- **Готово когда:** UniGate ставится и работает на macOS (затем Linux).

### Phase 11 — Android APK 🤖 🚧

- Ветка разработки: `codex/android`; Windows/macOS backend остаётся под `#[cfg(desktop)]`.
- Android использует не sidecar-процесс, а `sing-box v1.14.10` как `libbox.aar` внутри нативного Kotlin `VpnService`.
- TUN создаёт `VpnService.Builder`; исходящие сокеты ядра исключаются из петли через `VpnService.protect(fd)`.
- Split по приложениям на Android делается пакетами: `addAllowedApplication` / `addDisallowedApplication`, а не desktop-правилами `process_name`.
- **AmneziaWG 1.5/3.1 в APK:** общий Go-пакет [awg-shim/](awg-shim/) и sing-box libbox собираются одним вызовом gomobile в единый `libbox.aar` ([build-libbox-android.ps1](scripts/build-libbox-android.ps1)). Kotlin `VpnService` запускает shim в том же процессе на `127.0.0.1:2081` до libbox; Rust подменяет AWG outbound на локальный SOCKS5. Поэтому остаются sing-box RU/LAN/per-app split и Clash API статистика. UDP-сокеты AWG исключаются из VPN-петли через общий gomobile-интерфейс → `VpnService.protect(fd)`. Конфиг AWG сохраняется вместе с быстрым подключением, поэтому sticky/Always-on, плитка и виджеты умеют восстановить AWG-сеанс. Поля AWG 3.1 обрабатывает закреплённый `amneziawg-go/v3 v3.1.20260814`.
- Сейчас собирается ARM64 debug APK (minSdk 24). Полный VPN-сеанс и смена внешнего IP подтверждены на физическом Android-устройстве.
- Инструменты: `scripts/setup-android.ps1`; совместная сборка libbox + AWG 3.1 shim: `scripts/build-libbox-android.ps1`; APK без Windows Developer Mode: `scripts/build-android.ps1`.
- `libbox.aar`, JNI `.so` и Gradle build outputs в git не хранятся. sing-box и awg-shim обязаны находиться в одном gomobile AAR и одном Go-runtime: два отдельных AAR делят Java-класс `go.Seq`, но имеют несовместимые native runtime и приводят к `NoClassDefFoundError`/ошибке инициализации Awgshim на устройстве.
- Лицензирование: Android APK линкует GPLv3 sing-box/libbox, поэтому распространение APK требует соблюдения GPLv3 для соответствующей сборки.
- Android UI живёт отдельно в `src/mobile/` и включается только по Android user-agent; desktop-компоненты и стили не переиспользуются как layout.
- **Исправление ложного Connected/петли трафика (июль 2026):** Kotlin-плагин ждёт до 30 секунд фактического завершения `CommandServer.startOrReloadService`/`openTun`, и только затем отвечает Rust `started=true`. Ошибка старта возвращается в UI. Default-interface monitor выбирает только физическую сеть с `NET_CAPABILITY_NOT_VPN` (`registerBestMatchingNetworkCallback`/`requestNetwork`), иначе после создания VPN callback мог выбрать сам TUN как внешний интерфейс и зациклить исходящие соединения. Добавлены `ACCESS_NETWORK_STATE` + `CHANGE_NETWORK_STATE`; Android запускает Clash API polling после подтверждённого подключения.
- `scripts/build-android.ps1` перед сборкой синхронизирует launcher-ресурсы из `src-tauri/icons/android`, чтобы APK использовал ту же иконку UniGate, что desktop-сборки, а не стандартный логотип Tauri.
- **RU/LAN split на Android (июль 2026):** `geoip-ru.srs` копируется build-скриптом в APK assets, Kotlin-плагин при подключении переносит его в `filesDir` и передаёт Rust реальный путь для генератора sing-box. Раньше Android всегда вызывал генератор с `geoip_ru=None`, поэтому `bypassRu` молча не создавал никаких правил. Для LAN Android дополнительно исключает `100.64.0.0/10` и `169.254.0.0/16`.
- **Выбор приложений на Android:** ручной ввод package ID удалён. Kotlin-плагин возвращает запускаемые приложения из PackageManager (имя, package ID, PNG-иконка); мобильный bottom sheet показывает поиск и множественный выбор. Видимость launcher-приложений объявлена узким `<queries>` для `MAIN/LAUNCHER`, без `QUERY_ALL_PACKAGES`. Сам split по-прежнему применяется нативно через `VpnService.Builder`.
- **Производительность app picker (июль 2026):** список больше не загружается при простом переключении `appMode` — только при явном открытии picker. PackageManager/рендер PNG-иконок выполняются в фоновом Kotlin-потоке и кэшируются на время жизни приложения; WebView одновременно отображает не более 50 строк (остальные доступны через поиск). Это устраняет зависание UI на устройствах с большим числом приложений.
- **Android system surfaces (июль 2026):** общий `VpnQuickControl` сохраняет последний реально запускавшийся конфиг в private SharedPreferences и управляет тремя состояниями `OFF / CONNECTING / ON`. На нём работают: статические launcher shortcuts «Подключить/Отключить»; нативный домашний виджет 1×1 (тёмный+белый / тёмно-зелёный waiting / зелёный+чёрный); `TileService` в Quick Settings. В мобильных настройках есть системные запросы Android 13+ на добавление плитки и launcher API на закрепление виджета (с ручным fallback для HyperOS). Внешние переключения синхронизируются с React/Rust при возврате приложения на экран; зелёное состояние выставляется только после успешного старта libbox.
- В меню Android зарегистрированы два отдельных widget provider: `UniGate Compact 1×1` (только кнопка, без подписи; `minWidth/minHeight=40dp`, target cell 1×1 для HyperOS) и исходный `UniGate 2×2` с подписью. Кнопка добавления в настройках запрашивает закрепление компактного варианта; большой остаётся доступен через системное меню виджетов. Оба обновляются из одного native-state.
- **Release pipeline Android:** tag-workflow `.github/workflows/build-installers.yml` собирает отдельный ARM64 debug/self-signed APK на Windows runner и публикует файл `UniGate_<version>_android_arm64.apk` рядом с MSI/NSIS/DMG. Ключ берётся только из обязательного GitHub Secret `ANDROID_DEBUG_KEYSTORE_BASE64`, затем подпись готового APK и публичный SHA-256 сертификата сверяются через `apksigner`; без Secret или при подмене ключа сборка падает. Постоянная цепочка начинается с 1.1.0. Прежний Actions cache был изолирован по тегам и молча создавал разные ключи, из-за чего Android требовал удалить старую версию. Доверенной publisher/Play-подписи нет, поэтому Android/Play Protect/HyperOS предупреждает об установке из неизвестного источника. `RELEASE_NOTES.md` используется как оформленное описание релиза.
- **Восстановление после блокировки/Doze (август 2026):** `VpnService` остаётся sticky, но при системном рестарте с `intent=null` восстанавливает последний сохранённый конфиг только если VPN не отключали вручную либо включён системный Always-on. Отдельный persistent-флаг `should_reconnect` защищает от самопроизвольного запуска после Disconnect. Native status теперь берётся из живого состояния сервиса, а не только из сохранённого `ON`. Default-network monitor использует упорядоченный `onLinkPropertiesChanged` и переданный `LinkProperties` вместо гонки `getLinkProperties()` из `onAvailable`; текущая физическая сеть также передаётся Android через `setUnderlyingNetworks`, поэтому libbox получает корректный интерфейс после Wi-Fi/LTE handoff и пробуждения.

### Phase 12 — Xray-движок: XHTTP / NaiveProxy / XDRIVE 🛰️ (декабрь 2026)

sing-box не покрывает транспорты Xray-core, поэтому рядом с ним появился **второй sidecar — Xray-core 26.11.9** (`xray_exe()` в [connection.rs](src-tauri/src/connection.rs), бинарник `binaries/xray-<target-triple>.exe`, в git не коммитится). Архитектура та же, что у AmneziaWG-шима: Xray поднимает локальный SOCKS5, sing-box остаётся мозгом маршрутизации (split + Clash-статистика). NaiveProxy при этом идёт нативным outbound sing-box ([config.rs](src-tauri/src/config.rs)), без Xray.

- **XHTTP** (`Outbound::Xhttp`, `uses_xhttp()`): VLESS+TLS+XHTTP без VLESS Encryption/flow. Генераторы `xray_xhttp` (proxy) / `xray_xhttp_tun_shim` (TUN). В TUN имеет собственный сервер → IP endpoint исключается из маршрутов (в отличие от XDRIVE). Android: `XRAY_SHIM_PORT=2082`. **UDP включён (XUDP, декабрь 2026):** SOCKS inbound Xray в proxy и TUN-шиме слушает `udp: true`; VLESS-исходящий Xray сам упаковывает UDP в XUDP (cone по умолчанию), поэтому `mux.cool` с XHTTP не включаем. `force_tcp_proxy` применяется только к XDRIVE (десктоп и Android). Сервер Xray (reverse-портал) принимает XUDP без доп. настроек — проверено DNS/QUIC через `tblp.ru:47831`.
- **XDRIVE** (`Outbound::Xdrive { service, remote_folder, secrets: Vec<String>, uuid, encryption }`, `uses_xdrive()`): транспорт Xray `network:"xdrive"` поверх **Google Drive API** — облачное хранилище с ДИНАМИЧЕСКИМИ IP Google, **своего сервера у профиля нет**. Цель — обход ТСПУ IP-бана сожжённого VPS (трафик идёт на легитимные Google-адреса, не на забаненный IP). Требует **VLESS Encryption (mlkem…) + mux.cool**; `address/port` в settings — плейсхолдеры, никогда не дозваниваются.
  - **Создание только импортом** (ручной формы нет): полный Xray client JSON + share-ссылка `xdrive://base64url-no-pad(JSON {v,ps,service,folder,secrets,id,enc})`. Экспорт: `to_json` = полный Xray-конфиг, «Поделиться» = `xdrive://`-ссылка. Импорт отвергает пустой/`"none"` encryption (Xray 26.11.9 не стартует XDRIVE без него); mlkem-payload криптографически не валидируем.
  - **Анти-петля TUN (desktop):** у XDRIVE нет своего сервера → IP endpoint исключить нельзя. Вместо этого в `route.rules` sing-box вставляется `process_name=<имя xray exe>→direct` (index 2, после sniff/hijack-dns) + `dns.rules[].process_name→local` (prepend), а proxy-outbound получает `force_tcp_proxy` (`network:tcp` — шим TCP-only, UDP не поддерживает). См. `apply_xdrive_direct_rules` ([connection.rs](src-tauri/src/connection.rs)). Bootstrap-резолв IP НЕ делается (Google IP динамические).
  - **Android:** анти-петля через `internet.RegisterDialerController(protectSocket)` → `VpnService.protect(fd)` в [xray-android-bridge/bridge.go](xray-android-bridge/bridge.go) (Go-код не менялся — xdrive уже вкомпилирован через `distro/all`, go.mod = тот же commit 26.11.9). Rust-ветка [android/connection.rs](src-tauri/src/android/connection.rs) использует `XRAY_SHIM_PORT=2082`, БЕЗ резолва IP сервера.
  - **Секреты:** `secrets` (OAuth client_secret/refresh_token) не логируются и не эхо-ятся в error-сообщениях (все строки статические); конфиг передаётся Xray через `-c <файл>` (не inline-args), консольный вывод xray guarded. Share-ссылка/JSON содержат секреты намеренно → во ВСЕХ трёх модалках «Поделиться» (ProfilesPanel, ConnectionPanel, AndroidApp) показывается предупреждение `connection.shareSecretsWarning` (ru+en), гейт строго по xdrive.
  - **Проверено (Windows, декабрь 2026):** proxy ✅ и TUN ✅ вживую на сгенерированных app-конфигах против реального FR `xdrive-gdrive.service` (egress = 48.102.255.20). TUN доказан через Clash API `/connections`: `www.googleapis.com chains=direct rule=process_name=xray.exe` (анти-петля), `chat.tblp.ru chains=direct rule=domain_suffix` (RU-split), non-RU `chains=proxy`. `cargo test --lib` 56 passed, `tsc --noEmit` 0 errors, `xray run -test` + `sing-box check` OK. **Первый CONNECT после холодного старта xdrive-сессии может отвалиться** (рукопожатие) — нужен повтор/пауза ~6 с, как у AmneziaWG-шима.
  - **⏳ Осталось:** Android device-тест (APK из CI на Beeline LTE — остаточный риск: покрывает ли `protectSocket` сокеты xdrive-транспорта), macOS device-тест (компилируется, `cargo check` OK). Ветка `feat/xdrive-integration`.

## Договорённости

- **Язык общения с пользователем:** русский. Код/идентификаторы/коммиты — английский.
- **Безопасность:** никакой телеметрии (принцип проекта). Чувствительные данные профилей (пароли, ключи) хранить аккуратно, не логировать.
- **sing-box как источник истины по протоколам:** перед реализацией генератора конфига сверяться с актуальной схемой sing-box (формат меняется между мажорными версиями — зафиксировать версию).
- **Права:** не требовать admin там, где можно обойтись (proxy mode по умолчанию; TUN — по явному включению).
- **Лицензия:** MIT.

## Команды

```bash
npm install                      # зависимости фронта
pwsh scripts/fetch-singbox.ps1   # Windows: sing-box + wintun + amneziawg + geoip + сборка awg-shim (бинарники в git не хранятся)
bash scripts/fetch-singbox.sh    # macOS/Linux: sing-box + geoip
npm run tauri dev                # запуск в dev-режиме
npm run tauri build              # production-сборка (Windows → MSI + NSIS в src-tauri/target/release/bundle/)
```

## Архитектурные находки и решения

- **sing-box НЕ поддерживает AmneziaWG.** Поля `jc/jmin/jmax/s1/s2/h1..h4` и объект `amnezia` отвергаются (`unknown field`). Обычный WireGuard есть. ⇒ AmneziaWG делаем через отдельный движок **`amneziawg-go`** (Go, MIT — совместимо) в TUN-режиме (Phase 7c). Контейнер `vpn://` Amnezia — это qCompress+base64(JSON), декодировать отдельно.
- **serde + enum-варианты:** на тег-enum'ах (`Outbound`, `Transport`) обязателен `rename_all_fields = "camelCase"`, иначе поля внутри вариантов сериализуются snake_case и рассинхрон с TS-типами. Уже добавлено.
- **TUN-конфиг sing-box 1.14 (рабочая схема, проверена `sing-box check`):** новый формат DNS-серверов (`{type,tag,server}`, не legacy `address`); в `route` обязателен `default_domain_resolver` (иначе deprecation-fatal); `tun` inbound — `address`/`auto_route`/`strict_route`/`stack:"system"` (`strict_route:false` только на Windows при одновременно включённых `bypass_lan` + `vpn_compatibility`); в `route.rules` — `{action:"sniff"}` и `{protocol:"dns",action:"hijack-dns"}`; нужен `direct` outbound. В TUN-режиме системный прокси НЕ ставим.
- **wintun.dll** обязателен для TUN на Windows — кладём рядом с sidecar sing-box, в git не коммитим (как и бинарники).
- **TUN на Windows — рабочие настройки (проверено):** `stack: "gvisor"` по умолчанию (не `system` — тот плохо ловит трафик рядом с Docker/Hyper-V/VirtualBox); DNS — `strategy: "ipv4_only"` + сервер с `detour: "proxy"`. **Конфликт с другими активными TUN-клиентами** (Hiddify и т.п.): их нужно отключать — иначе наш TUN не получает трафик.
- **Стек TUN — настраиваемый (`Settings.tun_stack`, июль 2026, ⏳ ждёт проверки под нагрузкой):** `TunStack` gvisor/system/mixed ([models.rs](src-tauri/src/models.rs)), прокидывается в `inbounds[].stack` ([config.rs](src-tauri/src/config.rs) `generate_tun`), переключатель в UI (только Windows+TUN, [SettingsPanel.tsx](src/features/settings/SettingsPanel.tsx)). Диагноз проблемы «под связкой игра+дискорд+браузер через время отваливается всё»: в TUN **весь** трафик (даже direct-маршрутизируемый — игра) проходит через userspace-стек gvisor; на высоком packet-per-second он захлёбывается (CPU/буферы) → DNS через туннель таймаутит на 20-40 с → «перестаёт открываться вообще всё». `system` = стек ядра, на порядок дешевле, но у пользователя есть VirtualBox → нужен ручной тест (может не поймать трафик). По умолчанию gvisor — поведение остальных не меняется.
- **DNS под нагрузкой (июль 2026):** на Windows `remote` DNS переведён с UDP:53 на **DoH** (`type:"https"`, 8.8.8.8, detour:proxy) — переживает потери пакетов при заторе (UDP молча таймаутил, роняя резолв всех проксируемых приложений). RU-домены (`.ru/.рф/.су`) теперь резолвятся через `local` (мимо туннеля) и на Windows тоже — иначе `.ru`-домен игры (Тарков, `gw-pvp.escapefromtarkov.ru`) резолвился через забитый туннель и висел, хотя маршрут для него direct. macOS так делал и раньше; обе схемы провалидированы `sing-box check`.
- **Апгрейд sing-box 1.13.14 → 1.14.0 (сентябрь 2026):** из нашей схемы затронут ровно один пункт — `dns.independent_cache` объявлен deprecated (удаление в 1.16), кэш и так раздельный по тегу сервера ⇒ поле убрано из [config.rs](src-tauri/src/config.rs) `generate_tun`. Остальные breaking changes 1.14 (`tls.acme` → `certificate_provider`, `store_rdrc` → `store_dns`, legacy address-filter в DNS-правилах, `download_detour` у remote rule-set) нас не касаются — мы их не используем. Все генерируемые схемы (proxy, TUN plain/RU+LAN+per-app, hysteria2/vless-reality/trojan-ws/tuic/ss) перепроверены `sing-box check` на 1.14.0 — чисто, без deprecation-предупреждений. Android-libbox собирается из того же тега; gomobile-CLI поднят до v0.1.13 (как в Makefile релиза) и закреплён stamp-файлом, чтобы апгрейд не собирал AAR старым биндером. **Android:** libbox 1.14 расширил `PlatformInterface` (13 новых методов, `SystemCertificates` убран) и `CommandServerHandler` (`triggerNativeCrash`, `connectSSHAgent`), а `TunOptions.getDNSServerAddress()` теперь отдаёт `StringIterator` вместо одного адреса — [UniGateVpnService.kt](src-tauri/gen/android/app/src/main/java/com/unigate/app/vpn/UniGateVpnService.kt) обновлён: заглушки повторяют семантику `platformInterfaceStub` из libbox, DNS из ядра прокидывается списком. **dns_mode НЕ трогаем:** новая опция tun по умолчанию (`hijack`) на Windows и macOS воспроизводит поведение 1.13 байт-в-байт (проверено по коду sing-tun 0.8.11 vs 0.9.0-beta.4: `luid.SetDNS` на LUID самого tun-адаптера и WFP-фильтр DNS под `strict_route` были и раньше).
- **Апгрейд sing-box 1.14.4 (форк) → 1.14.10 (декабрь 2026):** кастомный форк `TblP/sing-box` с NaiveProxy CONNECT-UDP over HTTP/3 больше не нужен (NaiveProxy не используем) — sidecar'ы и Android-libbox собираются из официального тега `SagerNet/sing-box v1.14.10`, поле `udp_over_http3` удалено из модели/импорта/генератора. Official Windows zip содержит `libcronet.dll` (кладём рядом с exe). В 1.14.5–1.14.10: обновлён NaiveProxy/cronet, удалены CCM/OCM services — наших схем не касается; все генерируемые конфиги перепроверены `sing-box check` 1.14.10.
- **Зависший системный прокси:** при нештатном выходе остаётся `ProxyEnable=1` на мёртвый порт → на старте `reconcile_startup` снимает его.

## Зафиксированные версии

- **sing-box: v1.14.10** (официальный релиз SagerNet, Windows amd64). Скрипт загрузки: [scripts/fetch-singbox.ps1](scripts/fetch-singbox.ps1). Бинарник лежит в `src-tauri/binaries/sing-box-<target-triple>.exe`, **в git не коммитится** (gitignore) — тянется скриптом. При апгрейде версии сверять схему конфига. Кастомный форк `TblP/sing-box` (ветка `unigate/udp-masque`, NaiveProxy CONNECT-UDP over HTTP/3) больше не используется и удалён — NaiveProxy с `udp_over_http3` убран из профиля; берём официальный SagerNet.
- **Xray-core: v26.11.9** (commit `676eaf66f8f0`, go1.27.3) — второй sidecar для транспортов XHTTP/XDRIVE. Бинарник `src-tauri/binaries/xray-<target-triple>.exe` (Windows resolver `xray_exe()` prefers triple-name, затем `xray.exe`; production bundle = `xray.exe` рядом с exe), в git не коммитится. Android: тот же commit вкомпилирован в `xray-android-bridge` (go.mod `v1.260327.1-0.20261109052709-676eaf66f8f0`) → объединённый `libbox.aar`. XDRIVE требует VLESS Encryption + mux.cool; при апгрейде сверять схему `xdriveSettings`.
- **awg-shim** (свой, [awg-shim/](awg-shim/)): Go 1.26 + `amneziawg-go/v3 v3.1.20260814` + gvisor go-ветка. Общая библиотека используется desktop-командой `cmd/awg-shim` и на Android внутри объединённого `libbox.aar`. Windows-сборка: [scripts/build-awg-shim.ps1](scripts/build-awg-shim.ps1) → `binaries/awg-shim-x86_64-pc-windows-msvc.exe`; Android: [scripts/build-libbox-android.ps1](scripts/build-libbox-android.ps1). Портативный Go для desktop-сборки — `%LOCALAPPDATA%\unigate-tools\go`.
- **wintun: v0.14.1** (amd64) — `src-tauri/binaries/wintun.dll`, в git не коммитится.
- **AmneziaWG-движок: amneziawg-windows-client v3.1.0** — `amneziawg.exe` + `awg.exe`, извлекаются из MSI, кладутся в `src-tauri/binaries/`, в git не коммитятся. Версия закреплена stamp-файлом, поэтому fetch-скрипт заменяет старый движок при обновлении. Модель как у WireGuard: `amneziawg.exe /installtunnelservice <.conf>` поднимает тоннель Windows-сервисом (TUN+IP+роуты+DNS+обфускация — всё внутри), `/uninstalltunnelservice <name>` снимает. Нужен админ (есть из 7a).
- Rust: stable-msvc 1.96. Node 22.
- Зависимости Rust: tauri 2, tauri-plugin-shell, serde/serde_json, uuid, url, percent-encoding, base64, reqwest (http-only, default-features=false), tokio (time); Windows: winreg, windows-sys (WinInet).

## Открытые вопросы / TODO решить по ходу

- Стейт-менеджер фронта (кандидат — Zustand) — финализировать на Phase 1.
- UI-кит/стиль (Tailwind + headless? или готовая библиотека) — решить в начале Phase 2.
- Кроссплатформенный fetch-скрипт ядра (macOS/Linux) — на Phase 10.
