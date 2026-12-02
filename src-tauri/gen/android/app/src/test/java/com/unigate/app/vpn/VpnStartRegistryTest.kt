package com.unigate.app.vpn

import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class VpnStartRegistryTest {
    @Test
    fun failureStaysOwnedByItsTokenWhenANewerStartBegins() {
        val registry = VpnStartRegistry()
        val first = registry.begin()

        registry.finish(first, "boom")
        // A quick-control start begins but is never awaited. It must not clear the
        // failure that the first caller is still entitled to read.
        registry.begin()

        assertEquals(VpnStartOutcome.Failed("boom"), registry.await(first, 50))
    }

    @Test
    fun successTokenDoesNotInheritAnotherTokensFailure() {
        val registry = VpnStartRegistry()
        val failed = registry.begin()
        val good = registry.begin()
        registry.finish(failed, "boom")
        registry.finish(good, null)

        assertEquals(VpnStartOutcome.Failed("boom"), registry.await(failed, 50))
        assertEquals(VpnStartOutcome.Succeeded, registry.await(good, 50))
    }

    @Test
    fun awaitWaitsForItsOwnTokenNotForANewerOne() {
        val registry = VpnStartRegistry()
        val awaited = registry.begin()
        val newer = registry.begin()
        val result = AtomicReference<VpnStartOutcome?>()
        val started = CountDownLatch(1)
        val thread = Thread {
            started.countDown()
            result.set(registry.await(awaited, 5_000))
        }
        thread.start()
        assertTrue(started.await(5, TimeUnit.SECONDS))

        registry.finish(newer, null)
        thread.join(200)
        assertTrue("await must not resolve because another token finished", thread.isAlive)
        assertNull(result.get())

        registry.finish(awaited, "first failed")
        thread.join(5_000)
        assertEquals(VpnStartOutcome.Failed("first failed"), result.get())
    }

    @Test
    fun quickControlStartsThatAreNeverAwaitedStayBounded() {
        val registry = VpnStartRegistry(capacity = 4)
        val oldestCompleted = registry.begin()
        registry.finish(oldestCompleted, null)
        var latest = oldestCompleted
        repeat(20) {
            latest = registry.begin()
            registry.finish(latest, null)
        }

        assertTrue(registry.trackedStarts <= 4)
        // The awaiting caller of an evicted token must not block or inherit a
        // neighbour's success.
        assertEquals(VpnStartOutcome.Superseded, registry.await(oldestCompleted, 50))
        assertEquals(VpnStartOutcome.Succeeded, registry.await(latest, 50))
    }

    @Test
    fun lateCompletionOfUntrackedTokenIsIgnored() {
        val registry = VpnStartRegistry(capacity = 2)
        val evicted = registry.begin()
        registry.finish(evicted, null)
        repeat(4) {
            registry.finish(registry.begin(), null)
        }

        registry.finish(evicted, "late")
        registry.finish(999_999, "unknown")

        assertTrue(registry.trackedStarts <= 2)
        assertEquals(VpnStartOutcome.Superseded, registry.await(evicted, 50))
        val current = registry.begin()
        registry.finish(current, null)
        assertEquals(VpnStartOutcome.Succeeded, registry.await(current, 50))
    }

    @Test
    fun unknownTokenReportsSupersededWithoutBlocking() {
        val registry = VpnStartRegistry()
        val startedAt = System.nanoTime()

        assertEquals(VpnStartOutcome.Superseded, registry.await(42, 30_000))

        assertTrue(System.nanoTime() - startedAt < TimeUnit.SECONDS.toNanos(1))
    }

    @Test
    fun timeoutUsesTheInjectedMonotonicClock() {
        var reads = 0
        val registry = VpnStartRegistry(
            nanoTime = {
                reads += 1
                // The deadline is measured from the first read; the second read jumps
                // past it. A wall-clock based wait would sleep for the full timeout.
                if (reads == 1) 0L else Long.MAX_VALUE / 4
            },
        )
        val token = registry.begin()
        val startedAt = System.nanoTime()

        assertEquals(VpnStartOutcome.TimedOut, registry.await(token, 30_000))

        assertTrue(System.nanoTime() - startedAt < TimeUnit.SECONDS.toNanos(1))
    }

    @Test
    fun timeoutAbandonsTheTokenSoALateCompletionIsRefused() {
        val registry = VpnStartRegistry()
        val token = registry.begin()

        assertEquals(VpnStartOutcome.TimedOut, registry.awaitOrAbandon(token, 10))

        // The native attempt finishes right after the caller gave up: it must not publish.
        assertFalse(registry.claimOutcome(token))
        registry.finish(token, null)
        assertEquals(VpnStartOutcome.TimedOut, registry.awaitOrAbandon(token, 10))
    }

    @Test
    fun claimedCompletionWinsOverTheDeadline() {
        val registry = VpnStartRegistry()
        val token = registry.begin()
        assertTrue(registry.claimOutcome(token))

        val result = AtomicReference<VpnStartOutcome?>()
        val started = CountDownLatch(1)
        val waiter = Thread {
            started.countDown()
            result.set(registry.awaitOrAbandon(token, 20))
        }
        waiter.start()
        assertTrue(started.await(5, TimeUnit.SECONDS))

        // The deadline passes while the claimed success is being published: the caller
        // must wait for it instead of reporting a timeout for a start that did finish.
        Thread.sleep(150)
        assertTrue("a claimed completion must not be abandoned", waiter.isAlive)
        registry.publishOutcome(token, null)
        waiter.join(5_000)
        assertEquals(VpnStartOutcome.Succeeded, result.get())
    }

    @Test
    fun abandonedTokenIsRetainedSoALateCompletionIsStillRefused() {
        val registry = VpnStartRegistry(capacity = 2)
        val abandoned = registry.begin()
        assertEquals(VpnStartOutcome.TimedOut, registry.awaitOrAbandon(abandoned, 10))

        // Fire-and-forget starts keep cycling through the bounded registry.
        repeat(5) { registry.finish(registry.begin(), null) }

        assertFalse("the abandoned decision must survive trimming", registry.claimOutcome(abandoned))
    }

    @Test
    fun startWithoutAWaiterStillPublishesNormally() {
        val registry = VpnStartRegistry()
        val token = registry.begin()

        // Tray, widget, tile and sticky starts never wait: nothing can abandon them.
        assertTrue(registry.claimOutcome(token))
        registry.publishOutcome(token, null)
        assertEquals(VpnStartOutcome.Succeeded, registry.awaitOrAbandon(token, 10))
        // Token 0 (sticky restore) is not tracked at all and stays publishable.
        assertTrue(registry.claimOutcome(0))
        registry.publishOutcome(0, null)
    }

    @Test
    fun completedTokenKeepsItsOutcomeUntilEvicted() {
        val registry = VpnStartRegistry(capacity = 3)
        val first = registry.begin()
        registry.finish(first, null)

        assertEquals(VpnStartOutcome.Succeeded, registry.await(first, 50))
        assertEquals(VpnStartOutcome.Succeeded, registry.await(first, 50))
    }
}
