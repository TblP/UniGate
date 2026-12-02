package com.unigate.app.vpn

import org.junit.Assert.assertEquals
import org.junit.Assert.fail
import org.junit.Test

class SocketProtectionTest {
    @Test
    fun acceptedDescriptorRunsTheCallback() {
        var protectedFds = 0
        var uses = 0

        val result = withProtectedSocket(
            fd = 17,
            protect = { fd ->
                assertEquals(17, fd)
                protectedFds += 1
                true
            },
        ) {
            uses += 1
            "used"
        }

        assertEquals(1, protectedFds)
        assertEquals(1, uses)
        assertEquals("used", result)
    }

    @Test
    fun rejectedDescriptorThrowsBeforeAnyFurtherUse() {
        var protectedFds = 0
        var uses = 0

        try {
            withProtectedSocket(
                fd = 17,
                protect = {
                    protectedFds += 1
                    false
                },
            ) {
                uses += 1
            }
            fail("a rejected descriptor must abort the socket")
        } catch (expected: SocketProtectionException) {
            assertEquals(1, protectedFds)
            assertEquals(0, uses)
            assertEquals("VPN socket protection was rejected by the platform", expected.message)
        }
    }
}
