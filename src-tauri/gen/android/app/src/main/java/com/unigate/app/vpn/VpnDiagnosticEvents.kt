package com.unigate.app.vpn

import org.json.JSONArray
import org.json.JSONObject
import java.io.File

internal enum class EngineFailure { DNS, DIAL }

internal fun engineFailure(message: String): EngineFailure? = when {
    message.contains("dns: exchange failed", ignoreCase = true) ||
        message.contains("resolve error", ignoreCase = true) -> EngineFailure.DNS
    message.contains("open connection to", ignoreCase = true) ||
        message.contains("listen packet connection using", ignoreCase = true) ||
        message.contains("open UDP connection to", ignoreCase = true) ||
        message.contains("dial tcp", ignoreCase = true) ||
        message.contains("dial udp", ignoreCase = true) -> EngineFailure.DIAL
    else -> null
}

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
