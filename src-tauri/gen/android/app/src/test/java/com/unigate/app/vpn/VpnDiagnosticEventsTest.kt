package com.unigate.app.vpn

import org.junit.Assert.*
import org.junit.Test

class VpnDiagnosticEventsTest {
    @Test fun distinguishesRequestedBypassFromAppliedRules() {
        assertEquals("ru_rules requested=true geoip=false domains=false ip_rules=false", ruDiagnostic("{}", true))
        val restored = """{"route":{"rules":[{"outbound":"direct","domain_suffix":[".ru",".рф",".su"]},{"outbound":"direct","rule_set":["geoip-ru"]}]}}"""
        assertEquals("ru_rules requested=unknown geoip=unknown domains=true ip_rules=true", ruDiagnostic(restored, null))
    }

    @Test fun keepsDnsPriorityOverTransportErrors() {
        val udp = "[42 7ms] dns: exchange failed for private.example.: read udp 10.0.0.5:4242->8.8.8.8:53: i/o timeout"
        assertEquals(
            EngineFailureEvent(EngineFailure.DNS, EngineRoute.UNKNOWN, EngineTransport.UDP),
            engineFailureEvent(udp),
        )
        val doh = "[42 7ms] dns: exchange failed for private.example.: dial tcp 8.8.8.8:443: i/o timeout"
        assertEquals(
            EngineFailureEvent(EngineFailure.DNS, EngineRoute.UNKNOWN, EngineTransport.TCP),
            engineFailureEvent(doh),
        )
        val lookup =
            "connection: open connection to private.example:443 using outbound/vless[proxy]: " +
                "dial tcp: lookup private.example on 10.0.0.1:53: no such host"
        assertEquals(EngineFailure.DNS, engineFailure(lookup))
    }

    @Test fun recordsRouteAndTransportWhenEvident() {
        val proxied =
            "connection: open connection to private.example:443 using outbound/vless[proxy]: " +
                "dial tcp 192.0.2.10:443: i/o timeout"
        assertEquals(
            EngineFailureEvent(EngineFailure.TIMEOUT, EngineRoute.PROXY, EngineTransport.TCP),
            engineFailureEvent(proxied),
        )
        val direct =
            "connection: open connection to 192.0.2.10:80 using outbound/direct[direct]: " +
                "dial tcp 192.0.2.10:80: connect: network is unreachable"
        assertEquals(
            EngineFailureEvent(EngineFailure.NO_ROUTE, EngineRoute.DIRECT, EngineTransport.TCP),
            engineFailureEvent(direct),
        )
        val packet =
            "connection: listen packet connection using  using outbound/vless[proxy]: " +
                "read udp 192.0.2.10:5353: i/o timeout"
        assertEquals(
            EngineFailureEvent(EngineFailure.TIMEOUT, EngineRoute.PROXY, EngineTransport.UDP),
            engineFailureEvent(packet),
        )
        val unknownRoute = "connection: open connection to 192.0.2.10:443 using outbound/block[block]: connect: connection refused"
        assertEquals(
            EngineFailureEvent(EngineFailure.REFUSED, EngineRoute.UNKNOWN, EngineTransport.TCP),
            engineFailureEvent(unknownRoute),
        )
    }

    @Test fun recordsConnectedPacketTransport() {
        val connectedPacket =
            "connection: open packet connection to 1.1.1.1:53 using outbound/hysteria2[proxy]: " +
                "dial udp 192.0.2.10:443: i/o timeout"
        assertEquals(
            EngineFailureEvent(EngineFailure.TIMEOUT, EngineRoute.PROXY, EngineTransport.UDP),
            engineFailureEvent(connectedPacket),
        )
    }

    @Test fun recognisesStableSocketProtectionMarker() {
        val marker = "VPN socket protection was rejected by the platform"
        assertEquals(EngineFailure.SOCKET_PROTECTION, engineFailure(marker))
        assertEquals(
            EngineFailure.SOCKET_PROTECTION,
            engineFailure("SocketProtectionException: $marker"),
        )
        val wrapped =
            "connection: open connection to private.example:443 using outbound/vless[proxy]: " +
                "dial tcp 192.0.2.10:443: java.lang.IllegalStateException: $marker"
        assertEquals(
            EngineFailureEvent(EngineFailure.SOCKET_PROTECTION, EngineRoute.PROXY, EngineTransport.TCP),
            engineFailureEvent(wrapped),
        )
        val proxiedDns =
            "[42 7ms] dns: exchange failed for private.example.: dial tcp 192.0.2.10:443: " +
                "VPN socket protection was rejected by the platform"
        assertEquals(
            EngineFailureEvent(EngineFailure.SOCKET_PROTECTION, EngineRoute.UNKNOWN, EngineTransport.TCP),
            engineFailureEvent(proxiedDns),
        )
        assertEquals(
            EngineFailure.SOCKET_PROTECTION,
            engineFailure("IOException: Xray socket protection unavailable"),
        )
        assertEquals(
            EngineFailure.SOCKET_PROTECTION,
            engineFailure("IllegalStateException: Android refused to protect AmneziaWG socket 12"),
        )
    }

    @Test fun classifiesUnixSocketCauses() {
        fun cause(error: String) =
            engineFailure("connection: open connection to 192.0.2.10:443 using outbound/proxy[proxy]: $error")

        assertEquals(EngineFailure.NO_ROUTE, cause("dial tcp 192.0.2.10:443: connect: no route to host"))
        assertEquals(EngineFailure.ADDRESS_UNAVAILABLE, cause("dial tcp 192.0.2.10:443: bind: address not available"))
        assertEquals(EngineFailure.REFUSED, cause("dial tcp 192.0.2.10:443: connect: connection refused"))
        assertEquals(EngineFailure.RESET, cause("read tcp 10.0.0.5:4242: read: connection reset by peer"))
        assertEquals(EngineFailure.TIMEOUT, cause("dial tcp 192.0.2.10:443: i/o timeout"))
        assertEquals(EngineFailure.TIMEOUT, cause("dial tcp 192.0.2.10:443: context deadline exceeded"))
        assertEquals(EngineFailure.UNKNOWN, cause("dial tcp 192.0.2.10:443: unexpected transport failure"))
    }

    @Test fun ignoresLinesWithoutEngineFailure() {
        assertNull(engineFailureEvent("outbound: connection established"))
        assertNull(engineFailureEvent("connection upload finished"))
        assertNull(engineFailureEvent("traffic up_bytes=1 down_bytes=2"))
        assertNull(engineFailure(""))
    }

    @Test fun doesNotInferTimeoutFromHostnameText() {
        val wrapped =
            "connection: open connection to api.timeout-guard.example:443 using outbound/hysteria2[proxy]: " +
                "dial udp 192.0.2.10:443: operation not permitted"
        assertEquals(
            EngineFailureEvent(EngineFailure.UNKNOWN, EngineRoute.PROXY, EngineTransport.UDP),
            engineFailureEvent(wrapped),
        )
        val withoutOutbound =
            "connection: open connection to api.timeout-guard.example:443: dial tcp 192.0.2.10:443: " +
                "connect: connection refused"
        assertEquals(
            EngineFailureEvent(EngineFailure.REFUSED, EngineRoute.UNKNOWN, EngineTransport.TCP),
            engineFailureEvent(withoutOutbound),
        )
    }

    @Test fun neverKeepsRawMessageFields() {
        val message =
            "connection: open connection to private.example:443 using outbound/vless[proxy]: " +
                "dial tcp 192.0.2.10:443: i/o timeout"
        val event = engineFailureEvent(message)
        assertNotNull(event)
        assertFalse(event.toString().contains("private.example"))
        assertFalse(event.toString().contains("192.0.2.10"))
        assertEquals("cause=timeout route=proxy transport=tcp", event!!.describe())
        assertEquals(
            "cause=unknown route=unknown transport=unknown",
            EngineFailureEvent(EngineFailure.UNKNOWN).describe(),
        )
    }

    @Test fun throttlesByStructuredTuple() {
        val throttle = EngineFailureThrottle(windowMillis = 30_000)
        val proxiedTimeout = EngineFailureEvent(EngineFailure.TIMEOUT, EngineRoute.PROXY, EngineTransport.TCP)
        assertTrue(throttle.allow(proxiedTimeout, 1_000))
        assertFalse(throttle.allow(proxiedTimeout, 30_999))
        assertTrue(throttle.allow(proxiedTimeout, 31_000))
        assertTrue(
            throttle.allow(EngineFailureEvent(EngineFailure.TIMEOUT, EngineRoute.DIRECT, EngineTransport.TCP), 31_001),
        )
        assertTrue(
            throttle.allow(EngineFailureEvent(EngineFailure.REFUSED, EngineRoute.PROXY, EngineTransport.TCP), 31_002),
        )
        assertTrue(
            throttle.allow(EngineFailureEvent(EngineFailure.TIMEOUT, EngineRoute.PROXY, EngineTransport.UDP), 31_003),
        )
    }

    @Test fun rejectsResetAndMissingCounters() {
        val previous = TrafficCounters(12, 15)
        assertEquals(TrafficCounters(8, 0), TrafficCounters(20, 15).deltaFrom(previous))
        assertNull(TrafficCounters(1, 16).deltaFrom(previous))
        assertNull(TrafficCounters(13, 16).deltaFrom(null))
    }
}
