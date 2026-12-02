package com.unigate.app.vpn

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The quick-control record lives on disk, so the stored keys are a compatibility
 * contract with already-installed builds. They are asserted as literals on purpose.
 */
class VpnConnectionStoreTest {
    private val prefs = FakeSharedPreferences()
    private val store = SharedPreferencesVpnConnectionStore(prefs)

    @Test
    fun writesEveryOptionOfTheSnapshotInOneCommit() {
        val snapshot = snapshot()

        assertTrue(store.write(snapshot))

        assertEquals("one editor session per write", 1, prefs.editSessions)
        assertEquals("the write must be durable before start completes", 1, prefs.commits)
        assertEquals("apply() cannot report whether the record landed", 0, prefs.applies)
        val stored = requireNotNull(store.read())
        assertEquals(snapshot.config, stored.config)
        assertEquals(snapshot.awgConfig, stored.awgConfig)
        assertEquals(snapshot.xrayConfig, stored.xrayConfig)
        assertEquals(snapshot.profileName, stored.profileName)
        assertEquals(snapshot.includePackages.toSet(), stored.includePackages.toSet())
        assertEquals(snapshot.excludePackages.toSet(), stored.excludePackages.toSet())
        assertEquals(true, stored.ruBypassRequested)
    }

    @Test
    fun removesOptionsThatTheNewConnectionDoesNotHave() {
        store.write(snapshot())

        store.write(snapshot().copy(awgConfig = null, xrayConfig = null))

        val stored = requireNotNull(store.read())
        assertNull(stored.awgConfig)
        assertNull(stored.xrayConfig)
        assertFalse("a stale AWG config must not survive", prefs.hasRaw("awg_config"))
        assertFalse("a stale Xray config must not survive", prefs.hasRaw("xrayConfig"))
    }

    @Test
    fun replacesPackageListsInsteadOfMergingThem() {
        store.write(
            snapshot().copy(includePackages = listOf("a", "b"), excludePackages = listOf("c")),
        )

        store.write(
            snapshot().copy(includePackages = listOf("d"), excludePackages = emptyList()),
        )

        val stored = requireNotNull(store.read())
        assertEquals(setOf("d"), stored.includePackages.toSet())
        assertTrue(stored.excludePackages.isEmpty())
    }

    @Test
    fun recordsExplicitFalseForTheRuBypass() {
        store.write(snapshot().copy(ruBypassRequested = false))

        assertEquals(false, prefs.raw("ru_bypass_requested"))
        assertEquals(false, requireNotNull(store.read()).ruBypassRequested)
    }

    @Test
    fun doesNotInventRuBypassMetadataForLegacyConnections() {
        // Connections saved before the RU metadata existed stay distinguishable from an
        // explicit "false", so a later quick start keeps asking the profile default.
        store.write(snapshot().copy(ruBypassRequested = null))

        assertFalse(prefs.hasRaw("ru_bypass_requested"))
        assertNull(requireNotNull(store.read()).ruBypassRequested)
    }

    @Test
    fun keepsTheStoredRuBypassWhenTheAttemptDoesNotKnowIt() {
        store.write(snapshot().copy(ruBypassRequested = true))

        store.write(snapshot().copy(ruBypassRequested = null))

        assertEquals(true, prefs.raw("ru_bypass_requested"))
        assertEquals(true, requireNotNull(store.read()).ruBypassRequested)
    }

    @Test
    fun readsNoConnectionWithoutAConfig() {
        assertNull(store.read())

        store.write(snapshot().copy(config = "  "))

        assertNull(store.read())
    }

    @Test
    fun readsBlankStoredProfileNameAsTheUniGateDefault() {
        store.write(snapshot().copy(profileName = " "))

        assertEquals("UniGate", requireNotNull(store.read()).profileName)
    }

    @Test
    fun reportsARejectedCommit() {
        prefs.failCommit = true

        assertFalse(store.write(snapshot()))
        assertNull("a rejected commit must not look saved", store.read())
    }

    private fun snapshot() = VpnConnectionSnapshot(
        config = """{"outbounds":[{"type":"direct","tag":"direct"}]}""",
        awgConfig = "[Interface]\nPrivateKey = test",
        xrayConfig = """{"outbounds":[]}""",
        profileName = "Test profile",
        includePackages = listOf("org.example.chat"),
        excludePackages = listOf("org.example.bank"),
        ruBypassRequested = true,
    )
}
