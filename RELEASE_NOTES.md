# UniGate 1.2.7 — исправлено переключение Wi-Fi ↔ LTE на Android

## Что исправлено

- **Android, режим VPN**: после смены сети (Wi-Fi → LTE или LTE → Wi-Fi) соединение переставало передавать трафик. Страницы не открывались, DNS не отвечал, хотя в приложении горело «Подключено», а счётчики показывали 0 Б/с. Помогало только полное закрытие приложения.
- Причина: ядро не получало актуальный сетевой интерфейс. Он передавался только по событию `onLinkPropertiesChanged`, а для уже поднятой сети (LTE почти всегда активно ещё до потери Wi-Fi) это событие не приходит. При потере Wi-Fi интерфейс сбрасывался в состояние «сети нет» и сам не восстанавливался — отсюда и «само заработало через пару минут», когда у LTE случайно менялись свойства.
- Теперь интерфейс передаётся ядру сразу при появлении сети и при изменении её возможностей, а при потере текущей сети VPN переключается на другую доступную (например, с Wi-Fi на LTE), вместо сброса в «без сети».
- Переключение проверено в обе стороны, несколько циклов подряд, с паузами: туннель продолжает передавать данные без перезапуска профиля.

Изменение затрагивает только Android-часть приложения. Sidecar sing-box и серверные компоненты не менялись.

## English

### Android network switching fixed

- **Android VPN**: after switching networks (Wi-Fi → LTE or LTE → Wi-Fi) the tunnel stopped passing traffic. Pages did not load and DNS did not resolve while the app still showed "Connected" and the counters stayed at 0 B/s. Only a full app restart helped.
- Root cause: the core never learned the new network interface. It was only reported from `onLinkPropertiesChanged`, which does not fire for an already-connected link (LTE is almost always up before Wi-Fi goes away). When Wi-Fi was lost the interface was cleared to "no network" and never restored — which is why it sometimes recovered by itself minutes later, when LTE link properties happened to change.
- The interface is now reported as soon as the network appears and when its capabilities change, and losing the current network switches the VPN to another available one (Wi-Fi → LTE) instead of clearing it.
- Verified in both directions over several cycles with delays: the tunnel keeps passing traffic without restarting the profile.

This is an Android-only change. The sing-box sidecar and server components are unchanged.
