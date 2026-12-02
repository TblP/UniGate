package com.unigate.app.vpn

import java.util.concurrent.TimeUnit

/** Result of one start attempt, identified by the token returned from `beginStart()`. */
internal sealed class VpnStartOutcome {
    object Succeeded : VpnStartOutcome()

    data class Failed(val error: String) : VpnStartOutcome()

    /** The token is no longer tracked (evicted or never begun by this process). */
    object Superseded : VpnStartOutcome()

    object TimedOut : VpnStartOutcome()
}

/**
 * Owns the outcome of every VPN operation attempt separately.
 *
 * Start attempts can overlap: the WebView start is awaited, while tray, widget and tile
 * starts are fire-and-forget. A single shared "last completed start" slot let a newer
 * `begin()` clear the failure that an older awaiting caller still had to read. Each token
 * now keeps its own outcome until it is evicted.
 *
 * The same registry also tracks stop acknowledgements (`Succeeded` = teardown confirmed),
 * so a stop that never finished can never be reported as a confirmed disconnect.
 *
 * Retention is bounded: settled tokens are dropped oldest-first once [capacity] is
 * exceeded, so fire-and-forget starts that are never awaited cannot grow the registry.
 * A token with an active waiter is never evicted. An await for an evicted token resolves
 * as [VpnStartOutcome.Superseded] instead of blocking or inheriting a neighbour's result.
 *
 * A waiting start that reaches its deadline *abandons* its token atomically (see
 * [awaitOrAbandon]). From then on [claimOutcome] refuses to settle it, so a native start
 * that finishes late cannot publish the connection the caller already rejected. Such an
 * abandoned token is deliberately kept out of trimming until the process ends: dropping
 * it would let that late completion publish again. Abandoned tokens are created only by
 * awaited start timeouts, never by tray/widget/tile starts.
 *
 * The deadline uses [nanoTime] so a wall-clock jump cannot extend or shorten the wait.
 * No Android types are referenced here; the class is JVM unit tested.
 */
internal class VpnStartRegistry(
    private val capacity: Int = DEFAULT_CAPACITY,
    private val nanoTime: () -> Long = System::nanoTime,
) {
    private class Entry(val token: Long) {
        var completed = false
        var failure: String? = null
        var waiters = 0

        /** The waiting caller rejected this start at its deadline. */
        var abandoned = false

        /** A completion is being published under this token; its outcome beats the deadline. */
        var claimed = false
    }

    private val lock = Object()
    private var sequence = 0L
    private val entries = LinkedHashMap<Long, Entry>()

    /**
     * Retained attempts; bounded by [capacity] plus callers currently waiting and the
     * abandoned tokens awaiting their late native completion.
     */
    val trackedStarts: Int
        get() = synchronized(lock) { entries.size }

    fun begin(): Long = synchronized(lock) {
        sequence += 1
        entries[sequence] = Entry(sequence)
        trim()
        sequence
    }

    /** Records the outcome for one token. Abandoned or already settled tokens are ignored. */
    fun finish(token: Long, error: String?) {
        if (!claimOutcome(token)) return
        publishOutcome(token, error)
    }

    /**
     * Atomically claims the right to settle [token].
     *
     * Returns `false` when the token was abandoned by its waiting caller at the deadline
     * (or is already settled): the start must then not publish `ON`, persist its snapshot
     * or report success. Unknown tokens (fire-and-forget starts, token 0) are claimable:
     * they have no waiting caller that could have abandoned them.
     */
    fun claimOutcome(token: Long): Boolean = synchronized(lock) {
        val entry = entries[token] ?: return true
        if (entry.abandoned || entry.completed || entry.claimed) return false
        entry.claimed = true
        // A caller still inside await() switches from its deadline to waiting for this
        // completion instead of abandoning a start that just finished.
        lock.notifyAll()
        true
    }

    /** Publishes a claimed outcome. Unknown or already settled tokens are ignored. */
    fun publishOutcome(token: Long, error: String?) {
        synchronized(lock) {
            val entry = entries[token] ?: return
            if (entry.completed) return
            entry.completed = true
            entry.claimed = false
            entry.failure = error
            trim()
            lock.notifyAll()
        }
    }

    /** Blocks until [token] completes, no outcome is possible, or [timeoutMillis] elapses. */
    fun await(token: Long, timeoutMillis: Long): VpnStartOutcome =
        awaitOutcome(token, timeoutMillis, abandonOnTimeout = false)

    /**
     * [await] for a start whose caller rejects it at the deadline: the timeout marks the
     * token as abandoned under the same lock, so a late completion is refused instead of
     * publishing a connection the caller never accepted.
     *
     * If a completion was already claimed before the deadline, it is being published right
     * now and its outcome wins: the caller waits for it instead of abandoning a start that
     * actually finished in time.
     */
    fun awaitOrAbandon(token: Long, timeoutMillis: Long): VpnStartOutcome =
        awaitOutcome(token, timeoutMillis, abandonOnTimeout = true)

    private fun awaitOutcome(
        token: Long,
        timeoutMillis: Long,
        abandonOnTimeout: Boolean,
    ): VpnStartOutcome {
        synchronized(lock) {
            val entry = entries[token] ?: return VpnStartOutcome.Superseded
            if (entry.completed) return entry.outcome()
            val timeoutNanos = TimeUnit.MILLISECONDS.toNanos(timeoutMillis.coerceAtLeast(0L))
            val startedAt = nanoTime()
            entry.waiters += 1
            try {
                while (!entry.completed) {
                    if (entry.claimed) {
                        // The start finished in time; wait however long publishing takes.
                        lock.wait()
                        continue
                    }
                    val remaining = timeoutNanos - (nanoTime() - startedAt)
                    if (remaining <= 0L) {
                        if (abandonOnTimeout) entry.abandoned = true
                        return VpnStartOutcome.TimedOut
                    }
                    val waitMillis = ((remaining + 999_999L) / 1_000_000L).coerceAtLeast(1L)
                    lock.wait(waitMillis)
                }
                return entry.outcome()
            } finally {
                entry.waiters -= 1
            }
        }
    }

    private fun Entry.outcome(): VpnStartOutcome {
        val error = failure
        return if (error == null) VpnStartOutcome.Succeeded else VpnStartOutcome.Failed(error)
    }

    /**
     * Drops the oldest settleable entries once [capacity] is exceeded. Abandoned and
     * claimed tokens are never dropped: their late completion must still be refused, and
     * a claimed completion is about to publish.
     */
    private fun trim() {
        if (entries.size <= capacity) return
        val removable = entries.values
            .filter { it.waiters == 0 && !it.abandoned && !it.claimed }
            .sortedBy { if (it.completed) 0 else 1 }
            .take(entries.size - capacity)
        removable.forEach { entries.remove(it.token) }
    }

    companion object {
        const val DEFAULT_CAPACITY = 16
    }
}
