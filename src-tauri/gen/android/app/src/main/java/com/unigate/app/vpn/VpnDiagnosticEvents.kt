package com.unigate.app.vpn

import org.json.JSONArray
import org.json.JSONObject
import java.io.File

/**
 * Fixed, allow-listed cause of an engine-level failure.
 *
 * Values are diagnostic vocabulary only: they describe the observed failure, never an
 * endpoint, profile or raw engine message. [UNKNOWN] means the line belongs to a
 * connection or DNS failure but the source text proves no narrower cause.
 */
internal enum class EngineFailure {
    DNS,
    SOCKET_PROTECTION,
    NO_ROUTE,
    ADDRESS_UNAVAILABLE,
    REFUSED,
    RESET,
    TIMEOUT,
    UNKNOWN,
}

/** Which outbound handled the failed request, when the engine line names it. */
internal enum class EngineRoute { PROXY, DIRECT, UNKNOWN }

/** Which socket the failed request used, when the engine line proves it. */
internal enum class EngineTransport { TCP, UDP, UNKNOWN }

/**
 * Structured, non-sensitive engine failure tuple.
 *
 * `route=proxy` only means the proxy outbound handled the request; it does not prove
 * that the VPN server socket failed. The error may come from TLS, the destination or
 * the transport inside the tunnel, so the cause stays at the observed OS/DNS level.
 */
internal data class EngineFailureEvent(
    val cause: EngineFailure,
    val route: EngineRoute = EngineRoute.UNKNOWN,
    val transport: EngineTransport = EngineTransport.UNKNOWN,
) {
    fun describe(): String =
        "cause=${cause.name.lowercase()} route=${route.name.lowercase()} transport=${transport.name.lowercase()}"
}

/**
 * Keeps the startup contract: a fixed category, or null for non-engine errors.
 * Startup code records `category=<name>`; the live observer records the full tuple.
 */
internal fun engineFailure(message: String): EngineFailure? = engineFailureEvent(message)?.cause

internal fun engineFailureEvent(message: String): EngineFailureEvent? {
    val cause = failureCause(message) ?: return null
    return EngineFailureEvent(cause, engineRoute(message), engineTransport(message))
}

/** Throttles identical structured failures; different tuples are logged separately. */
internal class EngineFailureThrottle(private val windowMillis: Long = 30_000) {
    private val lastRecorded = mutableMapOf<EngineFailureEvent, Long>()

    @Synchronized
    fun allow(event: EngineFailureEvent, nowMillis: Long): Boolean {
        val previous = lastRecorded[event]
        if (previous != null && nowMillis - previous < windowMillis) return false
        lastRecorded[event] = nowMillis
        return true
    }
}

// Real libbox 1.14 formats (log tag prefix plus sing errors "message: cause"):
//   dns: exchange failed for <question>: <cause>
//   connection: open connection to <dest> using outbound/<type>[<tag>]: <cause>
//   connection: open packet connection to <dest> using outbound/<type>[<tag>]: <cause>
//   connection: listen packet connection using  using outbound/<type>[<tag>]: <cause>
//   connection: connection upload closed: read tcp <addr>: <cause>
// The last three entries are retained fallbacks for older engine/resolver texts.
private val DNS_MARKERS = listOf(
    "dns: exchange failed",
    "dns exchange failed",
    "exchange failed for",
    "resolve error",
    "no such host",
    "name resolution",
    "server misbehaving",
)

// The generic marker is the fixed text of SocketProtectionException; the other entries
// are the stable markers of the bundled Xray/AmneziaWG socket protectors.
private val PROTECTION_MARKERS = listOf(
    "vpn socket protection was rejected by the platform",
    "socket protection failed",
    "socket protection unavailable",
    "could not register xray socket protection",
    "requires a vpn socket protector",
    "refused to protect",
)

private val FAILURE_MARKERS = listOf(
    "open connection to ",
    "open packet connection to ",
    "listen packet connection using",
    "dial tcp",
    "dial udp",
    "read tcp",
    "read udp",
    "write tcp",
    "write udp",
)

private val NO_ROUTE_MARKERS = listOf(
    "network is unreachable",
    "no route to host",
    "host is unreachable",
)

private val ADDRESS_UNAVAILABLE_MARKERS = listOf(
    "address not available",
    "address unavailable",
    "cannot assign requested address",
    "address family not supported",
)

private val REFUSED_MARKERS = listOf("connection refused")

private val RESET_MARKERS = listOf("connection reset", "reset by peer")

private val TIMEOUT_MARKERS = listOf(
    "i/o timeout",
    "context deadline exceeded",
    "deadline exceeded",
    "timed out",
    "timeout",
)

private val UDP_MARKERS = listOf(
    "dial udp",
    "read udp",
    "write udp",
    "listen packet connection",
    "open packet connection",
)

private val TCP_MARKERS = listOf(
    "dial tcp",
    "read tcp",
    "write tcp",
    "open connection to ",
)

private val OUTBOUND_MARKER =
    Regex("""using outbound/([a-z0-9_.-]+)\[([^]]*)]""", RegexOption.IGNORE_CASE)

private val OUTBOUND_CAUSE = Regex(
    """using outbound/[a-z0-9_.-]+\[[^]]*]:\s*(.*)$""",
    setOf(RegexOption.IGNORE_CASE, RegexOption.DOT_MATCHES_ALL),
)

private val CONNECTION_WRAPPER = Regex(
    """\b(?:open connection to|open packet connection to|listen packet connection using)\s""",
    RegexOption.IGNORE_CASE,
)

private val OS_ERROR = Regex("""\b(?:dial|read|write) (?:tcp|udp)\b""", RegexOption.IGNORE_CASE)

/**
 * Engine wrappers put the destination before the cause:
 *   open connection to <host>: <cause>
 * A hostname such as `api.timeout-guard.example` must never supply cause evidence, so
 * generic cause markers are matched against this cause-only tail instead of the whole
 * line. DNS and protection markers are matched earlier on the whole line because their
 * wrappers carry no user-controlled hostname.
 */
private fun causeText(message: String): String {
    OUTBOUND_CAUSE.find(message)?.let { return it.groupValues[1].trim() }
    val wrapper = CONNECTION_WRAPPER.find(message)
    if (wrapper != null) {
        val rest = message.substring(wrapper.range.last + 1)
        val separator = rest.indexOf(": ")
        if (separator >= 0) return rest.substring(separator + 2).trim()
    }
    if (OS_ERROR.containsMatchIn(message)) {
        val separator = message.lastIndexOf(": ")
        if (separator >= 0) return message.substring(separator + 2).trim()
    }
    return message.trim()
}

private fun failureCause(message: String): EngineFailure? {
    val text = message.lowercase()
    // A stable protector marker is a root cause even when it is wrapped in a DNS
    // exchange error (proxied DoH). DNS still outranks transport causes below:
    // a DNS error also carries transport words (timeout, unreachable), but the
    // operation that failed is name resolution.
    if (text.containsAny(PROTECTION_MARKERS)) return EngineFailure.SOCKET_PROTECTION
    if (text.containsAny(DNS_MARKERS)) return EngineFailure.DNS
    if (!text.containsAny(FAILURE_MARKERS)) return null
    val cause = causeText(message).lowercase()
    return when {
        cause.containsAny(NO_ROUTE_MARKERS) -> EngineFailure.NO_ROUTE
        cause.containsAny(ADDRESS_UNAVAILABLE_MARKERS) -> EngineFailure.ADDRESS_UNAVAILABLE
        cause.containsAny(REFUSED_MARKERS) -> EngineFailure.REFUSED
        cause.containsAny(RESET_MARKERS) -> EngineFailure.RESET
        cause.containsAny(TIMEOUT_MARKERS) -> EngineFailure.TIMEOUT
        else -> EngineFailure.UNKNOWN
    }
}

private fun engineRoute(message: String): EngineRoute {
    val match = OUTBOUND_MARKER.find(message) ?: return EngineRoute.UNKNOWN
    val type = match.groupValues[1].lowercase()
    val tag = match.groupValues[2].lowercase()
    return when {
        tag == "proxy" || type == "proxy" -> EngineRoute.PROXY
        tag == "direct" || type == "direct" -> EngineRoute.DIRECT
        else -> EngineRoute.UNKNOWN
    }
}

private fun engineTransport(message: String): EngineTransport {
    val text = message.lowercase()
    return when {
        text.containsAny(UDP_MARKERS) -> EngineTransport.UDP
        text.containsAny(TCP_MARKERS) -> EngineTransport.TCP
        else -> EngineTransport.UNKNOWN
    }
}

private fun String.containsAny(markers: List<String>): Boolean = markers.any { contains(it) }

internal data class TrafficCounters(val up: Long, val down: Long) {
    fun deltaFrom(previous: TrafficCounters?): TrafficCounters? =
        if (previous == null || up < previous.up || down < previous.down) null
        else TrafficCounters(up - previous.up, down - previous.down)
}

private fun JSONArray?.contains(value: String): Boolean =
    this != null && (0 until length()).any { optString(it) == value }

internal fun ruDiagnostic(config: String, requested: Boolean?): String {
    val route = JSONObject(config).optJSONObject("route")
    val rules = route?.optJSONArray("rules") ?: JSONArray()
    val direct = (0 until rules.length()).mapNotNull { rules.optJSONObject(it) }
        .filter { it.optString("outbound") == "direct" }
    val domains = direct.any { it.optJSONArray("domain_suffix").contains(".ru") }
    val ipRules = direct.any { it.optJSONArray("rule_set").contains("geoip-ru") }
    val ruleSets = route?.optJSONArray("rule_set") ?: JSONArray()
    val geoipPath = (0 until ruleSets.length()).mapNotNull { ruleSets.optJSONObject(it) }
        .firstOrNull { it.optString("tag") == "geoip-ru" }?.optString("path")
        ?.takeIf { it.isNotBlank() }
    val geoip = geoipPath?.let { File(it).let { file -> file.isFile && file.canRead() } }
        ?: if (requested == true) false else null
    return "ru_rules requested=${requested ?: "unknown"} geoip=${geoip ?: "unknown"} domains=$domains ip_rules=$ipRules"
}
