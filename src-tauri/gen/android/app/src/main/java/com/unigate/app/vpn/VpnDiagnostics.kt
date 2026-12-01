package com.unigate.app.vpn

import android.content.Context
import android.os.SystemClock
import android.system.Os
import io.nekohasekai.libbox.*
import java.io.File
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

internal object VpnDiagnostics {
    private val worker = ThreadPoolExecutor(
        1, 1, 0, TimeUnit.MILLISECONDS, ArrayBlockingQueue(256),
        ThreadPoolExecutor.AbortPolicy(),
    )
    private var journal: DiagnosticJournal? = null

    @Synchronized
    private fun journal(context: Context): DiagnosticJournal =
        journal ?: DiagnosticJournal(context.noBackupFilesDir.resolve("vpn-diagnostics.log"),
            replace = { source, target -> Os.rename(source.path, target.path) })
            .also { journal = it }

    fun record(context: Context, event: String) {
        val app = context.applicationContext
        val now = System.currentTimeMillis()
        try {
            worker.execute { runCatching { journal(app).record(event, now) } }
        } catch (_: RejectedExecutionException) {
            // Diagnostics must not block a burst of native VPN callbacks.
        }
    }

    fun snapshot(context: Context): String =
        worker.submit<String> { journal(context.applicationContext).snapshot() }.get()

    fun pruneExportsOnStart(context: Context) {
        val app = context.applicationContext
        runCatching { worker.execute { runCatching { pruneExports(app) } } }
    }

    fun pruneExports(context: Context) {
        val cutoff = System.currentTimeMillis() - TimeUnit.HOURS.toMillis(24)
        exportDirectory(context).listFiles()?.filter { it.lastModified() <= cutoff }
            ?.forEach { it.delete() }
    }

    fun exportDirectory(context: Context) = File(context.cacheDir, "vpn-diagnostics-exports")
}

internal class VpnDiagnosticObserver(
    private val context: Context,
    private val onFailure: () -> Unit,
) : CommandClientHandler {
    private val closed = AtomicBoolean()
    private var counters: TrafficCounters? = null
    private val lastFailures = mutableMapOf<EngineFailure, Long>()

    override fun writeLogs(messageList: LogIterator) {
        while (!closed.get() && messageList.hasNext()) {
            val failure = engineFailure(messageList.next().message) ?: continue
            val now = SystemClock.elapsedRealtime()
            val previous = lastFailures[failure]
            if (previous == null || now - previous >= 30_000) {
                lastFailures[failure] = now
                VpnDiagnostics.record(context, "engine_error category=${failure.name.lowercase()}")
            }
        }
    }

    override fun writeStatus(message: StatusMessage) {
        if (closed.get()) return
        if (!message.trafficAvailable || message.uplinkTotal < 0 || message.downlinkTotal < 0) {
            if (counters != null) VpnDiagnostics.record(context, "traffic_unavailable")
            counters = null
            return
        }
        val next = TrafficCounters(message.uplinkTotal, message.downlinkTotal)
        val delta = next.deltaFrom(counters)
        if (delta != null) VpnDiagnostics.record(context, "traffic up_bytes=${delta.up} down_bytes=${delta.down}")
        else if (counters != null) VpnDiagnostics.record(context, "traffic_counter_reset")
        counters = next
    }

    fun close() { closed.set(true) }

    override fun connected() {
        if (!closed.get()) VpnDiagnostics.record(context, "diagnostics_connected")
    }

    override fun disconnected(message: String?) {
        if (closed.compareAndSet(false, true)) onFailure()
    }
    override fun clearLogs() = Unit
    override fun setDefaultLogLevel(level: Int) = Unit
    override fun initializeClashMode(modeList: StringIterator?, currentMode: String?) = Unit
    override fun updateClashMode(newMode: String?) = Unit
    override fun writeConnectionEvents(events: ConnectionEvents?) = Unit
    override fun writeGroups(message: OutboundGroupIterator?) = Unit
    override fun writeOutbounds(message: OutboundGroupItemIterator?) = Unit
}
