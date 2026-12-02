package com.unigate.app.vpn

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager.NameNotFoundException
import android.net.ConnectivityManager
import android.net.IpPrefix
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.VpnService
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.system.OsConstants
import android.util.Log
import androidx.core.app.NotificationCompat
import com.unigate.app.MainActivity
import com.unigate.app.R
import io.nekohasekai.awgshim.Awgshim
import io.nekohasekai.awgshim.Protector
import io.nekohasekai.xraybridge.Protector as XrayProtector
import io.nekohasekai.xraybridge.Xraybridge
import io.nekohasekai.libbox.BridgeOptions
import io.nekohasekai.libbox.BridgeSession
import io.nekohasekai.libbox.CommandServer
import io.nekohasekai.libbox.CommandServerHandler
import io.nekohasekai.libbox.ConnectionOwner
import io.nekohasekai.libbox.InterfaceUpdateListener
import io.nekohasekai.libbox.Libbox
import io.nekohasekai.libbox.LocalDNSTransport
import io.nekohasekai.libbox.NeighborUpdateListener
import io.nekohasekai.libbox.NetworkInterfaceIterator
import io.nekohasekai.libbox.Notification
import io.nekohasekai.libbox.OverrideOptions
import io.nekohasekai.libbox.PlatformInterface
import io.nekohasekai.libbox.PlatformUser
import io.nekohasekai.libbox.SetupOptions
import io.nekohasekai.libbox.ShellSession
import io.nekohasekai.libbox.StringIterator
import io.nekohasekai.libbox.SystemProxyStatus
import io.nekohasekai.libbox.TunOptions
import io.nekohasekai.libbox.WIFIState
import java.net.Inet6Address
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.NetworkInterface
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import io.nekohasekai.libbox.NetworkInterface as LibboxNetworkInterface

class UniGateVpnService : VpnService(), PlatformInterface, CommandServerHandler {
    companion object {
        const val ACTION_START = "com.unigate.app.vpn.START"
        const val ACTION_STOP = "com.unigate.app.vpn.STOP"
        const val EXTRA_CONFIG = "config"
        const val EXTRA_AWG_CONFIG = "awgConfig"
        const val EXTRA_XRAY_CONFIG = "xrayConfig"
        const val EXTRA_PROFILE_NAME = "profileName"
        const val EXTRA_INCLUDE_PACKAGES = "includePackages"
        const val EXTRA_RU_BYPASS = "ruBypassRequested"
        const val EXTRA_DIAGNOSTIC_QUICK_START = "diagnosticQuickStart"
        const val EXTRA_EXCLUDE_PACKAGES = "excludePackages"
        const val EXTRA_START_TOKEN = "startToken"
        const val EXTRA_STOP_TOKEN = "stopToken"

        private const val CHANNEL_ID = "unigate_vpn"
        private const val NOTIFICATION_ID = 1
        private val libboxReady = AtomicBoolean(false)
        private val startRegistry = VpnStartRegistry()

        /**
         * Stop requests carry their own token so a normal stop resolves only after the
         * service really finished tearing the core down. The outcome type is reused:
         * `Succeeded` means "teardown confirmed", a failure means "not confirmed".
         */
        private val stopRegistry = VpnStartRegistry()
        @Volatile
        private var liveState = VpnQuickControl.State.OFF

        @Volatile
        private var trafficSecret: String? = null

        fun runtimeState(): VpnQuickControl.State = liveState

        fun clashApiSecret(): String? = trafficSecret

        fun beginStart(): Long = startRegistry.begin()

        /**
         * Awaits [token] until the core reports its outcome. On timeout the token is
         * abandoned atomically: the native attempt that is still starting must not
         * publish `ON` or persist its snapshot afterwards, so the caller's rejection and
         * the native state cannot disagree.
         */
        fun awaitStart(context: Context, token: Long, timeoutMillis: Long): String? =
            when (val outcome = startRegistry.awaitOrAbandon(token, timeoutMillis)) {
                VpnStartOutcome.Succeeded -> null
                is VpnStartOutcome.Failed -> outcome.error
                VpnStartOutcome.Superseded ->
                    UiLanguage.text(context, com.unigate.app.R.string.vpn_replaced)
                VpnStartOutcome.TimedOut ->
                    UiLanguage.text(context, com.unigate.app.R.string.vpn_timeout, timeoutMillis / 1000)
            }

        /**
         * Settles [token] with [error]. Returns `false` when the waiting caller abandoned
         * the token: the attempt must then not publish anything (it is torn down instead).
         */
        private fun finishStart(token: Long, error: String?): Boolean {
            if (!startRegistry.claimOutcome(token)) return false
            startRegistry.publishOutcome(token, error)
            return true
        }

        fun beginStop(): Long = stopRegistry.begin()

        /**
         * True only when the teardown for [token] actually finished. A timeout, an
         * evicted token or a newer start that replaced the session are all "not
         * confirmed": the caller must not report the VPN as disconnected.
         */
        fun awaitStop(token: Long, timeoutMillis: Long): Boolean =
            stopRegistry.await(token, timeoutMillis) == VpnStartOutcome.Succeeded

        private fun finishStop(token: Long, confirmed: Boolean) =
            stopRegistry.finish(token, if (confirmed) null else STOP_UNCONFIRMED)

        private const val STOP_UNCONFIRMED = "unconfirmed"
    }

    private val connectivity by lazy {
        getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
    }
    private var commandServer: CommandServer? = null
    @Volatile
    private var requireAllowedPackages = false
    private var diagnostics: Pair<io.nekohasekai.libbox.CommandClient, VpnDiagnosticObserver>? = null
    private val diagnosticHandler = Handler(Looper.getMainLooper())

    /**
     * Serializes diagnostics installation with [closeCore]. A dedicated lock keeps the
     * service instance free: a close on the core worker must never wait for a monitor
     * that an unrelated platform callback may hold.
     */
    private val diagnosticsLock = Any()
    private var tunnel: ParcelFileDescriptor? = null
    private val defaultInterfaceSlot =
        DefaultInterfaceSessionSlot<InterfaceUpdateListener, DefaultInterfaceMonitor<Network>>()
    @Volatile
    private var profileName = "UniGate"

    /** Last start command Android delivered; used to scope `stopSelf` to its session. */
    @Volatile
    private var lastStartId = 0

    /**
     * One serialized lane for opening and closing the core. libbox start/close calls can
     * block for tens of seconds; they run only here, while the Android main thread and
     * libbox callbacks just enqueue and never wait for this worker.
     */
    private val coreExecutor: ExecutorService = Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "unigate-vpn-core").apply { isDaemon = true }
    }
    private val core = VpnCoreLifecycle<CoreStartRequest>(
        executor = coreExecutor,
        open = { request -> openCore(request) },
        close = { closeCore() },
        onOpened = { request -> onCoreOpened(request) },
        onFailed = { request, failure -> onCoreFailed(request, failure) },
        onSuperseded = { request -> onCoreSuperseded(request) },
    )

    private val lastGoodConnection by lazy {
        VpnConnectionPersistence(
            store = SharedPreferencesVpnConnectionStore(this),
            onFailure = { reason ->
                // The tunnel is up; only the replay record is stale. Keep the two
                // outcomes separate so a disk problem never looks like a VPN failure.
                VpnDiagnostics.record(this, "vpn_connection_not_saved reason=$reason")
            },
        )
    }

    override fun onBind(intent: Intent): IBinder? = super.onBind(intent)

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        lastStartId = startId
        if (intent?.action == ACTION_STOP) {
            VpnDiagnostics.record(this, "vpn_stop_requested")
            VpnQuickControl.setShouldReconnect(this, false)
            // Enqueue the teardown; the main thread never waits for the core worker.
            stopCoreAndService(intent.getLongExtra(EXTRA_STOP_TOKEN, 0L), startId)
            return START_NOT_STICKY
        }

        val explicitConfig = intent?.getStringExtra(EXTRA_CONFIG)
        val explicitAwgConfig = intent?.getStringExtra(EXTRA_AWG_CONFIG)
        val alwaysOnRequested = intent?.action == SERVICE_INTERFACE ||
            (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && isAlwaysOn)
        val restoreRequested = VpnStartPolicy.shouldRestore(
            explicitConfig = explicitConfig,
            reconnectRequested = VpnQuickControl.shouldReconnect(this),
            alwaysOn = alwaysOnRequested,
        )
        val saved = if (restoreRequested) VpnQuickControl.savedConnection(this) else null
        val config = explicitConfig?.takeIf { it.isNotBlank() } ?: saved?.config
        val startSource = when {
            saved != null -> if (alwaysOnRequested) "always_on" else "system_restore"
            intent?.getBooleanExtra(EXTRA_DIAGNOSTIC_QUICK_START, false) == true -> "quick_control"
            else -> "app"
        }
        val ruRequested = if (intent?.hasExtra(EXTRA_RU_BYPASS) == true) {
            intent.getBooleanExtra(EXTRA_RU_BYPASS, false)
        } else saved?.ruBypassRequested
        val xrayConfig = if (explicitConfig != null) {
            intent?.getStringExtra(EXTRA_XRAY_CONFIG)
        } else {
            saved?.xrayConfig
        }
        val awgConfig = if (explicitConfig != null) {
            explicitAwgConfig?.takeIf { it.isNotBlank() }
        } else {
            saved?.awgConfig
        }
        if (config.isNullOrBlank()) {
            if (restoreRequested) VpnDiagnostics.record(this, "vpn_restore_skipped reason=no_saved_config")
            liveState = VpnQuickControl.State.OFF
            VpnQuickControl.setState(this, VpnQuickControl.State.OFF)
            stopSelf(startId)
            return START_NOT_STICKY
        }

        // Captured once: a newer start may replace the field while this attempt is still
        // running, and the recorded connection must describe this attempt only.
        val activeProfileName = intent?.getStringExtra(EXTRA_PROFILE_NAME)
            .orEmpty()
            .ifBlank { saved?.profileName ?: SharedPreferencesVpnConnectionStore.DEFAULT_PROFILE }
        profileName = activeProfileName
        liveState = VpnQuickControl.State.CONNECTING
        VpnQuickControl.setState(this, VpnQuickControl.State.CONNECTING)
        showForeground(
            UiLanguage.text(this, com.unigate.app.R.string.vpn_connecting),
            activeProfileName,
        )
        val startToken = intent?.getLongExtra(EXTRA_START_TOKEN, 0L) ?: 0L
        val includePackages =
            intent?.getStringArrayListExtra(EXTRA_INCLUDE_PACKAGES) ?: saved?.includePackages.orEmpty()
        val excludePackages =
            intent?.getStringArrayListExtra(EXTRA_EXCLUDE_PACKAGES) ?: saved?.excludePackages.orEmpty()
        // Exactly what this attempt runs, frozen before any thread sees it.
        val startedConnection = VpnConnectionSnapshot(
            config = config,
            awgConfig = awgConfig,
            xrayConfig = xrayConfig,
            profileName = activeProfileName,
            includePackages = includePackages,
            excludePackages = excludePackages,
            ruBypassRequested = ruRequested,
        )
        VpnQuickControl.setShouldReconnect(this, true)
        val request = CoreStartRequest(
            config = config,
            awgConfig = awgConfig,
            xrayConfig = xrayConfig,
            includePackages = includePackages,
            excludePackages = excludePackages,
            ruRequested = ruRequested,
            profileName = activeProfileName,
            startToken = startToken,
            startId = startId,
            source = startSource,
            snapshot = startedConnection,
        )
        // The attempt identity is captured before the worker can run this request, so an
        // abandoned (timed-out) start can be torn down without touching a newer attempt.
        core.submit(request) { attempt -> request.attempt = attempt }
        return START_STICKY
    }

    private fun Throwable.diagnosticMessage(): String {
        var current = this
        var depth = 0
        while (depth < 8) {
            val next = current.cause ?: break
            if (next === current) break
            current = next
            depth += 1
        }
        val message = current.message?.takeIf { it.isNotBlank() }
        return if (message == null) current.javaClass.simpleName
        else "${current.javaClass.simpleName}: $message"
    }

    /**
     * Establishes the core for one attempt. Runs on the core worker only, after the
     * lifecycle already tore down the previous attempt.
     */
    private fun openCore(request: CoreStartRequest) {
        val pendingConnection = lastGoodConnection.begin(request.snapshot)
        request.pending = pendingConnection
        VpnDiagnostics.pruneExportsOnStart(this)
        VpnDiagnostics.record(this, "vpn_start source=${request.source}")
        profileName = request.profileName
        requireAllowedPackages = request.includePackages.isNotEmpty()
        val checkedPackages = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            request.includePackages
        } else {
            emptyList()
        }
        val localConfig = VpnLocalConfig.prepare(
            request.config,
            !request.awgConfig.isNullOrBlank(),
            checkedPackages,
        )
        runCatching { ruDiagnostic(localConfig.json, request.ruRequested) }.onSuccess {
            VpnDiagnostics.record(this, it)
        }
        if (!request.xrayConfig.isNullOrBlank()) {
            Xraybridge.start(request.xrayConfig, object : XrayProtector {
                override fun protect(fd: Long): Boolean =
                    fd in 0..Int.MAX_VALUE.toLong() && this@UniGateVpnService.protect(fd.toInt())
            })
        }
        if (!request.awgConfig.isNullOrBlank()) {
            Awgshim.startAuthenticated(
                request.awgConfig,
                "127.0.0.1:2081",
                requireNotNull(localConfig.awgPassword),
                object : Protector {
                    override fun protect(fd: Long): Boolean =
                        this@UniGateVpnService.protect(fd.toInt())
                },
            )
        }
        setupLibbox()

        val server = CommandServer(this, this)
        commandServer = server
        server.start()
        val overrideOptions = OverrideOptions().apply {
            if (request.includePackages.isNotEmpty()) {
                includePackage = ListStringIterator(request.includePackages)
            } else if (request.excludePackages.isNotEmpty()) {
                excludePackage = ListStringIterator(request.excludePackages)
            }
        }
        server.startOrReloadService(localConfig.json, overrideOptions)
        trafficSecret = localConfig.clashSecret
        startDiagnostics(server)
    }

    private fun onCoreOpened(request: CoreStartRequest) {
        // Claim the start token before persisting or publishing anything: if the waiting
        // UI already timed out, this attempt was abandoned and must not become the new
        // last-good connection. A newer attempt is never cancelled by this cleanup.
        if (!startRegistry.claimOutcome(request.startToken)) {
            VpnDiagnostics.record(this, "vpn_start_abandoned")
            request.pending?.failed()
            core.closeAbandoned(request.attempt) { replaced, closed ->
                if (!replaced) releaseService(request.startId)
                if (!closed) VpnDiagnostics.record(this, "vpn_core_close_incomplete")
            }
            return
        }
        try {
            VpnDiagnostics.record(this, "vpn_started")
            // The core is up, so this attempt is the new last-good connection. Record it
            // before the start token is released: whoever awaits the start must not
            // observe a success that is not replayable yet.
            val recorded = request.pending?.started()
            if (recorded is VpnConnectionPersistence.Outcome.Failed) {
                // Reported, not fatal: the VPN itself is working.
                Log.w("UniGateVpnService", "last good connection not saved: ${recorded.reason}")
            }
            liveState = VpnQuickControl.State.ON
            VpnQuickControl.setState(this, VpnQuickControl.State.ON)
            showForeground(
                UiLanguage.text(this, com.unigate.app.R.string.vpn_connected),
                request.profileName,
            )
        } finally {
            // The token is settled only after the success is replayable and visible.
            startRegistry.publishOutcome(request.startToken, null)
        }
    }

    private fun onCoreFailed(request: CoreStartRequest, failure: Throwable) {
        request.pending?.failed()
        val error = failure.diagnosticMessage()
        val category = engineFailure(error)?.name?.lowercase() ?: "startup"
        VpnDiagnostics.record(this, "vpn_start_failed category=$category")
        Log.e("UniGateVpnService", "VPN startup failed", failure)
        val reported = finishStart(request.startToken, error)
        // The lifecycle already closed this attempt's partial core. Publish the failure and
        // release the service only if this attempt still owns the session: a newer start
        // submitted while that close was blocked must not be cancelled or overwritten.
        core.releaseFailed { replaced ->
            if (replaced) return@releaseFailed
            if (reported) {
                showForeground(
                    UiLanguage.text(this, com.unigate.app.R.string.vpn_error, error),
                    request.profileName,
                )
            }
            releaseService(request.startId)
        }
    }

    private fun onCoreSuperseded(request: CoreStartRequest) {
        request.pending?.failed()
        finishStart(request.startToken, UiLanguage.text(this, R.string.vpn_replaced))
    }

    /**
     * Enqueues a teardown and, once it really finished, releases the service.
     *
     * [token] belongs to a waiting stop request (0 when nobody waits). [startId] is the
     * start command whose session is being stopped. Completion runs on the core worker; a
     * newer start that already reserved the session (or whose start command is newer) is
     * never reported as stopped and never has its state, notification or service removed.
     * A teardown whose close reported an incomplete result — or any earlier teardown that
     * is still unresolved — is never confirmed, even when this stop had nothing to close.
     */
    private fun stopCoreAndService(token: Long, startId: Int = 0) {
        core.requestStop { replaced, confirmed ->
            val released = !replaced && releaseService(startId)
            finishStop(token, released && confirmed)
            if (!confirmed) {
                // The best-effort close left at least one resource unreleased (or an
                // earlier teardown is still unresolved): the service is still released,
                // but the stop stays unconfirmed.
                VpnDiagnostics.record(this, "vpn_stop_close_incomplete")
            }
        }
    }

    /**
     * Publishes a completed teardown and releases the service, unless Android already
     * delivered a newer start command: its [startId] is newer, and that session owns the
     * state, the notification and the service. Returns whether this session was released.
     */
    private fun releaseService(startId: Int): Boolean {
        val stopped = if (startId > 0) {
            stopSelfResult(startId)
        } else {
            stopSelf()
            true
        }
        if (!stopped) return false
        VpnQuickControl.setShouldReconnect(this, false)
        liveState = VpnQuickControl.State.OFF
        VpnQuickControl.setState(this, VpnQuickControl.State.OFF)
        stopForeground(STOP_FOREGROUND_REMOVE)
        return true
    }

    private fun startDiagnostics(server: CommandServer, attempt: Int = 0) {
        Thread {
            fun unavailable() {
                VpnDiagnostics.record(this, "diagnostics_stream_unavailable")
                if (attempt < 3) {
                    diagnosticHandler.postDelayed(
                        { startDiagnostics(server, attempt + 1) },
                        2_000L shl attempt,
                    )
                }
            }
            val observer = VpnDiagnosticObserver(applicationContext, ::unavailable)
            val client = io.nekohasekai.libbox.CommandClient(
                observer,
                io.nekohasekai.libbox.CommandClientOptions().apply {
                    statusInterval = 30_000_000_000L // libbox uses nanoseconds.
                    addCommand(Libbox.CommandStatus)
                    addCommand(Libbox.CommandLog)
                },
            )
            synchronized(diagnosticsLock) {
                if (commandServer !== server) return@Thread
                closeDiagnostics()
                diagnostics = client to observer
            }
            runCatching { client.connect() }.onFailure { observer.disconnected(null) }
            synchronized(diagnosticsLock) {
                if (diagnostics?.first !== client) runCatching { client.disconnect() }
            }
        }.start()
    }

    private fun closeDiagnostics() {
        diagnostics?.let { (client, observer) ->
            observer.close()
            runCatching { client.disconnect() }
        }
        diagnostics = null
    }

    private fun setupLibbox() {
        if (libboxReady.compareAndSet(false, true)) {
            Libbox.setup(
                SetupOptions().apply {
                    basePath = filesDir.absolutePath
                    workingPath = filesDir.absolutePath
                    tempPath = cacheDir.absolutePath
                    fixAndroidStack = true
                    logMaxLines = 500
                },
            )
        }
    }

    private fun showForeground(text: String, name: String) {
        val manager = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            manager.createNotificationChannel(
                NotificationChannel(
                    CHANNEL_ID,
                    "UniGate VPN",
                    NotificationManager.IMPORTANCE_LOW,
                ),
            )
        }
        val pendingIntent = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val notification = NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.mipmap.ic_launcher)
            .setContentTitle(name)
            .setContentText(text)
            .setContentIntent(pendingIntent)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .build()
        startForeground(NOTIFICATION_ID, notification)
    }

    /**
     * Closes the core the lifecycle currently owns. Runs on the core worker only: it is
     * never called while a newer attempt may already own the core, and a reentrant call
     * (libbox `serviceStop()` during `closeService()`) is queued behind this one instead
     * of closing the same server again.
     *
     * Every resource is released independently: one throwing step must not skip the
     * remaining cleanup, and the references are reset even then so the next attempt (or
     * stop) cannot reuse a dead server or descriptor. Returns `false` when at least one
     * step failed, which makes the stop unconfirmed.
     *
     * `synchronized(diagnosticsLock)` keeps the short diagnostics-installation sections
     * of [startDiagnostics] from installing a client for a server that is being closed.
     */
    private fun closeCore(): Boolean = synchronized(diagnosticsLock) {
        var complete = true

        fun step(action: () -> Unit) {
            if (runCatching(action).isFailure) complete = false
        }

        trafficSecret = null
        step { defaultInterfaceSlot.fenceAll()?.stop(clearUnderlying = true) }
        step { closeDiagnostics() }
        if (commandServer != null || tunnel != null) VpnDiagnostics.record(this, "vpn_core_closing")
        step { commandServer?.closeService() }
        step { commandServer?.close() }
        step { Awgshim.stop() }
        step { Xraybridge.stop() }
        step { tunnel?.close() }
        commandServer = null
        tunnel = null
        if (!complete) VpnDiagnostics.record(this, "vpn_core_close_failed")
        complete
    }

    override fun onDestroy() {
        VpnDiagnostics.record(this, "vpn_service_destroyed")
        // Invalidate a start that may still be blocked and queue the teardown; the main
        // thread must not wait for libbox. `shutdown()` drains queued tasks afterwards.
        core.shutdown()
        coreExecutor.shutdown()
        liveState = VpnQuickControl.State.OFF
        VpnQuickControl.setState(this, VpnQuickControl.State.OFF)
        super.onDestroy()
    }

    override fun onRevoke() {
        VpnDiagnostics.record(this, "vpn_permission_revoked")
        VpnQuickControl.setShouldReconnect(this, false)
        stopCoreAndService(0L, lastStartId)
        super.onRevoke()
    }

    override fun openTun(options: TunOptions): Int {
        if (prepare(this) != null) {
            error("Android VPN permission is missing")
        }
        val builder = Builder()
            .setSession(profileName)
            .setMtu(options.mtu)

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            builder.setMetered(false)
        }
        addAddresses(builder, options.inet4Address)
        addAddresses(builder, options.inet6Address)

        if (options.autoRoute) {
            // 1.14: getDNSServerAddress() отдаёт StringIterator вместо одного
            // адреса (у tun теперь может быть несколько DNS, см. dns_mode).
            val dnsServers = options.dnsServerAddress
            while (dnsServers != null && dnsServers.hasNext()) {
                val dns = dnsServers.next()
                if (!dns.isNullOrBlank()) {
                    builder.addDnsServer(dns)
                }
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                if (!addRoutes(builder, options.inet4RouteAddress) &&
                    options.inet4Address.hasNext()
                ) {
                    builder.addRoute("0.0.0.0", 0)
                }
                if (!addRoutes(builder, options.inet6RouteAddress) &&
                    options.inet6Address.hasNext()
                ) {
                    builder.addRoute("::", 0)
                }
                addExcludedRoutes(builder, options.inet4RouteExcludeAddress)
                addExcludedRoutes(builder, options.inet6RouteExcludeAddress)
            } else {
                // libbox expands include/exclude rules into non-overlapping
                // ranges on Android versions that lack VpnService.excludeRoute.
                addRoutes(builder, options.inet4RouteRange)
                addRoutes(builder, options.inet6RouteRange)
            }
        }

        addIncludedPackages(builder, options.includePackage)
        addExcludedPackages(builder, options.excludePackage)

        val descriptor = builder.establish()
            ?: error("Android refused to establish the VPN interface")
        tunnel = descriptor
        VpnDiagnostics.record(this, "tun_opened")
        return descriptor.fd
    }

    private fun addAddresses(builder: Builder, iterator: io.nekohasekai.libbox.RoutePrefixIterator) {
        while (iterator.hasNext()) {
            val prefix = iterator.next()
            builder.addAddress(prefix.address(), prefix.prefix())
        }
    }

    private fun addRoutes(
        builder: Builder,
        iterator: io.nekohasekai.libbox.RoutePrefixIterator,
    ): Boolean {
        var added = false
        while (iterator.hasNext()) {
            val prefix = iterator.next()
            builder.addRoute(prefix.address(), prefix.prefix())
            added = true
        }
        return added
    }

    private fun addExcludedRoutes(
        builder: Builder,
        iterator: io.nekohasekai.libbox.RoutePrefixIterator,
    ) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        while (iterator.hasNext()) {
            val prefix = iterator.next()
            builder.excludeRoute(
                IpPrefix(InetAddress.getByName(prefix.address()), prefix.prefix()),
            )
        }
    }

    private fun addIncludedPackages(builder: Builder, iterator: StringIterator?) {
        var accepted = false
        while (iterator != null && iterator.hasNext()) {
            try {
                builder.addAllowedApplication(iterator.next())
                accepted = true
            } catch (_: NameNotFoundException) {
            }
        }
        check(!requireAllowedPackages || accepted) {
            "Android did not accept any selected VPN application"
        }
    }

    private fun addExcludedPackages(builder: Builder, iterator: StringIterator?) {
        if (iterator == null) return
        while (iterator.hasNext()) {
            try {
                builder.addDisallowedApplication(iterator.next())
            } catch (_: NameNotFoundException) {
            }
        }
    }

    override fun usePlatformAutoDetectInterfaceControl(): Boolean = true
    override fun autoDetectInterfaceControl(fd: Int) {
        // A rejected descriptor must abort the dial in the Go core, never fall through:
        // an unprotected socket would send its traffic back into our own TUN.
        withProtectedSocket(fd, ::protect) {}
    }
    override fun underNetworkExtension(): Boolean = false
    override fun includeAllNetworks(): Boolean = false
    override fun clearDNSCache() = Unit
    override fun localDNSTransport(): LocalDNSTransport? = null
    override fun readWIFIState(): WIFIState? = null

    // sing-box 1.14 расширил PlatformInterface. Заглушки повторяют семантику
    // platformInterfaceStub из libbox: «не поддерживается» там, где Go-стаб
    // возвращает os.ErrInvalid (в Java-биндинге это исключение), и no-op там,
    // где стаб возвращает nil. Всё это — фичи десктопного sing-box (SSH-сервер
    // Tailscale, L3-мост, neighbor-таблица), в Android-клиенте они не нужны.
    override fun cancelNotification(identifier: String?, typeID: Int) = Unit
    override fun registerMyInterface(name: String?) = Unit
    override fun startNeighborMonitor(listener: NeighborUpdateListener?): Unit =
        throw UnsupportedOperationException("neighbor monitor is not supported")
    override fun closeNeighborMonitor(listener: NeighborUpdateListener?) = Unit
    override fun usePlatformShell(): Boolean = false
    override fun checkPlatformShell() = Unit
    override fun openShellSession(
        user: PlatformUser?,
        command: String?,
        environ: StringIterator?,
        term: String?,
        rows: Int,
        cols: Int,
    ): ShellSession = throw UnsupportedOperationException("platform shell is not supported")
    override fun lookupUser(username: String?): PlatformUser =
        throw UnsupportedOperationException("platform user lookup is not supported")
    override fun lookupSFTPServer(): String =
        throw UnsupportedOperationException("sftp server is not supported")
    override fun readSystemSSHHostKey(): String =
        throw UnsupportedOperationException("ssh host key is not supported")
    override fun tailscaleHostname(): String = ""
    override fun usePlatformBridge(): Boolean = false
    override fun createBridge(options: BridgeOptions?): BridgeSession =
        throw UnsupportedOperationException("platform bridge is not supported")
    override fun sendNotification(notification: Notification?) = Unit

    override fun findConnectionOwner(
        ipProtocol: Int,
        sourceAddress: String?,
        sourcePort: Int,
        destinationAddress: String?,
        destinationPort: Int,
    ): ConnectionOwner {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            error("Connection owner lookup requires Android 10")
        }
        val uid = connectivity.getConnectionOwnerUid(
            ipProtocol,
            InetSocketAddress(sourceAddress, sourcePort),
            InetSocketAddress(destinationAddress, destinationPort),
        )
        val packages = if (uid >= 0) packageManager.getPackagesForUid(uid)?.toList().orEmpty() else emptyList()
        return ConnectionOwner().apply {
            userId = uid
            userName = packages.firstOrNull().orEmpty()
            setAndroidPackageNames(ListStringIterator(packages))
        }
    }

    override fun getInterfaces(): NetworkInterfaceIterator {
        val interfaces = NetworkInterface.getNetworkInterfaces().toList().map { network ->
            LibboxNetworkInterface().apply {
                name = network.name
                index = network.index
                mtu = runCatching { network.mtu }.getOrDefault(1500)
                addresses = ListStringIterator(
                    network.interfaceAddresses.map {
                        val host = if (it.address is Inet6Address) {
                            Inet6Address.getByAddress(it.address.address).hostAddress
                        } else {
                            it.address.hostAddress
                        }
                        "$host/${it.networkPrefixLength}"
                    },
                )
                flags = (if (network.isUp) OsConstants.IFF_UP else 0) or
                    (if (network.isLoopback) OsConstants.IFF_LOOPBACK else 0) or
                    (if (network.isPointToPoint) OsConstants.IFF_POINTOPOINT else 0)
                type = Libbox.InterfaceTypeOther
                metered = false
            }
        }
        return ListNetworkInterfaceIterator(interfaces)
    }

    override fun startDefaultInterfaceMonitor(listener: InterfaceUpdateListener) {
        val ticket = defaultInterfaceSlot.beginStart(listener)
        var thread: HandlerThread? = null
        var monitor: DefaultInterfaceMonitor<Network>? = null
        var installed = false
        try {
            val monitorThread = HandlerThread("unigate-default-interface")
            monitorThread.start()
            thread = monitorThread
            val handler = Handler(monitorThread.looper)
            val access = AndroidDefaultInterfaceAccess(ticket.token, listener)
            var callback: ConnectivityManager.NetworkCallback? = null
            val created = DefaultInterfaceMonitor(
                access = access,
                dispatcher = HandlerMonitorDispatcher(handler),
                onTeardown = {
                    callback?.let { runCatching { connectivity.unregisterNetworkCallback(it) } }
                    Unit
                },
                // Best-matching callbacks are authoritative; legacy requestNetwork only
                // offers candidates and must not preempt a healthy system default.
                authoritativeCallbacks = Build.VERSION.SDK_INT >= Build.VERSION_CODES.S,
            )
            monitor = created
            val networkCallback = object : ConnectivityManager.NetworkCallback() {
                override fun onAvailable(network: Network) {
                    created.onAvailable(network)
                }

                override fun onCapabilitiesChanged(
                    network: Network,
                    networkCapabilities: NetworkCapabilities,
                ) {
                    created.onCapabilitiesChanged(network, networkCapabilities.toSnapshot())
                }

                override fun onLinkPropertiesChanged(network: Network, linkProperties: LinkProperties) {
                    created.onLinkPropertiesChanged(network, linkProperties.toSnapshot())
                }

                override fun onLost(network: Network) {
                    created.onLost(network)
                }
            }
            callback = networkCallback

            val request = NetworkRequest.Builder()
                .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_RESTRICTED)
                .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
                .build()

            val install = defaultInterfaceSlot.install(ticket, created)
            if (!install.installed) {
                // Fenced by closeCore or superseded by a newer start.
                created.stop(clearUnderlying = false)
                return
            }
            installed = true
            install.previous?.stop(clearUnderlying = false)

            created.start {
                // requestNetwork(request, callback, handler) exists since API 26. API 24-25
                // use the two-argument overload; the callback methods post onto this handler
                // through DefaultInterfaceMonitor, so ordering stays serial. The best-match
                // overload has existed since API 31 and already targets the handler.
                runCatching {
                    when {
                        Build.VERSION.SDK_INT >= Build.VERSION_CODES.S ->
                            connectivity.registerBestMatchingNetworkCallback(request, networkCallback, handler)
                        Build.VERSION.SDK_INT >= Build.VERSION_CODES.O ->
                            connectivity.requestNetwork(request, networkCallback, handler)
                        else ->
                            connectivity.requestNetwork(request, networkCallback)
                    }
                }.onFailure {
                    VpnDiagnostics.record(this, "underlying_network register=false")
                }
            }
            created.seed()
        } catch (failure: Throwable) {
            defaultInterfaceSlot.abort(ticket)
            if (installed) {
                // Remove this session only if it still owns the slot; a newer start will
                // replace the monitor anyway.
                defaultInterfaceSlot.close(listener)
                monitor?.stop(clearUnderlying = false)
            } else {
                monitor?.stop(clearUnderlying = false)
                thread?.quitSafely()
            }
            throw failure
        }
    }

    override fun closeDefaultInterfaceMonitor(listener: InterfaceUpdateListener?) {
        // Identity matters: libbox may close an old listener after a replacement started.
        val stopped = listener?.let { defaultInterfaceSlot.close(it) } ?: return
        stopped.stop(clearUnderlying = true)
    }

    /**
     * Android side of [DefaultInterfaceMonitor]. [token] fences a superseded monitor: a
     * late callback from it cannot publish an interface or clear the replacement's pin.
     */
    private inner class AndroidDefaultInterfaceAccess(
        private val token: Any,
        private val listener: InterfaceUpdateListener,
    ) : DefaultInterfaceAccess<Network> {
        private fun isCurrent(): Boolean = defaultInterfaceSlot.isCurrent(token)

        override fun systemDefault(): Network? = connectivity.activeNetwork

        @Suppress("DEPRECATION")
        override fun allNetworks(): List<Network> = connectivity.allNetworks.toList()

        override fun capabilities(network: Network): NetworkCapabilitySnapshot? =
            connectivity.getNetworkCapabilities(network)?.toSnapshot()

        override fun linkProperties(network: Network): LinkPropertiesSnapshot? =
            connectivity.getLinkProperties(network)?.toSnapshot()

        override fun pinUnderlying(network: Network?): Boolean {
            // A stale session must not overwrite the current pin; report it as accepted.
            if (!isCurrent()) return true
            return runCatching {
                setUnderlyingNetworks(network?.let { arrayOf(it) })
            }.getOrDefault(false)
        }

        override fun publishDefaultInterface(name: String, index: Int): Boolean {
            if (!isCurrent()) return true
            return runCatching { listener.updateDefaultInterface(name, index, false, false) }.isSuccess
        }

        override fun publishUnresolvedInterface(): Boolean {
            if (!isCurrent()) return true
            return runCatching { listener.updateDefaultInterface("", -1, false, false) }.isSuccess
        }

        override fun transport(network: Network): String {
            val capabilities = connectivity.getNetworkCapabilities(network)
            return when {
                capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) == true -> "cellular"
                capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true -> "wifi"
                capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) == true -> "ethernet"
                else -> "other"
            }
        }

        override fun report(category: String) {
            if (!isCurrent()) return
            VpnDiagnostics.record(this@UniGateVpnService, category)
        }
    }

    override fun serviceStop() {
        // libbox invokes this from inside closeService() when the core is already being
        // torn down (and during a replacement, when the next start must survive). A
        // queued teardown for the same server would recurse, so ignore it.
        if (core.isTearingDown()) return
        stopCoreAndService(0L, lastStartId)
    }
    override fun serviceReload() = Unit
    override fun getSystemProxyStatus(): SystemProxyStatus? = null
    override fun setSystemProxyEnabled(enabled: Boolean) = Unit
    override fun writeDebugMessage(message: String?) = Unit
    // Новое в CommandServerHandler 1.14: краш-репорты и SSH-агент дашборда.
    override fun triggerNativeCrash(): Unit =
        throw UnsupportedOperationException("native crash trigger is not supported")
    override fun connectSSHAgent(): Int =
        throw UnsupportedOperationException("ssh agent is not supported")
}

/**
 * Everything one start attempt needs, frozen before it reaches the core worker. [pending]
 * is created on the worker so a superseded attempt never starts a persistence record.
 */
private class CoreStartRequest(
    val config: String,
    val awgConfig: String?,
    val xrayConfig: String?,
    val includePackages: List<String>,
    val excludePackages: List<String>,
    val ruRequested: Boolean?,
    val profileName: String,
    val startToken: Long,
    /** Start command of this attempt: `stopSelfResult(startId)` must not stop a newer one. */
    val startId: Int,
    val source: String,
    val snapshot: VpnConnectionSnapshot,
) {
    var pending: VpnConnectionPersistence.Attempt? = null

    /** Lifecycle identity, captured before the request is queued. */
    var attempt: Long = -1L
}

private class ListStringIterator(values: List<String>) : StringIterator {
    private val iterator = values.iterator()
    private val size = values.size
    override fun len(): Int = size
    override fun hasNext(): Boolean = iterator.hasNext()
    override fun next(): String = iterator.next()
}

private class ListNetworkInterfaceIterator(
    values: List<LibboxNetworkInterface>,
) : NetworkInterfaceIterator {
    private val iterator = values.iterator()
    override fun hasNext(): Boolean = iterator.hasNext()
    override fun next(): LibboxNetworkInterface = iterator.next()
}

private class HandlerMonitorDispatcher(private val handler: Handler) : MonitorDispatcher {
    override fun post(task: () -> Unit) {
        handler.post { task() }
    }

    override fun postDelayed(delayMillis: Long, task: () -> Unit) {
        handler.postDelayed({ task() }, delayMillis)
    }

    override fun shutdown() {
        handler.looper.quitSafely()
    }
}

private fun LinkProperties.toSnapshot(): LinkPropertiesSnapshot? {
    val name = interfaceName?.takeIf { it.isNotBlank() } ?: return null
    val index = runCatching { NetworkInterface.getByName(name)?.index ?: -1 }.getOrDefault(-1)
    return LinkPropertiesSnapshot(name, index)
}

private fun NetworkCapabilities.toSnapshot(): NetworkCapabilitySnapshot =
    NetworkCapabilitySnapshot(
        internet = hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET),
        notRestricted = hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_RESTRICTED),
        notVpn = hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN),
    )
