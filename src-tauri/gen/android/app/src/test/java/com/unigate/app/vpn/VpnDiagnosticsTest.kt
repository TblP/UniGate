package com.unigate.app.vpn

import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import kotlin.concurrent.thread
import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.nio.file.StandardCopyOption

class VpnDiagnosticsTest {
    @get:Rule val folder = TemporaryFolder()

    private fun replace(source: File, target: File) {
        Files.move(source.toPath(), target.toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING)
    }

    @Test fun expiresRecordsOnRead() {
        var now = 0L
        val journal = DiagnosticJournal(folder.root.resolve("journal"), clock = { now }, replace = ::replace)
        journal.record("old")
        now = 86_400_000
        journal.record("new")
        now++
        assertEquals("86400000 new\n", journal.snapshot())
    }

    @Test fun discardsOldestRecordsByUtf8Size() {
        val journal = DiagnosticJournal(folder.root.resolve("journal"), maxBytes = 10, clock = { 0 }, replace = ::replace)
        journal.record("old")
        journal.record("яя")
        assertEquals("0 яя\n", journal.snapshot())
    }

    @Test fun serializesConcurrentWrites() {
        val journal = DiagnosticJournal(folder.root.resolve("journal"), clock = { 0 }, replace = ::replace)
        val workers = (1..16).map { number -> thread { journal.record("event_$number") } }
        workers.forEach { it.join() }
        assertEquals((1..16).map { "0 event_$it" }.toSet(), journal.snapshot().lineSequence().filter { it.isNotBlank() }.toSet())
    }

    @Test fun storageFailureDoesNotEscape() {
        val journal = DiagnosticJournal(folder.newFile().resolve("journal"), clock = { 0 }, replace = ::replace)
        journal.record("event")
        val broken = DiagnosticJournal(folder.newFolder(), clock = { 0 }, replace = ::replace)
        assertThrows(IOException::class.java) { broken.snapshot() }
    }
}
