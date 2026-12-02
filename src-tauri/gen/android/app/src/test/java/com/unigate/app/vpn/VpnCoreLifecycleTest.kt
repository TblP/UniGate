package com.unigate.app.vpn

import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Behaviour of the serialized open/close queue. Each test blocks the worker on purpose:
 * that is exactly the libbox call that used to hold the service monitor.
 */
class VpnCoreLifecycleTest {
    private val executor = Executors.newSingleThreadExecutor()

    @After
    fun tearDown() {
        executor.shutdownNow()
    }

    private fun assertFast(startedAt: Long) {
        assertTrue(
            "the caller must not wait for the blocked worker",
            System.nanoTime() - startedAt < TimeUnit.SECONDS.toNanos(1),
        )
    }

    @Test
    fun stopDuringBlockedStartDoesNotBlockTheCaller() {
        val openEntered = CountDownLatch(1)
        val releaseOpen = CountDownLatch(1)
        val opened = AtomicReference<String?>()
        val closed = AtomicInteger()
        val lifecycle = VpnCoreLifecycle<String>(
            executor = executor,
            open = {
                openEntered.countDown()
                releaseOpen.await(5, TimeUnit.SECONDS)
            },
            close = { closed.incrementAndGet() },
            onOpened = { opened.set(it) },
        )

        lifecycle.submit("blocked")
        assertTrue("start must reach the blocked open", openEntered.await(5, TimeUnit.SECONDS))

        // Main thread (or Go callback) asks for a stop while open() is still blocked.
        val startedAt = System.nanoTime()
        val stop = lifecycle.requestStop()
        assertFast(startedAt)

        // The stop cannot be confirmed while the core is still being established.
        assertEquals(VpnStopOutcome.TimedOut, stop.await(100))

        releaseOpen.countDown()

        assertEquals(VpnStopOutcome.Confirmed, stop.await(5_000))
        assertNull("a stopped start must not publish success", opened.get())
        assertEquals("the partial core is torn down exactly once", 1, closed.get())
    }

    @Test
    fun stopResolvesOnlyAfterTheCoreIsReallyClosed() {
        val opened = CountDownLatch(1)
        val closeEntered = CountDownLatch(1)
        val releaseClose = CountDownLatch(1)
        val lifecycle = VpnCoreLifecycle<String>(
            executor = executor,
            open = { },
            close = {
                closeEntered.countDown()
                releaseClose.await(5, TimeUnit.SECONDS)
            },
            onOpened = { opened.countDown() },
        )
        lifecycle.submit("running")
        assertTrue(opened.await(5, TimeUnit.SECONDS))

        val stop = lifecycle.requestStop()
        assertTrue(closeEntered.await(5, TimeUnit.SECONDS))

        // Premature acknowledgement is the defect: the close call is still running, so
        // the stop must not resolve.
        assertEquals(VpnStopOutcome.TimedOut, stop.await(100))

        releaseClose.countDown()
        assertEquals(VpnStopOutcome.Confirmed, stop.await(5_000))
    }

    @Test
    fun reentrantStopFromInsideCloseDoesNotCloseTheSameCoreTwice() {
        val opened = CountDownLatch(1)
        val closed = AtomicInteger()
        val reentrantTicket = AtomicReference<VpnCoreLifecycle<String>.Stop?>()
        val reentrantCallNanos = AtomicReference<Long>()
        val teardownObserved = AtomicReference<Boolean>()
        val lifecycleRef = AtomicReference<VpnCoreLifecycle<String>?>()
        val lifecycle = VpnCoreLifecycle<String>(
            executor = executor,
            open = { },
            close = {
                closed.incrementAndGet()
                // libbox calls serviceStop() from inside closeService(): the service asks
                // the lifecycle for another stop before the first one has finished. That
                // call must return immediately (no waiting on the worker it runs on).
                teardownObserved.set(lifecycleRef.get()!!.isTearingDown())
                val startedAt = System.nanoTime()
                val inner = lifecycleRef.get()!!.requestStop()
                reentrantCallNanos.set(System.nanoTime() - startedAt)
                reentrantTicket.set(inner)
            },
            onOpened = { opened.countDown() },
        )
        lifecycleRef.set(lifecycle)

        lifecycle.submit("running")
        assertTrue(opened.await(5, TimeUnit.SECONDS))

        assertEquals(VpnStopOutcome.Confirmed, lifecycle.requestStop().await(5_000))
        assertTrue(
            "the lifecycle must report its own teardown so a reentrant libbox stop is ignored",
            teardownObserved.get(),
        )
        assertFalse(lifecycle.isTearingDown())
        assertTrue(
            "a reentrant stop must not block the thread that is closing the core",
            reentrantCallNanos.get() < TimeUnit.SECONDS.toNanos(1),
        )
        assertEquals(VpnStopOutcome.Confirmed, reentrantTicket.get()!!.await(5_000))
        assertEquals("the same core server must be closed once", 1, closed.get())
    }

    @Test
    fun staleTeardownDoesNotStopANewerStart() {
        val firstOpenEntered = CountDownLatch(1)
        val releaseFirstOpen = CountDownLatch(1)
        val opened = AtomicReference<String?>()
        val superseded = AtomicReference<String?>()
        val closed = AtomicInteger()
        val lifecycle = VpnCoreLifecycle<String>(
            executor = executor,
            open = { name ->
                if (name == "first") {
                    firstOpenEntered.countDown()
                    releaseFirstOpen.await(5, TimeUnit.SECONDS)
                }
            },
            close = { closed.incrementAndGet() },
            onOpened = { opened.set(it) },
            onSuperseded = { superseded.set(it) },
        )

        lifecycle.submit("first")
        assertTrue(firstOpenEntered.await(5, TimeUnit.SECONDS))
        val startedAt = System.nanoTime()
        val stop = lifecycle.requestStop()
        assertFast(startedAt)
        // A newer start arrives while the old one is still blocked.
        lifecycle.submit("second")

        releaseFirstOpen.countDown()
        // Release "second" immediately: its open is not blocked.
        assertEquals(VpnStopOutcome.Confirmed, stop.await(5_000))
        executor.submit { }.get(5, TimeUnit.SECONDS) // drain the queue

        assertEquals("second", opened.get())
        assertEquals("first", superseded.get())
        assertEquals("only the superseded attempt is torn down", 1, closed.get())
    }

    @Test
    fun timedOutStartDoesNotPublishOrPersistItsLateCompletion() {
        val registry = VpnStartRegistry()
        val openEntered = CountDownLatch(1)
        val releaseOpen = CountDownLatch(1)
        val published = AtomicReference<String?>()
        val persisted = AtomicBoolean(false)
        val closed = AtomicInteger()
        val lifecycleRef = AtomicReference<VpnCoreLifecycle<StartRequest>?>()
        val lifecycle = VpnCoreLifecycle<StartRequest>(
            executor = executor,
            open = {
                openEntered.countDown()
                releaseOpen.await(5, TimeUnit.SECONDS)
            },
            close = { closed.incrementAndGet() },
            onOpened = { request ->
                if (!registry.claimOutcome(request.token)) {
                    // The UI abandoned this start at its deadline: tear down this attempt.
                    lifecycleRef.get()!!.closeAbandoned(request.attempt)
                } else {
                    try {
                        persisted.set(true)
                        published.set(request.name)
                    } finally {
                        registry.publishOutcome(request.token, null)
                    }
                }
            },
        )
        lifecycleRef.set(lifecycle)

        val request = StartRequest("ui", registry.begin())
        lifecycle.submit(request) { request.attempt = it }
        assertTrue(openEntered.await(5, TimeUnit.SECONDS))

        // Exactly what VpnPlugin.start does when its 30 s deadline passes.
        assertEquals(VpnStartOutcome.TimedOut, registry.awaitOrAbandon(request.token, 20))

        releaseOpen.countDown()
        drain(2)

        assertNull("an abandoned start must not publish ON", published.get())
        assertFalse("an abandoned start must not persist its snapshot", persisted.get())
        assertEquals("the abandoned core is torn down", 1, closed.get())
    }

    @Test
    fun abandonedAttemptCleanupDoesNotCancelItsReplacement() {
        val registry = VpnStartRegistry()
        val openEntered = CountDownLatch(1)
        val releaseOpen = CountDownLatch(1)
        val published = AtomicReference<String?>()
        val closed = AtomicInteger()
        val replacement = StartRequest("replacement", registry.begin())
        val lifecycleRef = AtomicReference<VpnCoreLifecycle<StartRequest>?>()
        val lifecycle = VpnCoreLifecycle<StartRequest>(
            executor = executor,
            open = {
                openEntered.countDown()
                releaseOpen.await(5, TimeUnit.SECONDS)
            },
            close = { closed.incrementAndGet() },
            onOpened = { request ->
                if (request.name == "abandoned") {
                    // A newer start arrives exactly while the abandoned attempt finishes.
                    lifecycleRef.get()!!.submit(replacement) { replacement.attempt = it }
                }
                if (registry.claimOutcome(request.token)) {
                    published.set(request.name)
                    registry.publishOutcome(request.token, null)
                } else {
                    lifecycleRef.get()!!.closeAbandoned(request.attempt)
                }
            },
        )
        lifecycleRef.set(lifecycle)

        val abandoned = StartRequest("abandoned", registry.begin())
        lifecycle.submit(abandoned) { abandoned.attempt = it }
        assertTrue(openEntered.await(5, TimeUnit.SECONDS))
        assertEquals(
            VpnStartOutcome.TimedOut,
            registry.awaitOrAbandon(abandoned.token, 20),
        )

        releaseOpen.countDown()
        drain(3)

        assertEquals("the replacement must win the session", "replacement", published.get())
        assertEquals("only the abandoned attempt's core is torn down", 1, closed.get())
    }

    private fun drain(tasks: Int) {
        repeat(tasks) { executor.submit { }.get(5, TimeUnit.SECONDS) }
    }

    @Test
    fun queuedStartIsSupersededWithoutOpeningTheCore() {
        val firstOpenEntered = CountDownLatch(1)
        val releaseFirstOpen = CountDownLatch(1)
        val opened = AtomicReference<String?>()
        val superseded = AtomicReference<String?>()
        val lifecycle = VpnCoreLifecycle<String>(
            executor = executor,
            open = { name ->
                if (name == "first") {
                    firstOpenEntered.countDown()
                    releaseFirstOpen.await(5, TimeUnit.SECONDS)
                }
            },
            close = { },
            onOpened = { opened.set(it) },
            onSuperseded = { superseded.set(it) },
        )

        lifecycle.submit("first")
        assertTrue(firstOpenEntered.await(5, TimeUnit.SECONDS))
        lifecycle.submit("second")

        releaseFirstOpen.countDown()
        executor.submit { }.get(5, TimeUnit.SECONDS)

        assertEquals("second", opened.get())
        assertEquals("first", superseded.get())
    }

    @Test
    fun failedAttemptCleanupDoesNotCancelANewerStart() {
        val firstCloseEntered = CountDownLatch(1)
        val releaseFirstClose = CountDownLatch(1)
        val opened = AtomicReference<String?>()
        val failedFor = AtomicReference<String?>()
        val superseded = AtomicReference<String?>()
        val lifecycle = VpnCoreLifecycle<String>(
            executor = executor,
            open = { name -> if (name == "first") throw IllegalStateException("boom") },
            close = {
                firstCloseEntered.countDown()
                releaseFirstClose.await(5, TimeUnit.SECONDS)
            },
            onOpened = { opened.set(it) },
            onFailed = { name, _ -> failedFor.set(name) },
            onSuperseded = { superseded.set(it) },
        )

        lifecycle.submit("first")
        assertTrue(
            "the failed attempt must reach its (blocked) cleanup",
            firstCloseEntered.await(5, TimeUnit.SECONDS),
        )
        // The newer start arrives while the failed attempt's close is still blocked.
        lifecycle.submit("second")
        releaseFirstClose.countDown()
        executor.submit { }.get(5, TimeUnit.SECONDS)

        assertEquals("the newer start must not be cancelled", "second", opened.get())
        assertNull(
            "a failed attempt replaced by a newer start must not publish its failure",
            failedFor.get(),
        )
        assertEquals("first", superseded.get())

        val replaced = AtomicReference<Boolean>()
        val released = CountDownLatch(1)
        lifecycle.releaseFailed {
            replaced.set(it)
            released.countDown()
        }
        assertTrue(released.await(5, TimeUnit.SECONDS))
        assertTrue("the newer start already owns the session", replaced.get())
    }

    @Test
    fun failureReleaseMustNotCancelANewerStartSubmittedDuringPublication() {
        val failedEntered = CountDownLatch(1)
        val releaseFailure = CountDownLatch(1)
        val releaseReplaced = AtomicReference<Boolean>()
        val releaseDone = CountDownLatch(1)
        val opened = AtomicReference<String?>()
        val failedFor = AtomicReference<String?>()
        val lifecycleRef = AtomicReference<VpnCoreLifecycle<String>?>()
        val lifecycle = VpnCoreLifecycle<String>(
            executor = executor,
            open = { name -> if (name == "first") throw IllegalStateException("boom") },
            close = { },
            onOpened = { opened.set(it) },
            onFailed = { name, _ ->
                failedFor.set(name)
                failedEntered.countDown()
                // The service publishes the failure (notification/prefs) before asking the
                // lifecycle to release the session; a newer start can arrive in between.
                releaseFailure.await(5, TimeUnit.SECONDS)
                lifecycleRef.get()!!.releaseFailed {
                    releaseReplaced.set(it)
                    releaseDone.countDown()
                }
            },
        )
        lifecycleRef.set(lifecycle)

        lifecycle.submit("first")
        // A owns the session when it fails: its own token must still get the error.
        assertTrue(failedEntered.await(5, TimeUnit.SECONDS))
        // The newer start arrives while the failed attempt's failure publication runs.
        lifecycle.submit("second")
        releaseFailure.countDown()

        assertTrue(releaseDone.await(5, TimeUnit.SECONDS))
        assertTrue("the failure release must see the newer start", releaseReplaced.get())
        assertEquals("first", failedFor.get())
        executor.submit { }.get(5, TimeUnit.SECONDS)
        assertEquals(
            "the failed attempt's cleanup must not cancel the newer start",
            "second",
            opened.get(),
        )
    }

    @Test
    fun failedAttemptReleaseIsScopedToItsOwnSession() {
        val failed = CountDownLatch(1)
        val opened = AtomicReference<String?>()
        val lifecycle = VpnCoreLifecycle<String>(
            executor = executor,
            open = { name -> if (name == "first") throw IllegalStateException("boom") },
            close = { },
            onOpened = { opened.set(it) },
            onFailed = { _, _ -> failed.countDown() },
        )

        lifecycle.submit("first")
        assertTrue(failed.await(5, TimeUnit.SECONDS))

        val owned = AtomicReference<Boolean>()
        val firstRelease = CountDownLatch(1)
        lifecycle.releaseFailed {
            owned.set(it)
            firstRelease.countDown()
        }
        assertTrue(firstRelease.await(5, TimeUnit.SECONDS))
        assertFalse("the failed attempt owned the session", owned.get())

        lifecycle.submit("second")
        val replaced = AtomicReference<Boolean>()
        val secondRelease = CountDownLatch(1)
        lifecycle.releaseFailed {
            replaced.set(it)
            secondRelease.countDown()
        }
        assertTrue(secondRelease.await(5, TimeUnit.SECONDS))
        assertTrue("a newer start must not inherit the failed attempt's release", replaced.get())
    }

    @Test
    fun throwingCloseIsNotAConfirmedStopAndTheNextAttemptStillOpens() {
        val firstOpened = CountDownLatch(1)
        val opened = AtomicReference<String?>()
        val lifecycle = VpnCoreLifecycle<String>(
            executor = executor,
            open = { },
            close = { throw IllegalStateException("close failed") },
            onOpened = {
                opened.set(it)
                if (it == "first") firstOpened.countDown()
            },
        )

        lifecycle.submit("first")
        assertTrue(firstOpened.await(5, TimeUnit.SECONDS))

        assertEquals(VpnStopOutcome.Failed, lifecycle.requestStop().await(5_000))
        assertFalse("the slot must be released even when close throws", lifecycle.isTearingDown())

        lifecycle.submit("second")
        executor.submit { }.get(5, TimeUnit.SECONDS)
        assertEquals("the next attempt must be able to open", "second", opened.get())
    }

    @Test
    fun throwingCloseDuringAFailedStartStillReleasesTheSlot() {
        val failed = CountDownLatch(1)
        val opened = AtomicReference<String?>()
        val lifecycle = VpnCoreLifecycle<String>(
            executor = executor,
            open = { name -> if (name == "first") throw IllegalStateException("boom") },
            close = { throw IllegalStateException("close failed") },
            onOpened = { opened.set(it) },
            onFailed = { _, _ -> failed.countDown() },
        )

        lifecycle.submit("first")
        assertTrue(failed.await(5, TimeUnit.SECONDS))
        assertFalse(lifecycle.isTearingDown())

        lifecycle.submit("second")
        executor.submit { }.get(5, TimeUnit.SECONDS)
        assertEquals("second", opened.get())
    }

    @Test
    fun stopAfterAFailedStopIsNotConfirmedByANoOpStop() {
        val opened = CountDownLatch(1)
        val closeFails = AtomicBoolean(true)
        val lifecycle = VpnCoreLifecycle<String>(
            executor = executor,
            open = { },
            close = {
                if (closeFails.get()) throw IllegalStateException("close failed")
            },
            onOpened = { opened.countDown() },
        )

        lifecycle.submit("first")
        assertTrue(opened.await(5, TimeUnit.SECONDS))
        assertEquals(VpnStopOutcome.Failed, lifecycle.requestStop().await(5_000))

        // The failed close already released the slot, so this retry has nothing to close.
        closeFails.set(false)
        assertEquals(
            "a no-op stop must not confirm while the earlier teardown is unresolved",
            VpnStopOutcome.Failed,
            lifecycle.requestStop().await(5_000),
        )
    }

    @Test
    fun stopAfterAnIncompleteFailedStartCleanupIsNotConfirmed() {
        val failed = CountDownLatch(1)
        val lifecycle = VpnCoreLifecycle<String>(
            executor = executor,
            open = { throw IllegalStateException("open failed") },
            close = { throw IllegalStateException("close failed") },
            onFailed = { _, _ -> failed.countDown() },
        )

        lifecycle.submit("first")
        assertTrue(failed.await(5, TimeUnit.SECONDS))

        // The failure cleanup threw, released the slot and left the session unresolved:
        // the next stop has nothing to close but must not report a confirmed disconnect.
        assertEquals(
            "an incomplete failure cleanup must keep the session uncertain",
            VpnStopOutcome.Failed,
            lifecycle.requestStop().await(5_000),
        )
    }

    @Test
    fun submittedOrFailedReplacementDoesNotClearTheUncertainty() {
        val opened = CountDownLatch(1)
        val replacementFailed = CountDownLatch(1)
        val closeFails = AtomicBoolean(true)
        val lifecycle = VpnCoreLifecycle<String>(
            executor = executor,
            open = { name ->
                if (name == "replacement") throw IllegalStateException("still broken")
            },
            close = {
                if (closeFails.get()) throw IllegalStateException("close failed")
            },
            onOpened = { opened.countDown() },
            onFailed = { _, _ -> replacementFailed.countDown() },
        )

        lifecycle.submit("first")
        assertTrue(opened.await(5, TimeUnit.SECONDS))
        assertEquals(VpnStopOutcome.Failed, lifecycle.requestStop().await(5_000))

        // A replacement is submitted but never opens; its cleanup succeeds.
        closeFails.set(false)
        lifecycle.submit("replacement")
        assertTrue(replacementFailed.await(5, TimeUnit.SECONDS))

        assertEquals(
            "only a core that actually opened may clear the unresolved teardown",
            VpnStopOutcome.Failed,
            lifecycle.requestStop().await(5_000),
        )
    }

    @Test
    fun successfulReplacementSupersedesTheUncertainty() {
        val firstOpened = CountDownLatch(1)
        val replacementOpened = CountDownLatch(1)
        val closeFails = AtomicBoolean(true)
        val lifecycle = VpnCoreLifecycle<String>(
            executor = executor,
            open = { },
            close = {
                if (closeFails.get()) throw IllegalStateException("close failed")
            },
            onOpened = { name ->
                if (name == "first") firstOpened.countDown() else replacementOpened.countDown()
            },
        )

        lifecycle.submit("first")
        assertTrue(firstOpened.await(5, TimeUnit.SECONDS))
        assertEquals(VpnStopOutcome.Failed, lifecycle.requestStop().await(5_000))

        // A core that actually comes up owns the shared resources the failed teardown
        // could not release: from here on a clean stop is confirmable again.
        closeFails.set(false)
        lifecycle.submit("replacement")
        assertTrue(replacementOpened.await(5, TimeUnit.SECONDS))
        assertEquals(VpnStopOutcome.Confirmed, lifecycle.requestStop().await(5_000))
    }

    @Test
    fun stopBeforeAnyStartConfirmsWithoutClosingAnything() {
        val closed = AtomicInteger()
        val lifecycle = VpnCoreLifecycle<String>(
            executor = executor,
            open = { },
            close = { closed.incrementAndGet() },
        )

        assertEquals(VpnStopOutcome.Confirmed, lifecycle.requestStop().await(5_000))
        assertEquals(0, closed.get())
    }

    @Test
    fun blockedWorkerDoesNotHoldTheLifecycleLock() {
        val openEntered = CountDownLatch(1)
        val releaseOpen = CountDownLatch(1)
        val closed = AtomicInteger()
        val lifecycle = VpnCoreLifecycle<String>(
            executor = executor,
            open = {
                openEntered.countDown()
                releaseOpen.await(5, TimeUnit.SECONDS)
            },
            close = { closed.incrementAndGet() },
        )

        lifecycle.submit("blocked")
        assertTrue(openEntered.await(5, TimeUnit.SECONDS))

        // requestStop/await also take the lifecycle lock; a worker blocked inside open()
        // must not hold it, otherwise this test would hang.
        val startedAt = System.nanoTime()
        val stop = lifecycle.requestStop()
        assertFast(startedAt)
        assertEquals(VpnStopOutcome.TimedOut, stop.await(100))

        releaseOpen.countDown()
        assertEquals(VpnStopOutcome.Confirmed, stop.await(5_000))
        assertEquals(1, closed.get())
    }
}

private class StartRequest(val name: String, val token: Long) {
    var attempt = -1L
}
