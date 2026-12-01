# Android VPN Diagnostics Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Keep a local Android VPN event history that can explain a traffic outage after locking the phone on LTE.

**Architecture:** Kotlin owns a private, bounded journal and records events in the native VPN process. The existing Android plugin and Rust IPC expose a read-only snapshot for manual export in mobile settings.

**Tech Stack:** Kotlin, Android VpnService, libbox, Tauri 2, React/TypeScript.

**Spec:** [Локальная диагностика Android VPN](../specs/2026-12-01-android-vpn-diagnostics-design.md).

## Global Constraints

- Android only; no kill switch, routing changes or automatic uploads.
- Last 24 hours, maximum 1 MiB, oldest records removed first.
- No destinations, browsing history, credentials, subscription URLs, raw libbox messages or raw configs.

## Review Focus

- Concurrent callbacks must not corrupt records; export must exclude expired entries even when the VPN has been idle.
- Storage failures must not break VPN startup or stop.
- A restored session must report applied RU rules; absent historical request metadata must be represented as unknown.
- Traffic sampling must not mistake a reset or counter failure for a valid delta.
- Diagnostics must distinguish categorised engine failures from unavailable samples without exporting raw strings.

### Task 1: Bounded private journal

**Files:** Add `src-tauri/gen/android/app/src/main/java/com/unigate/app/vpn/VpnDiagnostics.kt`; test in the corresponding Android test source set.

- [ ] Add failing retention tests: a record older than 24 hours is excluded on read; a journal over `1_048_576` UTF-8 bytes discards oldest records; concurrent writes produce complete records; inaccessible storage does not propagate errors.
- [ ] Run the targeted Android unit tests and confirm failure before implementation.
- [ ] Implement `VpnDiagnostics.record(context: Context, event: DiagnosticEvent)` and `VpnDiagnostics.snapshot(context: Context): String`. Serialize allow-listed events under one lock, persist atomically and prune on snapshot and controlled writes.
- [ ] Re-run the targeted tests and confirm all assertions pass.

### Task 2: Native event capture

**Files:** Modify `UniGateVpnService.kt`, `VpnPlugin.kt`, `VpnQuickControl.kt` in the VPN package above; modify `src-tauri/src/android/connection.rs` for startup metadata.

- [ ] Add failing tests for requested RU bypass with unavailable GeoIP and no applied rules; restored legacy config with unknown intent but detected applied rules; DNS and dial errors excluding raw addresses; decreasing or missing traffic counters.
- [ ] Run tests and confirm the expected failures.
- [ ] Record lifecycle and physical-network transport changes in `UniGateVpnService.kt`; report safe error categories through the libbox callback, and sample aggregate traffic while the service runs without adding network probes. Record requested RU bypass, GeoIP availability and applied domain/IP rules separately; preserve request metadata alongside restore config with defaults for old installs.
- [ ] Run tests and compile Kotlin. Check that the normal start and sticky restore paths use the same event shape.

### Task 3: Manual export

**Files:** Modify `VpnPlugin.kt`, `src-tauri/src/android/connection.rs`, `src-tauri/src/lib.rs`, `src/lib/ipc.ts`, `src/lib/translations.json` and the Android settings in `src/mobile/AndroidApp.tsx`.

- [ ] Expose the snapshot through the Android plugin and mobile IPC. Add a localized manual export control using Android's share sheet for a private temporary file, with an empty state and readable share errors.
- [ ] Run `npm run build`, the Android unit tests, and build the APK using `scripts/build-android.ps1`. On-device, connect on LTE, lock/unlock, reconnect, export, and verify that the report contains safe lifecycle and RU fields and never contains a config or subscription URL. Do not claim the original outage is fixed if it does not reproduce.
