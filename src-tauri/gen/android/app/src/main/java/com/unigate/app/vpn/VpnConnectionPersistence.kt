package com.unigate.app.vpn

/**
 * Owns the "last good" connection record — the one quick controls, the tile, widgets and
 * sticky/Always-on restore replay.
 *
 * Two rules keep that record trustworthy:
 *
 * 1. Nothing is written when an attempt merely *begins*. A start that fails (or is
 *    superseded) must leave the previously working connection intact, otherwise the
 *    replay record points at a profile that never ran and quick/sticky restore is broken
 *    until the user connects successfully again.
 * 2. Persistence is subordinate to the tunnel. A failed write is reported through
 *    [onFailure] and returned as [Outcome.Failed]; it never throws and is never a reason
 *    to tear down a working VPN.
 *
 * The caller captures an immutable [VpnConnectionSnapshot] and calls [Attempt.started]
 * only after the core is up.
 */
internal class VpnConnectionPersistence(
    private val store: VpnConnectionStore,
    private val onFailure: (String) -> Unit = {},
) {
    sealed class Outcome {
        object Saved : Outcome()

        /** Nothing to write: the stored record already describes this connection. */
        object Unchanged : Outcome()

        /** The tunnel runs, but the replay record could not be updated. */
        data class Failed(val reason: String) : Outcome()
    }

    /** One start attempt. It holds the candidate only; it never writes on creation. */
    inner class Attempt internal constructor(
        private val snapshot: VpnConnectionSnapshot,
    ) {
        private val lock = Any()
        private var outcome: Outcome? = null

        /**
         * Commits the attempt after the core reported success. Safe to call more than
         * once: the first call records (or reports) and later calls return that same
         * outcome instead of writing again.
         */
        fun started(): Outcome = synchronized(lock) {
            outcome ?: record().also { outcome = it }
        }

        /** The attempt did not bring the core up: the previous record must survive. */
        fun failed() {
            synchronized(lock) {
                if (outcome == null) outcome = Outcome.Unchanged
            }
        }

        private fun record(): Outcome {
            val stored = runCatching { store.read() }.getOrNull()
            if (stored != null && stored.describesSameConnection(snapshot)) {
                return Outcome.Unchanged
            }
            return try {
                if (store.write(snapshot)) Outcome.Saved else fail(REASON_REJECTED)
            } catch (error: Exception) {
                // Only the exception type is reported: preference errors may carry paths,
                // and this reason ends up in the diagnostics journal.
                fail(error.javaClass.simpleName)
            }
        }

        private fun fail(reason: String): Outcome {
            onFailure(reason)
            return Outcome.Failed(reason)
        }
    }

    fun begin(snapshot: VpnConnectionSnapshot): Attempt = Attempt(snapshot)

    private companion object {
        const val REASON_REJECTED = "write_rejected"
    }
}

/**
 * Compares everything the replay path depends on. Selected packages come back from
 * preferences as an unordered set, so their order must not look like a new connection.
 */
private fun VpnConnectionSnapshot.describesSameConnection(other: VpnConnectionSnapshot): Boolean =
    config == other.config &&
        awgConfig == other.awgConfig &&
        xrayConfig == other.xrayConfig &&
        profileName == other.profileName &&
        includePackages.sorted() == other.includePackages.sorted() &&
        excludePackages.sorted() == other.excludePackages.sorted() &&
        ruBypassRequested == other.ruBypassRequested
