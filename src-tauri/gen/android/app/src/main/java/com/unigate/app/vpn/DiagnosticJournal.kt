package com.unigate.app.vpn

import java.io.File

internal class DiagnosticJournal(
    private val file: File,
    private val maxBytes: Int = 1_048_576,
    private val clock: () -> Long = System::currentTimeMillis,
    private val replace: (File, File) -> Unit,
) {
    @Synchronized
    fun record(event: String, timestamp: Long = clock()) {
        runCatching { update("$timestamp $event") }
    }

    @Synchronized
    fun snapshot(): String = update(null)

    private fun update(event: String?): String {
        val now = clock()
        val previous = if (file.exists()) file.readText() else ""
        val records = ArrayDeque<String>()
        var bytes = 0
        val lines = previous.lineSequence() + listOfNotNull(event)
        for (line in lines) {
            val timestamp = line.substringBefore(' ').toLongOrNull() ?: continue
            if (timestamp <= now - 86_400_000 || timestamp > now) continue
            val record = "$line\n"
            records.addLast(record)
            bytes += record.toByteArray().size
            while (bytes > maxBytes) bytes -= records.removeFirst().toByteArray().size
        }
        val result = records.joinToString("")
        if (result != previous) {
            val temporary = File(file.parentFile, "${file.name}.tmp")
            try {
                temporary.writeText(result)
                replace(temporary, file)
            } finally {
                temporary.delete()
            }
        }
        return result
    }
}
