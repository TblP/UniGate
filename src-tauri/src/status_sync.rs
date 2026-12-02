//! Reconciliation of the locally cached connection state with the state
//! reported by the native Android VPN service.
//!
//! `get_connection_state` asks the Kotlin `VpnService` for the real state, but
//! that IPC call can fail (service process gone, plugin not registered, timeout).
//! A failed read means the state is *unknown*: it must not be reported as
//! `Connected` or as a confirmed `Disconnected`, and it must not silently win
//! over a start/stop that happened while the read was in flight.
//!
//! All writes go through [`publish`], which validates the expected epoch and
//! applies the new state as one serialized write-and-emit operation. A plain
//! compare-then-write outside that serialization leaves a window where a stale
//! answer overwrites a newer state, or reaches the UI after the newer event.

use crate::models::ConnectionState;
use std::sync::Mutex;

/// Fixed, user-facing text used when the native VPN status cannot be read.
/// Kept short and stable so the UI does not show raw IPC internals.
pub const STATUS_UNAVAILABLE: &str = "Не удалось получить состояние Android VPN";

/// Fixed, user-facing text used when the native stop call failed: the tunnel
/// may still be up, so the app must not claim `Disconnected`.
pub const STOP_UNCONFIRMED: &str = "Не удалось подтвердить отключение Android VPN";

/// Cached connection state, its write counter and the ownership of a transition.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CachedState {
    pub state: ConnectionState,
    /// Bumped on every write; lets a status read detect that a start/stop ran
    /// while it was in flight, even when that operation ended on the same value
    /// (ABA, e.g. connected → disconnected → connected again).
    pub epoch: u64,
    /// `true` only while a local command's start/stop is awaiting the native
    /// result. `Connecting` mirrored from a native answer is *not* pending and
    /// may be resolved by a later `on`/`off`.
    pub pending: bool,
}

/// What `get_connection_state` should do with one native status read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusSync {
    /// State to publish to the UI and keep in managed state.
    pub state: ConnectionState,
    /// `false` when the read is stale and the cached state must be kept as is.
    pub apply: bool,
    /// `true` when traffic statistics polling has to be (re)started.
    pub start_stats: bool,
}

/// State to publish when the native stop call failed. The stop outcome is
/// unknown, so `Disconnected` would be a claim the service never confirmed;
/// the next successful status read reconciles it to the real state.
pub fn stop_failure_state() -> ConnectionState {
    ConnectionState::Error {
        message: STOP_UNCONFIRMED.into(),
    }
}

/// Decides how a native status read affects the cached state.
///
/// `native` is `Some(state)` when the plugin answered (`"on"`, `"off"`,
/// `"connecting"`) and `None` when the status IPC failed. The caller must still
/// pass the epoch of this snapshot to [`publish`], which rejects the write when
/// a newer local state appeared in the meantime.
pub fn reconcile(cached: &CachedState, native: Option<&str>) -> StatusSync {
    let keep = StatusSync {
        state: cached.state.clone(),
        apply: false,
        start_stats: false,
    };

    // A local start/stop is awaiting its native result and publishes the final
    // state itself. A `Connecting` mirrored from a native answer is *not*
    // pending, so a later `on`/`off` resolves it.
    if cached.pending {
        return keep;
    }

    let state = match native {
        Some("on") => ConnectionState::Connected,
        Some("off") => ConnectionState::Disconnected,
        Some("connecting") => ConnectionState::Connecting,
        // No answer, or a state this Rust side does not understand: unknown, and
        // an unknown state must never be reported as a confirmed `Disconnected`.
        None | Some(_) => {
            return StatusSync {
                state: unknown_state(&cached.state),
                apply: true,
                start_stats: false,
            }
        }
    };
    StatusSync {
        start_stats: state == ConnectionState::Connected && cached.state != ConnectionState::Connected,
        state,
        apply: true,
    }
}

/// State to publish when the native state is unknown. Keeps a previous
/// "stop not confirmed" message, which is still the most accurate thing the app
/// knows after a failed stop.
fn unknown_state(current: &ConnectionState) -> ConnectionState {
    match current {
        ConnectionState::Error { message } if message == STOP_UNCONFIRMED => current.clone(),
        _ => ConnectionState::Error {
            message: STATUS_UNAVAILABLE.into(),
        },
    }
}

/// Applies one state write and publishes it as a single serialized operation.
///
/// `expected` is the epoch the caller based its decision on: `Some(epoch)` for a
/// native status answer (rejected when a local command wrote a newer state) and
/// `None` for a local command write.
///
/// `serial` orders all writers, so event order always equals write order. The
/// state lock is only held for the write; `emit` runs after it is released but
/// still under `serial`, because Tauri's `emit` is synchronous and may block
/// until the main thread runs the script (`eval`) — holding the cache lock
/// across it would stall every reader of the state.
pub fn publish<F>(
    serial: &Mutex<()>,
    state: &Mutex<CachedState>,
    expected: Option<u64>,
    next: ConnectionState,
    emit: F,
) -> bool
where
    F: FnOnce(&ConnectionState),
{
    let Ok(_serial) = serial.lock() else {
        return false;
    };
    let applied = match state.lock() {
        Ok(mut cached) => write(&mut cached, expected, next.clone()),
        Err(_) => false,
    };
    if applied {
        emit(&next);
    }
    applied
}

/// Validates the epoch and applies the write under the caller's state lock.
fn write(cached: &mut CachedState, expected: Option<u64>, next: ConnectionState) -> bool {
    match expected {
        Some(epoch) => {
            if cached.epoch != epoch {
                return false;
            }
            // A native answer never owns a transition.
            cached.pending = false;
        }
        None => {
            cached.pending = is_transition(&next);
        }
    }
    cached.epoch = cached.epoch.wrapping_add(1);
    cached.state = next;
    true
}

fn is_transition(state: &ConnectionState) -> bool {
    matches!(state, ConnectionState::Connecting | ConnectionState::Disconnecting)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mirrors the Android managed state: a writer-serialization lock, the cache
    /// and the emitted event log.
    struct Slot {
        serial: Mutex<()>,
        state: Mutex<CachedState>,
        emitted: Mutex<Vec<ConnectionState>>,
    }

    impl Slot {
        fn new(cached: CachedState) -> Self {
            Self {
                serial: Mutex::new(()),
                state: Mutex::new(cached),
                emitted: Mutex::new(Vec::new()),
            }
        }

        fn publish(&self, expected: Option<u64>, next: ConnectionState) -> bool {
            super::publish(&self.serial, &self.state, expected, next, |state| {
                self.emitted
                    .lock()
                    .expect("emitted log")
                    .push(state.clone());
            })
        }

        fn snapshot(&self) -> CachedState {
            self.state.lock().expect("cache").clone()
        }

        fn emitted(&self) -> Vec<ConnectionState> {
            self.emitted.lock().expect("emitted log").clone()
        }
    }

    fn cached(state: ConnectionState, epoch: u64) -> CachedState {
        CachedState {
            state,
            epoch,
            pending: false,
        }
    }

    fn local(state: ConnectionState, epoch: u64) -> CachedState {
        CachedState {
            state,
            epoch,
            pending: true,
        }
    }

    fn steady(state: ConnectionState) -> CachedState {
        cached(state, 1)
    }

    fn error() -> ConnectionState {
        ConnectionState::Error {
            message: "boom".into(),
        }
    }

    fn unavailable() -> ConnectionState {
        ConnectionState::Error {
            message: STATUS_UNAVAILABLE.into(),
        }
    }

    fn stop_unconfirmed() -> ConnectionState {
        ConnectionState::Error {
            message: STOP_UNCONFIRMED.into(),
        }
    }

    #[test]
    fn unavailable_status_while_connected_is_not_reported_as_connected() {
        let sync = reconcile(&steady(ConnectionState::Connected), None);
        assert_eq!(sync.state, unavailable());
        assert!(sync.apply);
        assert!(!sync.start_stats, "no stats polling while status is unknown");
    }

    #[test]
    fn unavailable_status_while_disconnected_is_not_reported_as_disconnected() {
        let sync = reconcile(&steady(ConnectionState::Disconnected), None);
        assert_eq!(sync.state, unavailable());
        assert!(sync.apply);
        assert!(!sync.start_stats);
    }

    #[test]
    fn unavailable_status_while_local_start_is_pending_keeps_the_transition() {
        let sync = reconcile(&local(ConnectionState::Connecting, 1), None);
        assert!(!sync.apply);
        assert_eq!(sync.state, ConnectionState::Connecting);
        assert!(!sync.start_stats);
    }

    #[test]
    fn native_on_keeps_connected_without_restarting_stats() {
        let sync = reconcile(&steady(ConnectionState::Connected), Some("on"));
        assert_eq!(sync.state, ConnectionState::Connected);
        assert!(sync.apply);
        assert!(!sync.start_stats);
    }

    #[test]
    fn native_on_after_disconnected_starts_stats() {
        let sync = reconcile(&steady(ConnectionState::Disconnected), Some("on"));
        assert_eq!(sync.state, ConnectionState::Connected);
        assert!(sync.apply);
        assert!(sync.start_stats);
    }

    #[test]
    fn native_on_after_status_error_recovers_and_starts_stats() {
        let sync = reconcile(&steady(unavailable()), Some("on"));
        assert_eq!(sync.state, ConnectionState::Connected);
        assert!(sync.apply);
        assert!(sync.start_stats);
    }

    #[test]
    fn native_off_from_connected_confirms_disconnected() {
        let sync = reconcile(&steady(ConnectionState::Connected), Some("off"));
        assert_eq!(sync.state, ConnectionState::Disconnected);
        assert!(sync.apply);
        assert!(!sync.start_stats);
    }

    #[test]
    fn native_connecting_is_mirrored_without_claiming_local_ownership() {
        let slot = Slot::new(steady(ConnectionState::Disconnected));
        let sync = reconcile(&slot.snapshot(), Some("connecting"));
        assert_eq!(sync.state, ConnectionState::Connecting);
        assert!(sync.apply);
        assert!(!sync.start_stats);

        let epoch = slot.snapshot().epoch;
        assert!(slot.publish(Some(epoch), sync.state));
        assert_eq!(slot.snapshot().state, ConnectionState::Connecting);
        assert!(
            !slot.snapshot().pending,
            "a native-mirrored Connecting must stay resolvable by a later answer"
        );
    }

    #[test]
    fn mirrored_connecting_is_resolved_by_a_later_on() {
        // Native answered "connecting" earlier; the tunnel then finished.
        let sync = reconcile(&cached(ConnectionState::Connecting, 3), Some("on"));
        assert!(sync.apply, "a native-mirrored Connecting must not stick");
        assert_eq!(sync.state, ConnectionState::Connected);
        assert!(sync.start_stats);
    }

    #[test]
    fn mirrored_connecting_is_resolved_by_a_later_off() {
        let sync = reconcile(&cached(ConnectionState::Connecting, 3), Some("off"));
        assert!(sync.apply);
        assert_eq!(sync.state, ConnectionState::Disconnected);
    }

    #[test]
    fn local_start_still_wins_over_native_answers() {
        let sync = reconcile(&local(ConnectionState::Connecting, 4), Some("off"));
        assert!(!sync.apply);
        assert_eq!(sync.state, ConnectionState::Connecting);
        assert!(!sync.start_stats);
    }

    #[test]
    fn local_stop_still_wins_over_native_answers() {
        let sync = reconcile(&local(ConnectionState::Disconnecting, 4), Some("on"));
        assert!(!sync.apply);
        assert_eq!(sync.state, ConnectionState::Disconnecting);
        assert!(!sync.start_stats);
    }

    #[test]
    fn unknown_native_string_is_not_a_confirmed_disconnected() {
        let sync = reconcile(&steady(ConnectionState::Connected), Some("paused"));
        assert_ne!(sync.state, ConnectionState::Disconnected);
        assert_eq!(sync.state, unavailable());
        assert!(sync.apply);
        assert!(!sync.start_stats);
    }

    #[test]
    fn stop_failure_never_claims_disconnected() {
        let state = stop_failure_state();
        assert_ne!(state, ConnectionState::Disconnected);
        assert_ne!(state, ConnectionState::Disconnecting);
        assert_eq!(state, stop_unconfirmed());
    }

    #[test]
    fn stop_unconfirmed_survives_an_unavailable_status_read() {
        let sync = reconcile(&steady(stop_unconfirmed()), None);
        assert_eq!(sync.state, stop_unconfirmed());
        assert!(sync.apply);
        assert!(!sync.start_stats);
    }

    #[test]
    fn native_status_reconciles_after_stop_failure() {
        let failed = steady(stop_failure_state());
        let still_on = reconcile(&failed, Some("on"));
        assert_eq!(still_on.state, ConnectionState::Connected);
        assert!(still_on.start_stats);

        let now_off = reconcile(&failed, Some("off"));
        assert_eq!(now_off.state, ConnectionState::Disconnected);
        assert!(now_off.apply);
    }

    #[test]
    fn stale_native_answer_is_rejected_when_a_local_write_won() {
        let slot = Slot::new(cached(ConnectionState::Disconnected, 1));
        let snapshot = slot.snapshot();

        // A local connect() starts while the status call is in flight.
        assert!(slot.publish(None, ConnectionState::Connecting));
        assert_eq!(slot.snapshot().epoch, snapshot.epoch + 1);
        let emitted_before = slot.emitted().len();

        let applied = slot.publish(Some(snapshot.epoch), ConnectionState::Connected);
        assert!(!applied, "epoch moved: the answer is stale");
        assert_eq!(
            slot.emitted().len(),
            emitted_before,
            "a rejected write must not emit"
        );
        assert_eq!(slot.snapshot().state, ConnectionState::Connecting);
        assert!(slot.snapshot().pending);
    }

    #[test]
    fn aba_answer_with_same_value_newer_epoch_is_rejected() {
        let slot = Slot::new(cached(ConnectionState::Disconnected, 5));
        assert!(!slot.publish(Some(3), ConnectionState::Disconnected));
        assert_eq!(slot.snapshot().epoch, 5);
        assert!(slot.emitted().is_empty());
    }

    #[test]
    fn same_epoch_answer_is_applied() {
        let slot = Slot::new(cached(ConnectionState::Disconnected, 7));
        assert!(slot.publish(Some(7), ConnectionState::Connected));
        assert_eq!(slot.snapshot().epoch, 8);
        assert_eq!(slot.snapshot().state, ConnectionState::Connected);
        assert!(!slot.snapshot().pending);
        assert_eq!(slot.emitted(), vec![ConnectionState::Connected]);
    }

    #[test]
    fn publish_keeps_event_order_equal_to_write_order() {
        let slot = Slot::new(CachedState::default());
        slot.publish(None, ConnectionState::Connecting);
        slot.publish(None, ConnectionState::Connected);
        let epoch = slot.snapshot().epoch;
        slot.publish(Some(epoch), error());

        assert_eq!(
            slot.emitted(),
            vec![
                ConnectionState::Connecting,
                ConnectionState::Connected,
                error()
            ]
        );
        assert_eq!(slot.snapshot().state, error());
    }

    #[test]
    fn emit_runs_outside_the_state_lock() {
        let slot = Slot::new(CachedState::default());
        let mut state_unlocked = None;
        let applied = super::publish(
            &slot.serial,
            &slot.state,
            None,
            ConnectionState::Connected,
            |_| state_unlocked = Some(slot.state.try_lock().is_ok()),
        );
        assert!(applied);
        assert_eq!(
            state_unlocked,
            Some(true),
            "a blocking emit must not run under the state lock"
        );
    }

    #[test]
    fn local_writes_set_and_clear_pending_from_the_state() {
        let slot = Slot::new(CachedState::default());
        slot.publish(None, ConnectionState::Disconnecting);
        assert!(slot.snapshot().pending);
        slot.publish(None, ConnectionState::Disconnected);
        assert!(!slot.snapshot().pending);
        assert_eq!(slot.snapshot().state, ConnectionState::Disconnected);
    }

    #[test]
    fn rejected_status_answer_leaves_the_pending_flag_and_epoch_alone() {
        let slot = Slot::new(local(ConnectionState::Connecting, 2));
        assert!(!slot.publish(Some(1), ConnectionState::Disconnected));
        let snapshot = slot.snapshot();
        assert!(snapshot.pending);
        assert_eq!(snapshot.epoch, 2);
        assert_eq!(snapshot.state, ConnectionState::Connecting);
    }

    #[test]
    fn concurrent_writers_emit_in_write_order() {
        let slot = Slot::new(CachedState::default());
        std::thread::scope(|scope| {
            for writer in 0..8 {
                let slot = &slot;
                scope.spawn(move || {
                    for step in 0..25 {
                        slot.publish(
                            None,
                            ConnectionState::Error {
                                message: format!("{writer}-{step}"),
                            },
                        );
                    }
                });
            }
        });

        let emitted = slot.emitted();
        assert_eq!(emitted.len(), 200, "every applied write emits exactly once");
        assert_eq!(
            emitted.last(),
            Some(&slot.snapshot().state),
            "the last event must describe the state left in the cache"
        );
        assert_eq!(slot.snapshot().epoch, 200);
    }
}
