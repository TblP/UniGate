package com.unigate.app.vpn

import java.util.concurrent.atomic.AtomicBoolean

/** Capabilities that a network must prove before it may carry the tunnel. */
internal data class NetworkCapabilitySnapshot(
    val internet: Boolean,
    val notRestricted: Boolean,
    val notVpn: Boolean,
) {
    fun isEligible(): Boolean = internet && notRestricted && notVpn
}

/** Resolved interface identity; [interfaceName] is never written to diagnostics. */
internal data class LinkPropertiesSnapshot(
    val interfaceName: String,
    val interfaceIndex: Int,
)

/** Fixed, non-sensitive reason why the default interface could not be published. */
internal enum class DefaultInterfaceUnresolved {
    NO_ELIGIBLE_NETWORK,
    LINK_PROPERTIES,
    INTERFACE_INDEX,
}

/**
 * Narrow Android boundary of [DefaultInterfaceMonitor]. All methods are called on the
 * monitor handler, never from the main thread and never while holding a monitor lock.
 */
internal interface DefaultInterfaceAccess<N : Any> {
    fun systemDefault(): N?

    fun allNetworks(): List<N>

    fun capabilities(network: N): NetworkCapabilitySnapshot?

    fun linkProperties(network: N): LinkPropertiesSnapshot?

    /** Binds the VPN to [network], or removes the explicit pin when null. */
    fun pinUnderlying(network: N?): Boolean

    /** Returns false when the core rejected the interface; the caller reports a category. */
    fun publishDefaultInterface(name: String, index: Int): Boolean

    fun publishUnresolvedInterface(): Boolean

    fun transport(network: N): String

    fun report(category: String)
}

/** Serializes callbacks, seed and retries; per-session teardown also runs here. */
internal interface MonitorDispatcher {
    fun post(task: () -> Unit)

    fun postDelayed(delayMillis: Long, task: () -> Unit)

    fun shutdown()
}

/**
 * Atomic owner of the current default-interface monitor.
 *
 * The dedicated lock protects only the slot fields; Android and Go calls always happen
 * outside it. A start reserves the slot before platform work begins, so a stale close for
 * an older listener cannot stop a replacement that is already starting. [fenceAll]
 * invalidates starts that were in flight when the core tore the session down.
 */
internal class DefaultInterfaceSessionSlot<L : Any, M : Any> {
    class Ticket<L : Any> internal constructor(
        val fence: Long,
        val order: Long,
        val token: Any,
        val listener: L,
    )

    class Install<M : Any> internal constructor(
        val installed: Boolean,
        val previous: M?,
    )

    private class Entry<L : Any, M : Any>(
        val listener: L,
        val token: Any,
        val monitor: M,
    )

    private val lock = Any()
    private var fence = 0L
    private var order = 0L
    private var current: Entry<L, M>? = null
    private var starting: Ticket<L>? = null

    fun beginStart(listener: L): Ticket<L> = synchronized(lock) {
        order += 1
        Ticket(fence, order, Any(), listener).also { starting = it }
    }

    fun install(ticket: Ticket<L>, monitor: M): Install<M> = synchronized(lock) {
        if (ticket.fence != fence || ticket.order != order) {
            if (starting?.token === ticket.token) starting = null
            return@synchronized Install(false, null)
        }
        val previous = current?.monitor
        current = Entry(ticket.listener, ticket.token, monitor)
        if (starting?.token === ticket.token) starting = null
        Install(true, previous)
    }

    fun isCurrent(token: Any): Boolean = synchronized(lock) { current?.token === token }

    /** Stops only the monitor owned by [listener]; a stale listener is a no-op. */
    fun close(listener: L): M? = synchronized(lock) {
        val pending = starting
        // A newer start owns the session even before its monitor is installed.
        if (pending != null && pending.listener !== listener) return@synchronized null
        val active = current
        if (active == null || active.listener !== listener) {
            if (pending?.listener === listener) {
                starting = null
                fence += 1
            }
            return@synchronized null
        }
        current = null
        if (pending?.listener === listener) starting = null
        fence += 1
        active.monitor
    }

    /** Core teardown: invalidate every in-flight start and detach the current monitor. */
    fun fenceAll(): M? = synchronized(lock) {
        fence += 1
        starting = null
        val active = current
        current = null
        active?.monitor
    }

    fun abort(ticket: Ticket<L>) {
        synchronized(lock) {
            if (starting?.token === ticket.token) starting = null
        }
    }
}

/**
 * Selects and publishes the physical network that libbox must use.
 *
 * Every mutation and every callback to the core happens on [dispatcher], so callbacks,
 * the initial seed, retries and teardown are strictly ordered. The monitor never holds
 * a lock while calling [DefaultInterfaceAccess] (Go/binder calls).
 *
 * A lost network is excluded before any fallback is selected. The eligible system
 * default wins over enumeration order. Link properties or interface indexes that are
 * not ready yet are retried a bounded number of times, and a fresh eligible callback
 * opens a new retry budget. Non-authoritative legacy callbacks never preempt a healthy
 * system default; best-matching callbacks do. Failed attempts report fixed categories
 * and never leak an interface name.
 */
internal class DefaultInterfaceMonitor<N : Any>(
    private val access: DefaultInterfaceAccess<N>,
    private val dispatcher: MonitorDispatcher,
    private val onTeardown: () -> Unit = {},
    private val maxUnresolvedRetries: Int = MAX_UNRESOLVED_RETRIES,
    private val authoritativeCallbacks: Boolean = true,
) {
    private val running = AtomicBoolean(false)
    private val stopped = AtomicBoolean(false)
    private val lost = LinkedHashSet<N>()
    private var current: N? = null
    private var pending: N? = null
    private var retryAttempt = 0
    private var retryToken = 0L
    private var lastUnresolved: DefaultInterfaceUnresolved? = null
    private var lastTransport: String? = null

    /**
     * Marks the session active and registers platform callbacks on the handler. If the
     * monitor is stopped before this task runs, registration is skipped, so a superseded
     * session cannot leave a registered callback behind.
     */
    fun start(register: () -> Unit = {}) {
        if (stopped.get() || !running.compareAndSet(false, true)) return
        dispatcher.post {
            if (running.get() && !stopped.get()) register()
        }
    }

    /** Applies the initial snapshot once; a callback that already published wins. */
    fun seed() = enqueue {
        if (current == null) {
            // Drop a pin inherited from a previous session before selecting a new network:
            // if resolution fails, libbox must not keep using the stale underlying network.
            if (!access.pinUnderlying(null)) {
                access.report("underlying_network pin=false")
            }
            resolve()
        }
    }

    fun onAvailable(network: N) = enqueue { handleAvailable(network) }

    fun onCapabilitiesChanged(network: N, capabilities: NetworkCapabilitySnapshot) = enqueue {
        handleCapabilities(network, capabilities)
    }

    fun onLinkPropertiesChanged(network: N, linkProperties: LinkPropertiesSnapshot?) = enqueue {
        handleLinkProperties(network, linkProperties)
    }

    fun onLost(network: N) = enqueue { handleLost(network) }

    /**
     * Stops the session before unregistering. Teardown is queued behind every task that
     * already started, so no publication can follow unregistration. [clearUnderlying]
     * is false when a replacement session will own the pin immediately.
     */
    fun stop(clearUnderlying: Boolean = true) {
        if (!stopped.compareAndSet(false, true)) return
        running.set(false)
        dispatcher.post { teardown(clearUnderlying) }
    }

    private fun enqueue(task: () -> Unit) {
        if (!running.get()) return
        dispatcher.post {
            if (running.get()) task()
        }
    }

    private fun handleAvailable(network: N) {
        lost.remove(network)
        if (!isSelectable(network)) {
            if (pending == network) pending = null
            if (current == network) {
                resetRetryBudget()
                current = null
                clearPublished()
                resolve()
            } else if (current == null) {
                resolve()
            }
            return
        }
        // A fresh eligible callback opens a new bounded retry budget.
        resetRetryBudget()
        if (!authoritativeCallbacks) {
            val active = current
            if (active != null && active != network && isSelectable(active)) {
                val systemDefault = access.systemDefault()
                if (active == systemDefault) {
                    // Legacy requestNetwork can report any matching network in arbitrary
                    // order. Keep the healthy system default; onLost/capabilities drive a
                    // real switch.
                    pending = null
                    return
                }
                if (systemDefault != null && systemDefault != network && isSelectable(systemDefault)) {
                    // The event is not the system default; prefer the default.
                    pending = null
                    resolve()
                    return
                }
            }
        }
        pending = network
        attemptPublish(network)
    }

    private fun handleCapabilities(network: N, capabilities: NetworkCapabilitySnapshot) {
        if (!capabilities.isEligible()) {
            if (pending == network) pending = null
            if (current == network) {
                resetRetryBudget()
                current = null
                clearPublished()
                resolve()
            } else if (current == null) {
                resolve()
            }
            return
        }
        if (current == network) {
            resetRetryBudget()
            attemptPublish(network)
        } else if (current == null) {
            resetRetryBudget()
            resolve()
        } else if (network == pending) {
            resetRetryBudget()
            attemptPublish(network)
        }
    }

    private fun handleLinkProperties(network: N, linkProperties: LinkPropertiesSnapshot?) {
        if (current == network) {
            if (!isSelectable(network)) {
                resetRetryBudget()
                current = null
                clearPublished()
                resolve()
                return
            }
            resetRetryBudget()
            attemptPublish(network, linkProperties)
            return
        }
        if (network == pending) {
            // Consume the delivered snapshot; re-fetching can lose a valid callback value.
            resetRetryBudget()
            attemptPublish(network, linkProperties)
            return
        }
        if (current == null) {
            resetRetryBudget()
            resolve()
        }
    }

    private fun handleLost(network: N) {
        lost.add(network)
        if (pending == network) pending = null
        if (current != network) return
        // Never keep advertising the interface that the system just removed.
        resetRetryBudget()
        current = null
        clearPublished()
        resolve()
    }

    private fun resolve() {
        val candidate = pending?.takeIf(::isSelectable) ?: selectCandidate()
        if (candidate == null) {
            unresolved(DefaultInterfaceUnresolved.NO_ELIGIBLE_NETWORK)
            return
        }
        attemptPublish(candidate)
    }

    /**
     * Prefers the network Android currently uses as default. Enumeration order is only a
     * fallback, so a restricted or lost network listed first cannot win.
     */
    private fun selectCandidate(): N? {
        val systemDefault = access.systemDefault()
        if (systemDefault != null && isSelectable(systemDefault)) return systemDefault
        return access.allNetworks().firstOrNull(::isSelectable)
    }

    private fun isSelectable(network: N): Boolean =
        network !in lost && access.capabilities(network)?.isEligible() == true

    private fun attemptPublish(
        network: N,
        linkProperties: LinkPropertiesSnapshot? = access.linkProperties(network),
    ) {
        if (!isSelectable(network)) {
            if (pending == network) pending = null
            if (current == network) {
                current = null
                clearPublished()
            }
            if (current == null) resolve()
            return
        }
        if (linkProperties == null || linkProperties.interfaceName.isBlank()) {
            unresolved(DefaultInterfaceUnresolved.LINK_PROPERTIES)
            return
        }
        if (linkProperties.interfaceIndex < 0) {
            unresolved(DefaultInterfaceUnresolved.INTERFACE_INDEX)
            return
        }
        publish(network, linkProperties)
    }

    private fun publish(network: N, linkProperties: LinkPropertiesSnapshot) {
        if (!running.get()) return
        if (!access.pinUnderlying(network)) {
            access.report("underlying_network pin=false")
        }
        if (!access.publishDefaultInterface(linkProperties.interfaceName, linkProperties.interfaceIndex)) {
            access.report("underlying_network publish=false")
        }
        current = network
        pending = null
        resetRetryBudget()
        lastUnresolved = null
        val transport = access.transport(network)
        if (transport != lastTransport) {
            lastTransport = transport
            access.report("underlying_network transport=$transport")
        }
    }

    private fun unresolved(reason: DefaultInterfaceUnresolved) {
        // The current interface is withdrawn only when the network is lost or no longer
        // eligible, not on a transient unready link property; the retry refreshes it.
        if (lastUnresolved != reason) {
            lastUnresolved = reason
            access.report("underlying_network unresolved=${reason.name.lowercase()}")
        }
        scheduleRetry()
    }

    private fun clearPublished() {
        if (!access.pinUnderlying(null)) {
            access.report("underlying_network pin=false")
        }
        if (!access.publishUnresolvedInterface()) {
            access.report("underlying_network publish=false")
        }
        if (lastTransport != null) {
            lastTransport = null
            access.report("underlying_network transport=none")
        }
    }

    private fun resetRetryBudget() {
        retryAttempt = 0
        // Invalidate a retry that was queued under the previous budget.
        retryToken += 1
    }

    private fun scheduleRetry() {
        if (!running.get() || retryAttempt >= maxUnresolvedRetries) return
        retryAttempt += 1
        val token = ++retryToken
        dispatcher.postDelayed(RETRY_DELAY_MILLIS * retryAttempt) {
            if (!running.get() || token != retryToken) return@postDelayed
            retry()
        }
    }

    private fun retry() {
        val candidate = pending?.takeIf(::isSelectable) ?: selectCandidate()
        if (candidate == null) {
            unresolved(DefaultInterfaceUnresolved.NO_ELIGIBLE_NETWORK)
            return
        }
        attemptPublish(candidate)
    }

    private fun teardown(clearUnderlying: Boolean) {
        onTeardown()
        if (clearUnderlying && !access.pinUnderlying(null)) {
            access.report("underlying_network pin=false")
        }
        current = null
        pending = null
        lost.clear()
        dispatcher.shutdown()
    }

    private companion object {
        const val MAX_UNRESOLVED_RETRIES = 3
        const val RETRY_DELAY_MILLIS = 500L
    }
}
