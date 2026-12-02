package com.unigate.app.vpn

import java.util.concurrent.Executor
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.TimeUnit

internal sealed class VpnStopOutcome {
    /** The requested teardown ran to completion: the core is closed. */
    object Confirmed : VpnStopOutcome()

    /** The teardown did not finish within the deadline; nothing is claimed. */
    object TimedOut : VpnStopOutcome()

    /**
     * The teardown ran but the core reported an incomplete close (a resource close threw).
     * References were reset and the remaining cleanup was attempted, but the stop is not
     * a confirmed teardown and must not be reported as a disconnect.
     */
    object Failed : VpnStopOutcome()
}

/**
 * Serializes opening and closing the Android VPN core and fences stale operations.
 *
 * Opening the core is slow and can block for tens of seconds inside libbox. Previously
 * the worker held the service monitor for that whole time, so an ACTION_STOP delivered on
 * the main thread (or a libbox `serviceStop()` callback) blocked on it: a stop during a
 * blocked start could ANR the app, and a teardown could race a newer start.
 *
 * Here every `open`/`close` runs on [executor], which must be a single-threaded queue, and
 * `submit`/`requestStop` only take a short lock before enqueueing. Neither the Android main
 * thread nor the Go callback thread ever waits for the worker.
 *
 * Fencing rules:
 *
 * * `submit` reserves the attempt as current. A queued or running attempt that is no
 *   longer current never publishes success and only tears down what it opened itself.
 * * `requestStop` invalidates the current attempt *before* its close is queued, so a start
 *   that is still blocked cannot complete as connected afterwards.
 * * A close runs only for the attempt that is reserved as open. A reentrant stop (libbox
 *   calling back into the service from inside `close`) is queued behind the running close
 *   and then finds nothing to close, so the same server is never closed twice.
 * * A teardown never closes a newer start: [close] is invoked only while the lifecycle
 *   holds the slot for the attempt the teardown targeted.
 * * A failed attempt claims the session only while it still owns it, and its release is
 *   queued through [releaseFailed] instead of a stop: a newer start submitted while the
 *   failure cleanup was blocked is never cancelled or overwritten by that failure.
 * * A close that throws releases the slot but is reported as an incomplete teardown:
 *   [VpnStopOutcome.Failed], never a confirmed stop. That uncertainty is sticky, so a
 *   later stop that finds nothing left to close is not confirmed either; only a core that
 *   actually opens again supersedes it.
 *
 * Callbacks run on the worker, except the arguments of [submit]/[requestStop] themselves.
 * No Android types are referenced, so the class is JVM unit tested.
 */
internal class VpnCoreLifecycle<T>(
    private val executor: Executor,
    private val open: (T) -> Unit,
    private val close: () -> Unit,
    private val onOpened: (T) -> Unit = {},
    private val onFailed: (T, Throwable) -> Unit = { _, _ -> },
    private val onSuperseded: (T) -> Unit = {},
    private val nanoTime: () -> Long = System::nanoTime,
) {
    /**
     * Completion of one stop request. [await] blocks only the calling thread (never the
     * main or Go callback thread) and never reports an unconfirmed stop as confirmed.
     */
    inner class Stop internal constructor(private val epoch: Long) {
        fun await(timeoutMillis: Long): VpnStopOutcome {
            synchronized(lock) {
                val timeoutNanos = TimeUnit.MILLISECONDS.toNanos(timeoutMillis.coerceAtLeast(0L))
                val startedAt = nanoTime()
                while (completedStop < epoch) {
                    val remaining = timeoutNanos - (nanoTime() - startedAt)
                    if (remaining <= 0L) return VpnStopOutcome.TimedOut
                    val waitMillis = ((remaining + 999_999L) / 1_000_000L).coerceAtLeast(1L)
                    lock.wait(waitMillis)
                }
                return if (failedStop >= epoch) VpnStopOutcome.Failed else VpnStopOutcome.Confirmed
            }
        }
    }

    private val lock = Object()
    private var sequence = 0L
    private var stopSequence = 0L
    private var completedStop = 0L
    private var failedStop = 0L

    /** The attempt allowed to be open, or allowed to open next. */
    private var current: Long? = null

    /** The attempt whose core resources exist (or are being established). */
    private var openAttempt: Long? = null
    private var closing = false

    /**
     * Sticky: a close reported an incomplete teardown, so the shared core resources may
     * still be partially alive even though the attempt was released. While this is set a
     * stop must not confirm, including a stop that finds nothing left to close (target
     * `null`) — otherwise a failed teardown would be silently "confirmed" by the next
     * no-op stop.
     *
     * Cleared only by a successful [open]: a core that actually came up owns the same
     * shared resources the failed teardown could not release, so the leftovers are
     * superseded. Merely submitting or failing a replacement does not clear it.
     */
    private var unresolvedTeardown = false

    /**
     * Reserves a new attempt and queues it. Returns immediately; only the worker touches
     * the core. Any earlier attempt that has not opened yet becomes superseded.
     *
     * [reserve] runs on the caller thread before the attempt is queued, so the payload can
     * capture its own attempt identity (used to scope a cleanup to exactly this attempt).
     */
    fun submit(payload: T, reserve: (Long) -> Unit = {}): Long {
        val attempt = synchronized(lock) {
            sequence += 1
            current = sequence
            sequence
        }
        reserve(attempt)
        execute { runStart(attempt, payload) }
        return attempt
    }

    /**
     * Invalidates the current attempt and queues its teardown. Returns immediately.
     *
     * [onComplete] runs on the worker after the teardown finished and receives `true` for
     * `replaced` when a newer start already reserved the session: such a teardown must not
     * report or stop that newer session. `confirmed` is `false` when this teardown was
     * incomplete **or** an earlier teardown in this process is still unresolved, so the
     * stop cannot be confirmed. A no-op stop is confirmable only while nothing is pending.
     */
    fun requestStop(
        onComplete: (replaced: Boolean, confirmed: Boolean) -> Unit = { _, _ -> },
    ): Stop {
        val epoch: Long
        val target: Long?
        synchronized(lock) {
            stopSequence += 1
            epoch = stopSequence
            current = null
            target = openAttempt
        }
        execute {
            val closed = closeOpenAttempt(target)
            val confirmed = synchronized(lock) {
                val settled = closed && !unresolvedTeardown
                if (epoch > completedStop) completedStop = epoch
                if (!settled && epoch > failedStop) failedStop = epoch
                lock.notifyAll()
                settled
            }
            onComplete(synchronized(lock) { current != null }, confirmed)
        }
        return Stop(epoch)
    }

    /**
     * Queues the service release for a failed attempt whose core is already torn down.
     *
     * Unlike [requestStop] this never invalidates anything: a newer start submitted while
     * the failed attempt's close was blocked owns the session and must survive. The
     * callback receives `true` when such a newer attempt has taken over.
     */
    fun releaseFailed(onReleased: (replaced: Boolean) -> Unit) {
        execute { onReleased(synchronized(lock) { current != null }) }
    }

    /**
     * Tears down [attempt] if it still owns the open core. Used when the waiting caller
     * abandoned this start at its deadline after the core had already been opened: nothing
     * was published, so the core must not keep running.
     *
     * The teardown is scoped by attempt identity through [closeOpenAttempt]: if a newer
     * start already took the core (or a newer attempt is current), that session is neither
     * closed nor invalidated. `replaced` reports whether a newer attempt owns the session.
     */
    fun closeAbandoned(
        attempt: Long,
        onComplete: (replaced: Boolean, closed: Boolean) -> Unit = { _, _ -> },
    ) {
        execute {
            synchronized(lock) {
                if (current == attempt) current = null
            }
            val closed = closeOpenAttempt(attempt)
            onComplete(synchronized(lock) { current != null }, closed)
        }
    }

    /** Invalidates the attempt and queues its teardown; the caller cannot wait for it. */
    fun shutdown() {
        requestStop()
    }

    /**
     * True while the worker is inside [close]. libbox may call back into the service from
     * that same call; such a callback must not queue another teardown of the same core.
     */
    fun isTearingDown(): Boolean = synchronized(lock) { closing }

    private fun runStart(attempt: Long, payload: T) {
        if (!isCurrent(attempt)) {
            deliver { onSuperseded(payload) }
            return
        }
        // A previous core is always torn down before the new attempt reserves the slot,
        // so `close` can never touch resources of the attempt that is about to open.
        closeOpenAttempt(openAttemptSnapshot())
        val reserved = synchronized(lock) {
            if (current != attempt) {
                false
            } else {
                openAttempt = attempt
                true
            }
        }
        if (!reserved) {
            deliver { onSuperseded(payload) }
            return
        }
        try {
            open(payload)
        } catch (failure: Throwable) {
            // The failed attempt's own cleanup may block for a long time. A start
            // submitted meanwhile becomes current and must not be cancelled by this
            // failure, so claim the session only while this attempt still owns it.
            closeOpenAttempt(attempt)
            val owned = synchronized(lock) {
                if (current == attempt) {
                    current = null
                    true
                } else {
                    false
                }
            }
            if (owned) {
                deliver { onFailed(payload, failure) }
            } else {
                deliver { onSuperseded(payload) }
            }
            return
        }
        // A core that actually came up owns the shared resources the failed teardown could
        // not release, so any earlier unresolved teardown is superseded. A merely submitted
        // or failed replacement does not reach this point and does not clear the flag.
        synchronized(lock) { unresolvedTeardown = false }
        if (!isCurrent(attempt)) {
            // A stop invalidated this attempt while the core was being established: take
            // down exactly what this attempt opened and publish nothing.
            closeOpenAttempt(attempt)
            deliver { onSuperseded(payload) }
            return
        }
        deliver { onOpened(payload) }
    }

    /**
     * Closes the open attempt only when it is [target]. A stale teardown therefore cannot
     * take down a newer start, and a reentrant stop finds the slot already clearing.
     *
     * Returns `true` when nothing was owned or when [close] completed. A throwing close
     * is absorbed here, the slot is still released and the caller learns that the
     * teardown is incomplete, so it cannot report a confirmed stop.
     */
    private fun closeOpenAttempt(target: Long?): Boolean {
        val owned = synchronized(lock) {
            when {
                target == null || openAttempt != target || closing -> false
                else -> {
                    closing = true
                    true
                }
            }
        }
        if (!owned) return true
        var closed = true
        try {
            close()
        } catch (_: Throwable) {
            closed = false
        } finally {
            synchronized(lock) {
                openAttempt = null
                closing = false
                // The slot is released so later starts and stops can proceed, but the
                // uncertainty stays until a core actually opens again.
                if (!closed) unresolvedTeardown = true
            }
        }
        return closed
    }

    private fun openAttemptSnapshot(): Long? = synchronized(lock) { openAttempt }

    private fun isCurrent(attempt: Long): Boolean = synchronized(lock) { current == attempt }

    private fun execute(task: () -> Unit) {
        try {
            executor.execute(task)
        } catch (_: RejectedExecutionException) {
            // The service is going away; there is nothing left to serialize.
        }
    }

    private fun deliver(callback: () -> Unit) {
        runCatching(callback)
    }
}
