package com.unigate.app.vpn

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Test

class VpnConnectionPersistenceTest {
    private val lastGood = VpnConnectionSnapshot(
        config = """{"outbounds":[{"type":"socks","tag":"proxy","server":"old"}]}""",
        awgConfig = null,
        xrayConfig = null,
        profileName = "Old profile",
        includePackages = listOf("org.example.chat"),
        excludePackages = emptyList(),
        ruBypassRequested = true,
    )

    private val replacement = VpnConnectionSnapshot(
        config = """{"outbounds":[{"type":"socks","tag":"proxy","server":"new"}]}""",
        awgConfig = null,
        xrayConfig = null,
        profileName = "New profile",
        includePackages = listOf("org.example.radio"),
        excludePackages = emptyList(),
        ruBypassRequested = false,
    )

    @Test
    fun beginningAStartAttemptDoesNotTouchTheStoredConnection() {
        val store = RecordingStore(lastGood)
        val persistence = VpnConnectionPersistence(store)

        persistence.begin(replacement)

        assertEquals("an unconfirmed attempt must not replace the record", lastGood, store.stored)
        assertEquals(0, store.writes)
    }

    @Test
    fun failedAttemptKeepsTheLastGoodConnectionForQuickAndStickyRestore() {
        val store = RecordingStore(lastGood)
        val persistence = VpnConnectionPersistence(store)

        val attempt = persistence.begin(replacement)
        attempt.failed()

        assertEquals(lastGood, store.stored)
        assertEquals(0, store.writes)
        assertEquals("a late success must not resurrect a failed attempt", VpnConnectionPersistence.Outcome.Unchanged, attempt.started())
        assertEquals(lastGood, store.stored)
    }

    @Test
    fun startedAttemptRecordsTheConnectionItActuallyStarted() {
        val store = RecordingStore(lastGood)
        val persistence = VpnConnectionPersistence(store)

        val outcome = persistence.begin(replacement).started()

        assertEquals(VpnConnectionPersistence.Outcome.Saved, outcome)
        assertEquals(replacement, store.stored)
        assertEquals(1, store.writes)
    }

    @Test
    fun recordingTheSameAttemptTwiceWritesOnce() {
        val store = RecordingStore(lastGood)
        val attempt = VpnConnectionPersistence(store).begin(replacement)

        assertEquals(VpnConnectionPersistence.Outcome.Saved, attempt.started())
        assertEquals(VpnConnectionPersistence.Outcome.Saved, attempt.started())

        assertEquals(1, store.writes)
    }

    @Test
    fun stickyRestoreWithTheSameConnectionIsNotRewritten() {
        val store = RecordingStore(lastGood, writesRejected = true)

        val outcome = VpnConnectionPersistence(store).begin(lastGood).started()

        assertEquals(VpnConnectionPersistence.Outcome.Unchanged, outcome)
        assertEquals(0, store.writes)
    }

    @Test
    fun packageOrderFromPreferencesDoesNotTriggerARewrite() {
        // SharedPreferences returns the selected packages as an unordered set, so an
        // otherwise identical restore must not look like a different connection.
        val stored = lastGood.copy(includePackages = listOf("org.example.chat", "org.example.radio"))
        val store = RecordingStore(stored, writesRejected = true)

        val outcome = VpnConnectionPersistence(store)
            .begin(stored.copy(includePackages = listOf("org.example.radio", "org.example.chat")))
            .started()

        assertEquals(VpnConnectionPersistence.Outcome.Unchanged, outcome)
        assertEquals(0, store.writes)
    }

    @Test
    fun legacyConnectionWithoutRuMetadataStaysUnchangedOnRestore() {
        val legacy = lastGood.copy(ruBypassRequested = null)
        val prefs = FakeSharedPreferences()
        val store = SharedPreferencesVpnConnectionStore(prefs)

        store.write(legacy)
        val restored = requireNotNull(store.read())
        val outcome = VpnConnectionPersistence(store).begin(restored).started()

        assertEquals(VpnConnectionPersistence.Outcome.Unchanged, outcome)
        assertNull(requireNotNull(store.read()).ruBypassRequested)
        assertFalse("legacy metadata must stay absent", prefs.hasRaw("ru_bypass_requested"))
    }

    @Test
    fun explicitRuBypassChoiceIsRecordedForTheNextQuickStart() {
        val prefs = FakeSharedPreferences()
        val store = SharedPreferencesVpnConnectionStore(prefs)

        store.write(lastGood.copy(ruBypassRequested = null))
        val outcome = VpnConnectionPersistence(store)
            .begin(replacement.copy(ruBypassRequested = false))
            .started()

        assertEquals(VpnConnectionPersistence.Outcome.Saved, outcome)
        assertEquals(false, requireNotNull(store.read()).ruBypassRequested)
    }

    @Test
    fun persistenceFailureIsReportedSeparatelyAndNeverThrown() {
        val store = RecordingStore(lastGood, failure = IllegalStateException("disk is full"))
        val reasons = mutableListOf<String>()

        val outcome = VpnConnectionPersistence(store, onFailure = reasons::add)
            .begin(replacement)
            .started()

        assertEquals(VpnConnectionPersistence.Outcome.Failed("IllegalStateException"), outcome)
        assertEquals(listOf("IllegalStateException"), reasons)
        assertEquals("the previously usable record must survive", lastGood, store.stored)
    }

    @Test
    fun rejectedWriteIsReportedAsAFailureAndKeepsThePreviousRecord() {
        val store = RecordingStore(lastGood, writesRejected = true)

        val outcome = VpnConnectionPersistence(store).begin(replacement).started()

        assertEquals(VpnConnectionPersistence.Outcome.Failed("write_rejected"), outcome)
        assertEquals(lastGood, store.stored)
    }

    @Test
    fun unreadablePreviousRecordStillAllowsARecordToBeWritten() {
        val store = RecordingStore(lastGood, readFailure = IllegalStateException("corrupt"))
        val attempt = VpnConnectionPersistence(store).begin(replacement)

        assertEquals(VpnConnectionPersistence.Outcome.Saved, attempt.started())
        assertEquals(replacement, store.stored)
    }

    private class RecordingStore(
        initial: VpnConnectionSnapshot?,
        var failure: Exception? = null,
        var readFailure: Exception? = null,
        private val writesRejected: Boolean = false,
    ) : VpnConnectionStore {
        var stored: VpnConnectionSnapshot? = initial
        var writes = 0
            private set

        override fun read(): VpnConnectionSnapshot? {
            readFailure?.let { throw it }
            return stored
        }

        override fun write(snapshot: VpnConnectionSnapshot): Boolean {
            writes += 1
            failure?.let { throw it }
            if (writesRejected) return false
            stored = snapshot
            return true
        }
    }
}
