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

        private const val CHANNEL_ID = "unigate_vpn"
        private const val NOTIFICATION_ID = 1
        private val libboxReady = AtomicBoolean(false)
        private val startMonitor = Object()
        private var startSequence = 0L
        private var completedStart = 0L
        private var startFailure: String? = null
        @Volatile
        private var liveState = VpnQuickControl.State.OFF

        @Volatile
        private var trafficSecret: String? = null

        fun runtimeState(): VpnQuickControl.State = liveState

        fun clashApiSecret(): String? = trafficSecret

        fun beginStart(): Long = synchronized(startMonitor) {
            startSequence += 1
            startFailure = null
            startSequence
        }

        fun awaitStart(context: Context, token: Long, timeoutMillis: Long): String? = synchronized(startMonitor) {
            val deadline = System.currentTimeMillis() + timeoutMillis
            while (completedStart < token) {
                val remaining = deadline - System.currentTimeMillis()
                if (remaining <= 0) {
                    return@synchronized UiLanguage.text(context, com.unigate.app.R.string.vpn_timeout, timeoutMillis / 1000)
                }
                startMonitor.wait(remaining)
            }
            if (completedStart > token) {
                UiLanguage.text(context, com.unigate.app.R.string.vpn_replaced)
            } else {
                startFailure
            }
        }

        private fun finishStart(token: Long, error: String?) = synchronized(startMonitor) {
            if (token >= completedStart) {
                completedStart = token
                startFailure = error
                startMonitor.notifyAll()
            }
        }
    }

    private val connectivity by lazy {
        getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
    }
    private var commandServer: CommandServer? = null
    @Volatile
    private var requireAllowedPackages = false
    private var diagnostics: Pair<io.nekohasekai.libbox.CommandClient, VpnDiagnosticObserver>? = null
    private val diagnosticHandler = Handler(Looper.getMainLooper())
    private val startGeneration = java.util.concurrent.atomic.AtomicLong()
    private var lastDiagnosticNetwork: Pair<Network, String>? = null
    private var tunnel: ParcelFileDescriptor? = null
    private var defaultNetworkCallback: ConnectivityManager.NetworkCallback? = null
    private var defaultInterfaceListener: InterfaceUpdateListener? = null
    private var defaultNetwork: Network? = null
    private var profileName = "UniGate"

    override fun onBind(intent: Intent): IBinder? = super.onBind(intent)

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            VpnDiagnostics.record(this, "vpn_stop_requested")
            VpnQuickControl.setShouldReconnect(this, false)
            stopVpn()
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

        profileName = intent?.getStringExtra(EXTRA_PROFILE_NAME)
            .orEmpty()
            .ifBlank { saved?.profileName ?: "UniGate" }
        liveState = VpnQuickControl.State.CONNECTING
        VpnQuickControl.setState(this, VpnQuickControl.State.CONNECTING)
        showForeground(UiLanguage.text(this, com.unigate.app.R.string.vpn_connecting))
        val startToken = intent?.getLongExtra(EXTRA_START_TOKEN, 0L) ?: 0L
        val includePackages =
            intent?.getStringArrayListExtra(EXTRA_INCLUDE_PACKAGES) ?: saved?.includePackages.orEmpty()
        val excludePackages =
            intent?.getStringArrayListExtra(EXTRA_EXCLUDE_PACKAGES) ?: saved?.excludePackages.orEmpty()
        VpnQuickControl.setShouldReconnect(this, true)
        val generation = startGeneration.incrementAndGet()

        Thread {
            synchronized(this) {
                if (startGeneration.get() != generation) {
                    finishStart(startToken, UiLanguage.text(this, R.string.vpn_replaced))
                    return@Thread
                }
                VpnDiagnostics.pruneExportsOnStart(this)
                VpnDiagnostics.record(this, "vpn_start source=$startSource")
                runCatching {
                    startVpn(config, awgConfig, xrayConfig, includePackages, excludePackages, ruRequested)
                }.onSuccess {
                    VpnDiagnostics.record(this, "vpn_started")
                    finishStart(startToken, null)
                    liveState = VpnQuickControl.State.ON
                    VpnQuickControl.setState(this, VpnQuickControl.State.ON)
                    showForeground(UiLanguage.text(this, com.unigate.app.R.string.vpn_connected))
                }.onFailure {
                    val error = it.diagnosticMessage()
                    val category = engineFailure(error)?.name?.lowercase() ?: "startup"
                    VpnDiagnostics.record(this, "vpn_start_failed category=$category")
                    Log.e("UniGateVpnService", "VPN startup failed", it)
                    finishStart(startToken, error)
                    liveState = VpnQuickControl.State.OFF
                    VpnQuickControl.setShouldReconnect(this, false)
                    VpnQuickControl.setState(this, VpnQuickControl.State.OFF)
                    showForeground(UiLanguage.text(this, com.unigate.app.R.string.vpn_error, error))
                    stopVpn()
                }
            }
        }.start()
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

    private fun startVpn(
        config: String,
        awgConfig: String?,
        xrayConfig: String?,
        includePackages: List<String>,
        excludePackages: List<String>,
        ruRequested: Boolean?,
    ) {
        closeCore()
        requireAllowedPackages = includePackages.isNotEmpty()
        val checkedPackages = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            includePackages
        } else {
            emptyList()
        }
        val localConfig = VpnLocalConfig.prepare(config, !awgConfig.isNullOrBlank(), checkedPackages)
        runCatching { ruDiagnostic(localConfig.json, ruRequested) }.onSuccess {
            VpnDiagnostics.record(this, it)
        }
        if (!xrayConfig.isNullOrBlank()) {
            Xraybridge.start(xrayConfig, object : XrayProtector {
                override fun protect(fd: Long): Boolean =
                    fd in 0..Int.MAX_VALUE.toLong() && this@UniGateVpnService.protect(fd.toInt())
            })
        }
        if (!awgConfig.isNullOrBlank()) {
            Awgshim.startAuthenticated(
                awgConfig,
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
            if (includePackages.isNotEmpty()) {
                includePackage = ListStringIterator(includePackages)
            } else if (excludePackages.isNotEmpty()) {
                excludePackage = ListStringIterator(excludePackages)
            }
        }
        server.startOrReloadService(localConfig.json, overrideOptions)
        trafficSecret = localConfig.clashSecret
        startDiagnostics(server)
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
            synchronized(this) {
                if (commandServer !== server) return@Thread
                closeDiagnostics()
                diagnostics = client to observer
            }
            runCatching { client.connect() }.onFailure { observer.disconnected(null) }
            synchronized(this) {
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

    private fun showForeground(text: String) {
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
            .setContentTitle(profileName)
            .setContentText(text)
            .setContentIntent(pendingIntent)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .build()
        startForeground(NOTIFICATION_ID, notification)
    }

    @Synchronized
    private fun stopVpn() {
        startGeneration.incrementAndGet()
        closeCore()
        liveState = VpnQuickControl.State.OFF
        VpnQuickControl.setState(this, VpnQuickControl.State.OFF)
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    private fun closeCore() {
        trafficSecret = null
        closeDiagnostics()
        if (commandServer != null || tunnel != null) VpnDiagnostics.record(this, "vpn_core_closing")
        runCatching { commandServer?.closeService() }
        runCatching { commandServer?.close() }
        commandServer = null
        runCatching { Awgshim.stop() }
        runCatching { Xraybridge.stop() }
        tunnel?.close()
        tunnel = null
        defaultNetworkCallback?.let { runCatching { connectivity.unregisterNetworkCallback(it) } }
        defaultNetworkCallback = null
        defaultInterfaceListener = null
        defaultNetwork = null
        lastDiagnosticNetwork = null
        runCatching { setUnderlyingNetworks(null) }
    }

    override fun onDestroy() {
        synchronized(this) {
            startGeneration.incrementAndGet()
            VpnDiagnostics.record(this, "vpn_service_destroyed")
            closeCore()
            liveState = VpnQuickControl.State.OFF
            VpnQuickControl.setState(this, VpnQuickControl.State.OFF)
        }
        super.onDestroy()
    }

    override fun onRevoke() {
        VpnDiagnostics.record(this, "vpn_permission_revoked")
        VpnQuickControl.setShouldReconnect(this, false)
        stopVpn()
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
        protect(fd)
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
        defaultInterfaceListener = listener
        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                defaultNetwork = network
                runCatching { setUnderlyingNetworks(arrayOf(network)) }
                // onLinkPropertiesChanged для уже существовавшей сети может не прийти
                // (LTE обычно доступно ещё до потери Wi-Fi), поэтому отдаём интерфейс
                // слушателю сразу, иначе ядро останется без default-интерфейса.
                connectivity.getLinkProperties(network)?.let { properties ->
                    updateDefaultInterface(network, properties)
                }
            }

            override fun onCapabilitiesChanged(
                network: Network,
                networkCapabilities: NetworkCapabilities,
            ) {
                if (defaultNetwork != network) return
                if (!networkCapabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)) {
                    clearDefaultInterface(listener)
                    return
                }
                // Часть прошивок присылает capabilities раньше link properties.
                connectivity.getLinkProperties(network)?.let { properties ->
                    updateDefaultInterface(network, properties)
                }
            }

            override fun onLinkPropertiesChanged(network: Network, linkProperties: LinkProperties) {
                if (defaultNetwork == network) {
                    updateDefaultInterface(network, linkProperties)
                }
            }

            override fun onLost(network: Network) {
                if (defaultNetwork != network) return
                // При переключении Wi-Fi -> LTE другая сеть уже поднята: переходим на неё,
                // иначе слушатель получит "" и ядро не сможет диалать.
                val fallback = findUnderlyingNetwork()?.takeIf { it != network }
                val fallbackProperties = fallback?.let { connectivity.getLinkProperties(it) }
                if (fallback != null && fallbackProperties != null) {
                    updateDefaultInterface(fallback, fallbackProperties)
                } else {
                    clearDefaultInterface(listener)
                }
            }
        }
        defaultNetworkCallback = callback
        val request = NetworkRequest.Builder()
            .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
            .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_RESTRICTED)
            .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
            .build()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            connectivity.registerBestMatchingNetworkCallback(
                request,
                callback,
                Handler(Looper.getMainLooper()),
            )
        } else {
            connectivity.requestNetwork(request, callback)
        }
        findUnderlyingNetwork()?.let {
            defaultNetwork = it
            runCatching { setUnderlyingNetworks(arrayOf(it)) }
            connectivity.getLinkProperties(it)?.let { properties ->
                updateDefaultInterface(it, properties)
            }
        }
    }

    private fun findUnderlyingNetwork(): Network? =
        connectivity.allNetworks.firstOrNull { network ->
            val capabilities =
                connectivity.getNetworkCapabilities(network) ?: return@firstOrNull false
            capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) &&
                capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
        }

    private fun updateDefaultInterface(network: Network, linkProperties: LinkProperties) {
        val name = linkProperties.interfaceName ?: return
        val index = runCatching { NetworkInterface.getByName(name)?.index ?: -1 }.getOrDefault(-1)
        if (index >= 0) {
            defaultNetwork = network
            runCatching { setUnderlyingNetworks(arrayOf(network)) }
            defaultInterfaceListener?.updateDefaultInterface(name, index, false, false)
            val capabilities = connectivity.getNetworkCapabilities(network)
            val transport = when {
                capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) == true -> "cellular"
                capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true -> "wifi"
                capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) == true -> "ethernet"
                else -> "other"
            }
            val current = network to transport
            if (current != lastDiagnosticNetwork) {
                lastDiagnosticNetwork = current
                VpnDiagnostics.record(this, "underlying_network transport=$transport")
            }
        }
    }

    private fun clearDefaultInterface(listener: InterfaceUpdateListener) {
        defaultNetwork = null
        runCatching { setUnderlyingNetworks(emptyArray()) }
        listener.updateDefaultInterface("", -1, false, false)
        lastDiagnosticNetwork = null
        VpnDiagnostics.record(this, "underlying_network transport=none")
    }

    override fun closeDefaultInterfaceMonitor(listener: InterfaceUpdateListener?) {
        defaultNetworkCallback?.let { runCatching { connectivity.unregisterNetworkCallback(it) } }
        defaultNetworkCallback = null
        defaultInterfaceListener = null
        defaultNetwork = null
    }

    override fun serviceStop() = stopVpn()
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
