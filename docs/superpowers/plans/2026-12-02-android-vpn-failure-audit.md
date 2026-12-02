# Android VPN Failure Audit and Fix Plan

> **For agentic workers:** Use `superpowers:subagent-driven-development` for confirmed fixes after the read-only review. Implementation model: `opencode-go/deepseek-v4.1-flash`.

**Goal:** Identify and fix UniGate defects that can leave Android VPN reporting connected while traffic stalls on LTE.

**Scope:** Android UI/IPC, Kotlin `VpnService`, generated Rust config, the shipped libbox revision, and native bridges used by the affected profile. Windows is a separate investigation unless a finding traces to shared code.

**Evidence:** The December 2 journal shows TUN start and immediate generic `dial` errors, including in working sessions. GeoIP rules were present. The short failed sessions ended by user action. A later LTE, Doze, screen-off, and handoff run returned HTTP responses. The original outage has no confirmed root cause.

## Phase 1 — Read-only review

- [ ] Record the APK revision, exact libbox source revision if traceable, and profile transport without credentials. If the build cannot be traced to a specific libbox commit, say so and distinguish observed runtime behavior from source inspection.
- [ ] Review `UniGateVpnService.kt`, `VpnStartPolicy.kt`, `VpnQuickControl.kt`, `VpnPlugin.kt`, `src-tauri/src/android/connection.rs` and UI IPC: startup completion, overlapping commands, teardown, sticky restore, process death, screen state, and consistency of UI and native state.
- [ ] Trace Android network callbacks into libbox: initial selection, Wi-Fi/LTE handoff, same-LTE link refresh, `onLost`, stale callback ordering, missing link properties, invalid interface index, and return values of `setUnderlyingNetworks` and `protect(fd)`. Check whether libbox and the transport actually use the reported interface and how sockets are rebound.
- [ ] Review `src-tauri/src/config.rs` and the affected libbox outbound: server DNS bootstrap, direct DNS versus proxied DoH, IPv4/IPv6, direct versus proxy, transport handshake, UDP/QUIC fallback, and socket reuse after wake. Trace timeout, refused, reset, no-route and address-unavailable errors to their emitting layer. Review AWG/Xray bridge handling only if a shared defect or the affected profile warrants it.
- [ ] Review `VpnDiagnosticEvents.kt` and `VpnDiagnostics.kt` against real engine message formats. Determine which phases and causes are reliably distinguishable, what is silently discarded, and how throttling can mask different errors. Do not equate opening an outbound for a request with reaching the VPN server.
- [ ] Deliver findings per item: severity, file and line, triggering sequence, impact, evidence, and one proposed regression test. Label each confirmed defect, plausible hypothesis, or checked-without-finding. Do not edit product code during this phase.

## Phase 2 — Confirmed fixes only

- [ ] After the socket protection patch, serialize the network monitor's seed, callback, and retry handling per session. Exclude the lost network before selecting a candidate, match the request's capabilities, and prefer the eligible system default over enumeration order. Ignore late events and superseded retries; allow a bounded retry for unready link properties/interface index. Test lost-first/restricted-first lists, seed order, monitor replacement, retry recovery and exhaustion. Clearing `setUnderlyingNetworks(null)` removes the explicit no-network pin; it cannot restore connectivity when all physical networks are unavailable. `requestNetwork(request, callback, handler)` is API **26**, so API 24–25 must use the existing two-argument overload and post events onto the monitor handler before processing them.
- [ ] Turn accepted findings into small implementation briefs and delegate to DeepSeek V4.1 Flash via OpenCode Go. Reproduce each confirmed condition with a failing test, apply the smallest fix, then rerun the test. Keep hypotheses out of behavior changes.
- [ ] If the old outage remains ambiguous, propose a separate journal change with safe fixed fields for phase, route, transport and cause, using `unknown` when the source cannot prove a field. No destinations, credentials or raw messages.
- [ ] Independently review the diff and run Android unit tests, Android ARM64 build, and relevant Rust tests. Verify fresh LTE connect, background and screen-off/wake, Wi-Fi ↔ LTE, manual reconnect and comparison of direct vs proxied traffic. Check that the tested request actually uses the intended path. Record non-reproducible cases honestly.
