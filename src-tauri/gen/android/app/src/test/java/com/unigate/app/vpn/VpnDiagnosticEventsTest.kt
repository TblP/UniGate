package com.unigate.app.vpn

import org.junit.Assert.*
import org.junit.Test

class VpnDiagnosticEventsTest {
    @Test fun distinguishesRequestedBypassFromAppliedRules() {
        assertEquals("ru_rules requested=true geoip=false domains=false ip_rules=false", ruDiagnostic("{}", true))
        val restored = """{"route":{"rules":[{"outbound":"direct","domain_suffix":[".ru",".рф",".su"]},{"outbound":"direct","rule_set":["geoip-ru"]}]}}"""
        assertEquals("ru_rules requested=unknown geoip=unknown domains=true ip_rules=true", ruDiagnostic(restored, null))
    }

    @Test fun logsOnlyFixedErrorCategories() {
        assertEquals(EngineFailure.DNS, engineFailure("dns: exchange failed for private.example: timeout"))
        assertEquals(EngineFailure.DIAL, engineFailure("connection: open connection to 192.0.2.10:443: i/o timeout"))
        assertEquals(EngineFailure.DIAL, engineFailure("listen packet connection using outbound/naive: network unreachable"))
        assertNull(engineFailure("outbound: connection established"))
    }

    @Test fun rejectsResetAndMissingCounters() {
        val previous = TrafficCounters(12, 15)
        assertEquals(TrafficCounters(8, 0), TrafficCounters(20, 15).deltaFrom(previous))
        assertNull(TrafficCounters(1, 16).deltaFrom(previous))
        assertNull(TrafficCounters(13, 16).deltaFrom(null))
    }
}
