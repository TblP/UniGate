package com.unigate.app.vpn

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class DefaultInterfaceMonitorTest {
    @Test
    fun seedSkipsLostNetworkBeforeFallback() {
        val access = FakeAccess().add(1).add(2)
        access.systemDefault = 1
        val dispatcher = FakeDispatcher()
        val monitor = DefaultInterfaceMonitor(access, dispatcher)

        monitor.start()
        monitor.onLost(1)
        monitor.seed()
        dispatcher.runCurrent()

        assertEquals(listOf("if2" to 2), access.published)
        assertEquals(listOf<List<Int>?>(null, listOf(2)), access.pins)
    }

    @Test
    fun seedSkipsNetworksWithoutRequiredCapabilities() {
        for (ineligible in 1..3) {
            val access = FakeAccess()
                .add(1, internet = ineligible != 1, notRestricted = ineligible != 2, notVpn = ineligible != 3)
                .add(2)
            access.systemDefault = 1
            val dispatcher = FakeDispatcher()
            val monitor = DefaultInterfaceMonitor(access, dispatcher)

            monitor.start()
            monitor.seed()
            dispatcher.runCurrent()

            assertEquals("capability case $ineligible", listOf("if2" to 2), access.published)
        }
    }

    @Test
    fun seedPrefersEligibleSystemDefaultOverEnumerationOrder() {
        val access = FakeAccess().add(1).add(2)
        access.systemDefault = 2
        val dispatcher = FakeDispatcher()
        val monitor = DefaultInterfaceMonitor(access, dispatcher)

        monitor.start()
        monitor.seed()
        dispatcher.runCurrent()

        assertEquals(listOf("if2" to 2), access.published)
        assertEquals(listOf<List<Int>?>(null, listOf(2)), access.pins)
    }

    @Test
    fun callbackAfterSeedReplacesPublishedInterface() {
        val access = FakeAccess().add(1).add(2)
        access.systemDefault = 1
        val dispatcher = FakeDispatcher()
        val monitor = DefaultInterfaceMonitor(access, dispatcher)

        monitor.start()
        monitor.seed()
        dispatcher.runCurrent()
        monitor.onAvailable(2)
        dispatcher.runCurrent()

        assertEquals(listOf("if1" to 1, "if2" to 2), access.published)
        assertEquals(listOf<List<Int>?>(null, listOf(1), listOf(2)), access.pins)
    }

    @Test
    fun seedClearsInheritedPinWhenNoNetworkIsEligible() {
        val access = FakeAccess().add(1, internet = false)
        val dispatcher = FakeDispatcher()
        val monitor = DefaultInterfaceMonitor(access, dispatcher)

        monitor.start()
        monitor.seed()
        dispatcher.runCurrent()

        assertEquals(listOf<List<Int>?>(null), access.pins)
        assertTrue(access.published.isEmpty())
        assertTrue(access.reports.contains("underlying_network unresolved=no_eligible_network"))
    }

    @Test
    fun legacyCallbackDoesNotPreemptHealthySystemDefault() {
        val access = FakeAccess().add(1).add(2)
        access.systemDefault = 1
        val dispatcher = FakeDispatcher()
        val monitor = DefaultInterfaceMonitor(
            access = access,
            dispatcher = dispatcher,
            authoritativeCallbacks = false,
        )

        monitor.start()
        monitor.seed()
        dispatcher.runCurrent()
        monitor.onAvailable(2)
        dispatcher.runCurrent()

        assertEquals(listOf("if1" to 1), access.published)
    }

    @Test
    fun legacyCallbackSwitchesWhenSystemDefaultChanges() {
        val access = FakeAccess().add(1).add(2)
        access.systemDefault = 1
        val dispatcher = FakeDispatcher()
        val monitor = DefaultInterfaceMonitor(
            access = access,
            dispatcher = dispatcher,
            authoritativeCallbacks = false,
        )

        monitor.start()
        monitor.seed()
        dispatcher.runCurrent()
        access.systemDefault = 2
        monitor.onAvailable(2)
        dispatcher.runCurrent()

        assertEquals(listOf("if1" to 1, "if2" to 2), access.published)
    }

    @Test
    fun legacyNonDefaultEventPrefersSystemDefault() {
        val access = FakeAccess().add(1).add(2).add(3)
        access.systemDefault = 1
        val dispatcher = FakeDispatcher()
        val monitor = DefaultInterfaceMonitor(
            access = access,
            dispatcher = dispatcher,
            authoritativeCallbacks = false,
        )

        monitor.start()
        monitor.seed()
        dispatcher.runCurrent()
        access.systemDefault = 2
        monitor.onAvailable(3)
        dispatcher.runCurrent()

        assertEquals(listOf("if1" to 1, "if2" to 2), access.published)
    }

    @Test
    fun authoritativeBestMatchReplacesHealthyDefault() {
        val access = FakeAccess().add(1).add(2)
        access.systemDefault = 1
        val dispatcher = FakeDispatcher()
        val monitor = DefaultInterfaceMonitor(
            access = access,
            dispatcher = dispatcher,
            authoritativeCallbacks = true,
        )

        monitor.start()
        monitor.seed()
        dispatcher.runCurrent()
        monitor.onAvailable(2)
        dispatcher.runCurrent()

        assertEquals(listOf("if1" to 1, "if2" to 2), access.published)
    }

    @Test
    fun seedDoesNotOverwriteCallbackPublication() {
        val access = FakeAccess().add(1).add(2)
        access.systemDefault = 2
        val dispatcher = FakeDispatcher()
        val monitor = DefaultInterfaceMonitor(access, dispatcher)

        monitor.start()
        monitor.onAvailable(1)
        monitor.seed()
        dispatcher.runCurrent()

        assertEquals(listOf("if1" to 1), access.published)
        assertEquals(listOf(listOf(1)), access.pins)
    }

    @Test
    fun callbackIgnoresIneligibleNetwork() {
        val access = FakeAccess().add(1, notVpn = false)
        val dispatcher = FakeDispatcher()
        val monitor = DefaultInterfaceMonitor(access, dispatcher)

        monitor.start()
        monitor.onAvailable(1)
        dispatcher.runCurrent()

        assertTrue(access.published.isEmpty())
        assertTrue(access.pins.isEmpty())
        assertTrue(access.reports.contains("underlying_network unresolved=no_eligible_network"))
    }

    @Test
    fun stopBeforeStartCannotRegisterOrPublish() {
        val access = FakeAccess().add(1)
        val dispatcher = FakeDispatcher()
        var registrations = 0
        val monitor = DefaultInterfaceMonitor(access, dispatcher)

        monitor.stop()
        monitor.start { registrations += 1 }
        monitor.seed()
        dispatcher.runCurrent()

        assertEquals(0, registrations)
        assertTrue(access.published.isEmpty())
        assertEquals(1, dispatcher.shutdownCount)
    }

    @Test
    fun staleCloseForOldListenerDoesNotStopReplacement() {
        val slot = DefaultInterfaceSessionSlot<String, String>()
        val first = slot.beginStart("listener1")
        assertTrue(slot.install(first, "monitor1").installed)

        val second = slot.beginStart("listener2")
        assertNull(slot.close("listener1"))

        val replacement = slot.install(second, "monitor2")
        assertTrue(replacement.installed)
        assertEquals("monitor1", replacement.previous)
        assertFalse(slot.isCurrent(first.token))
        assertTrue(slot.isCurrent(second.token))

        assertNull(slot.close("listener1"))
        assertTrue(slot.isCurrent(second.token))
        assertEquals("monitor2", slot.close("listener2"))
    }

    @Test
    fun closeForSameListenerCancelsInFlightStart() {
        val slot = DefaultInterfaceSessionSlot<String, String>()
        val first = slot.beginStart("listener1")
        assertTrue(slot.install(first, "monitor1").installed)
        val inFlight = slot.beginStart("listener1")

        assertEquals("monitor1", slot.close("listener1"))
        assertFalse(slot.install(inFlight, "monitor2").installed)
    }

    @Test
    fun closeCoreFencesInFlightStartButAllowsNextSession() {
        val slot = DefaultInterfaceSessionSlot<String, String>()
        val first = slot.beginStart("listener1")
        assertTrue(slot.install(first, "monitor1").installed)
        val inFlight = slot.beginStart("listener2")

        assertEquals("monitor1", slot.fenceAll())
        assertFalse(slot.isCurrent(first.token))
        assertFalse(slot.install(inFlight, "monitor2").installed)
        assertNull(slot.close("listener2"))

        val next = slot.beginStart("listener3")
        assertTrue(slot.install(next, "monitor3").installed)
        assertTrue(slot.isCurrent(next.token))
    }

    @Test
    fun supersededStartCannotInstallAfterNewerStart() {
        val slot = DefaultInterfaceSessionSlot<String, String>()
        val older = slot.beginStart("listener1")
        val newer = slot.beginStart("listener2")

        assertFalse(slot.install(older, "monitor1").installed)
        assertTrue(slot.install(newer, "monitor2").installed)
        assertTrue(slot.isCurrent(newer.token))
    }

    @Test
    fun stoppedMonitorDoesNotPublishStaleCallbackOrRetry() {
        val oldAccess = FakeAccess().add(1)
        val oldDispatcher = FakeDispatcher()
        val oldMonitor = DefaultInterfaceMonitor(oldAccess, oldDispatcher)
        oldMonitor.start()
        oldMonitor.seed()
        oldDispatcher.runCurrent()
        assertEquals(listOf("if1" to 1), oldAccess.published)

        oldMonitor.stop(clearUnderlying = false)
        oldMonitor.onAvailable(2)
        oldDispatcher.runCurrent()

        assertEquals(listOf("if1" to 1), oldAccess.published)
        assertEquals(listOf<List<Int>?>(null, listOf(1)), oldAccess.pins)
        assertEquals(1, oldDispatcher.shutdownCount)
    }

    @Test
    fun staleRetryFromReplacedMonitorCannotPublish() {
        val oldAccess = FakeAccess().add(1)
        oldAccess.removeLink(1)
        val oldDispatcher = FakeDispatcher()
        val oldMonitor = DefaultInterfaceMonitor(oldAccess, oldDispatcher)
        oldMonitor.start()
        oldMonitor.seed()
        oldDispatcher.runCurrent()
        assertTrue(oldAccess.published.isEmpty())

        oldMonitor.stop(clearUnderlying = false)

        val newAccess = FakeAccess().add(2)
        val newDispatcher = FakeDispatcher()
        val newMonitor = DefaultInterfaceMonitor(newAccess, newDispatcher)
        newMonitor.start()
        newMonitor.seed()
        newDispatcher.runCurrent()

        oldDispatcher.advanceBy(10_000)

        assertTrue(oldAccess.published.isEmpty())
        assertTrue(oldAccess.pins.all { it == null })
        assertEquals(listOf("if2" to 2), newAccess.published)
        assertEquals(listOf<List<Int>?>(null, listOf(2)), newAccess.pins)
    }

    @Test
    fun retryPublishesWhenLinkPropertiesBecomeReady() {
        val access = FakeAccess().add(1)
        access.removeLink(1)
        val dispatcher = FakeDispatcher()
        val monitor = DefaultInterfaceMonitor(access, dispatcher)

        monitor.start()
        monitor.seed()
        dispatcher.runCurrent()

        assertTrue(access.published.isEmpty())
        assertEquals(1, access.linkPropertyCalls)
        assertTrue(access.reports.contains("underlying_network unresolved=link_properties"))

        access.setLink(1)
        dispatcher.advanceBy(FIRST_RETRY_DELAY_MILLIS)

        assertEquals(listOf("if1" to 1), access.published)
        assertEquals(2, access.linkPropertyCalls)
    }

    @Test
    fun freshEligibleEventResetsExhaustedRetryBudget() {
        val access = FakeAccess().add(1)
        access.removeLink(1)
        val dispatcher = FakeDispatcher()
        val monitor = DefaultInterfaceMonitor(access, dispatcher)

        monitor.start()
        monitor.seed()
        dispatcher.runCurrent()
        dispatcher.advanceBy(60_000)
        assertEquals(4, access.linkPropertyCalls)

        // A fresh eligible callback starts a new bounded retry budget even though the
        // delivered link properties are still unready.
        monitor.onAvailable(1)
        dispatcher.runCurrent()
        access.setLink(1)
        dispatcher.advanceBy(FIRST_RETRY_DELAY_MILLIS)

        assertEquals(listOf("if1" to 1), access.published)
    }

    @Test
    fun pendingLinkPropertiesSnapshotIsConsumedWithoutRefetch() {
        val access = FakeAccess().add(1)
        access.removeLink(1)
        val dispatcher = FakeDispatcher()
        val monitor = DefaultInterfaceMonitor(access, dispatcher)

        monitor.start()
        monitor.seed()
        dispatcher.runCurrent()
        monitor.onAvailable(1)
        dispatcher.runCurrent()
        val callsBeforeDelivery = access.linkPropertyCalls

        monitor.onLinkPropertiesChanged(1, LinkPropertiesSnapshot("if1", 1))
        dispatcher.runCurrent()

        assertEquals(listOf("if1" to 1), access.published)
        assertEquals(callsBeforeDelivery, access.linkPropertyCalls)
    }

    @Test
    fun retryStopsAfterBoundedExhaustion() {
        val access = FakeAccess().add(1)
        access.setLink(1, index = -1)
        val dispatcher = FakeDispatcher()
        val monitor = DefaultInterfaceMonitor(access, dispatcher)

        monitor.start()
        monitor.seed()
        dispatcher.runCurrent()
        dispatcher.advanceBy(60_000)

        assertTrue(access.published.isEmpty())
        assertEquals(4, access.linkPropertyCalls)
        assertEquals(1, access.reports.count { it == "underlying_network unresolved=interface_index" })
    }

    @Test
    fun lostCurrentNetworkClearsPinAndNeverRepublishesStaleInterface() {
        val access = FakeAccess().add(1).add(2)
        access.systemDefault = 1
        access.removeLink(2)
        val dispatcher = FakeDispatcher()
        val monitor = DefaultInterfaceMonitor(access, dispatcher)

        monitor.start()
        monitor.seed()
        dispatcher.runCurrent()
        assertEquals(listOf("if1" to 1), access.published)

        monitor.onLost(1)
        dispatcher.runCurrent()

        assertEquals(listOf("if1" to 1, "" to -1), access.published)
        assertEquals(listOf<List<Int>?>(null, listOf(1), null), access.pins)
        assertTrue(access.reports.contains("underlying_network transport=none"))
        assertTrue(access.reports.contains("underlying_network unresolved=link_properties"))

        access.setLink(2)
        dispatcher.advanceBy(FIRST_RETRY_DELAY_MILLIS)

        assertEquals(listOf("if1" to 1, "" to -1, "if2" to 2), access.published)
        assertEquals(listOf<List<Int>?>(null, listOf(1), null, listOf(2)), access.pins)
    }

    @Test
    fun reportsFixedCategoriesWithoutRawInterfaceNames() {
        val access = FakeAccess().add(1, name = "wlan0").add(2, name = "rmnet0")
        access.systemDefault = 1
        access.pinResult = false
        access.publishResult = false
        val dispatcher = FakeDispatcher()
        val monitor = DefaultInterfaceMonitor(access, dispatcher)

        monitor.start()
        monitor.seed()
        dispatcher.runCurrent()
        monitor.onLost(1)
        dispatcher.runCurrent()

        assertTrue(access.reports.contains("underlying_network pin=false"))
        assertTrue(access.reports.contains("underlying_network publish=false"))
        assertTrue(access.reports.all { !it.contains("wlan0") && !it.contains("rmnet0") })
    }

    @Test
    fun teardownClearsPinWithNullAndPublishesNothingAfterUnregistration() {
        val access = FakeAccess().add(1)
        val dispatcher = FakeDispatcher()
        var teardowns = 0
        val monitor = DefaultInterfaceMonitor(access, dispatcher, onTeardown = { teardowns += 1 })
        monitor.start()
        monitor.seed()
        dispatcher.runCurrent()
        val publishedBeforeStop = access.published.size

        monitor.stop()
        dispatcher.runCurrent()

        assertEquals(1, teardowns)
        assertEquals(publishedBeforeStop, access.published.size)
        assertEquals(null, access.pins.last())
        assertEquals(1, dispatcher.shutdownCount)
    }

    private companion object {
        const val FIRST_RETRY_DELAY_MILLIS = 500L
    }
}

private class FakeDispatcher : MonitorDispatcher {
    private data class Task(val dueAt: Long, val sequence: Long, val action: () -> Unit)

    private val tasks = mutableListOf<Task>()
    private var sequence = 0L
    private var now = 0L
    var shutdownCount = 0
        private set

    override fun post(task: () -> Unit) {
        tasks += Task(now, sequence++, task)
    }

    override fun postDelayed(delayMillis: Long, task: () -> Unit) {
        tasks += Task(now + delayMillis, sequence++, task)
    }

    override fun shutdown() {
        shutdownCount += 1
    }

    fun runCurrent() {
        while (true) {
            val next = tasks
                .filter { it.dueAt <= now }
                .minWithOrNull(compareBy({ it.dueAt }, { it.sequence }))
                ?: return
            tasks.remove(next)
            next.action()
        }
    }

    fun advanceBy(millis: Long) {
        val deadline = now + millis
        while (true) {
            val next = tasks
                .filter { it.dueAt <= deadline }
                .minWithOrNull(compareBy({ it.dueAt }, { it.sequence }))
                ?: break
            tasks.remove(next)
            now = maxOf(now, next.dueAt)
            next.action()
        }
        now = deadline
    }
}

private class FakeAccess : DefaultInterfaceAccess<Int> {
    private val networks = mutableListOf<Int>()
    private val capabilities = mutableMapOf<Int, NetworkCapabilitySnapshot>()
    private val links = mutableMapOf<Int, LinkPropertiesSnapshot>()
    val pins = mutableListOf<List<Int>?>()
    val published = mutableListOf<Pair<String, Int>>()
    val reports = mutableListOf<String>()
    var systemDefault: Int? = null
    var pinResult = true
    var publishResult = true
    var linkPropertyCalls = 0
        private set

    fun add(
        network: Int,
        internet: Boolean = true,
        notRestricted: Boolean = true,
        notVpn: Boolean = true,
        name: String = "if$network",
        index: Int = network,
    ): FakeAccess {
        networks += network
        capabilities[network] = NetworkCapabilitySnapshot(internet, notRestricted, notVpn)
        links[network] = LinkPropertiesSnapshot(name, index)
        return this
    }

    fun removeLink(network: Int): FakeAccess {
        links.remove(network)
        return this
    }

    fun setLink(network: Int, name: String = "if$network", index: Int = network): FakeAccess {
        links[network] = LinkPropertiesSnapshot(name, index)
        return this
    }

    override fun systemDefault(): Int? = systemDefault

    override fun allNetworks(): List<Int> = networks.toList()

    override fun capabilities(network: Int): NetworkCapabilitySnapshot? = capabilities[network]

    override fun linkProperties(network: Int): LinkPropertiesSnapshot? {
        linkPropertyCalls += 1
        return links[network]
    }

    override fun pinUnderlying(network: Int?): Boolean {
        pins += network?.let { listOf(it) }
        return pinResult
    }

    override fun publishDefaultInterface(name: String, index: Int): Boolean {
        if (!publishResult) return false
        published += name to index
        return true
    }

    override fun publishUnresolvedInterface(): Boolean {
        published += "" to -1
        return true
    }

    override fun transport(network: Int): String = when (network) {
        1 -> "wifi"
        2 -> "cellular"
        else -> "other"
    }

    override fun report(category: String) {
        reports += category
    }
}
