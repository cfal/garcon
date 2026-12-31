package com.garconcode.garcon

import com.garconcode.garcon.policy.CanonicalUrl
import com.garconcode.garcon.session.*
import org.junit.Assert.*
import org.junit.Test

class ConnectionStateTest {
    private var now = 0L
    private val state = ConnectionState(37) { now }
    private val server = "https://a.test/m/"
    private val lan = "http://nas.local/"
    private fun url(text: String) = requireNotNull(CanonicalUrl.parse(text))
    private val page = url(server + "room#entry")

    private fun submit(target: String, machine: ConnectionState = state): Long =
        (machine.submit(target, " Name ").single() as Effect.Save).attempt

    private fun connect(): Long {
        val id = submit(server)
        val start = state.saved(id, false)
        assertTrue(start.first() is Effect.Create)
        assertEquals(Effect.Load(id, id, url(server), false), start[1])
        assertEquals(listOf(Effect.Attach(id), Effect.Chooser(false)), state.commit(id, page))
        return id
    }

    @Test fun validationAndSaveFailuresNeverCreateViews() {
        assertTrue(state.submit("file:///bad", null).single() is Effect.Chooser)
        val id = submit(server)
        assertEquals(listOf(Effect.Chooser(true, "conflict")), state.saved(id, true, "conflict"))
        assertTrue(state.saved(id, true).isEmpty())
        assertTrue(state.retry(true).isEmpty())
    }

    @Test fun permissionFencesLoadButEitherAnswerContinues() {
        val first = submit(lan)
        assertEquals(Effect.AskPermission(first), state.saved(first, false).last())
        assertTrue(state.deadline(first, null).isEmpty())
        assertEquals(listOf(Effect.Retire(first)), state.cancel())
        val second = submit(lan)
        state.saved(second, false)
        assertTrue(state.permissionResult(first).isEmpty())
        assertTrue(state.commit(first, url(lan)).isEmpty())
        assertEquals(listOf(Effect.Load(second, second, url(lan), false), Effect.Deadline(second, 10_000)),
            state.permissionResult(second))
        assertTrue(state.permissionResult(second).isEmpty())
        assertEquals(listOf(Effect.ReadPermission), state.resume())
        val legacy = ConnectionState(36) { now }
        assertTrue(legacy.saved(submit(lan, legacy), false).none { it is Effect.AskPermission })
    }

    @Test fun failedCandidatePreservesLiveSessionUntilReplacementCommits() {
        val live = connect()
        assertEquals(listOf(Effect.Chooser(true)), state.switchServer(live))
        val next = submit(lan)
        state.saved(next, true)
        assertTrue(state.commit(next, page).isEmpty())
        assertEquals(listOf(Effect.Retire(next), Effect.Chooser(true, "offline")), state.failure(next, "offline"))
        assertEquals(page.text, state.snapshot("", "").route)
        val retry = (state.retry(false).last() as Effect.AskPermission).attempt
        assertNotEquals(next, retry)
        state.permissionResult(retry)
        assertTrue(state.commit(next, url(lan)).isEmpty())
        assertEquals(listOf(Effect.Attach(retry), Effect.Retire(live), Effect.Chooser(false)),
            state.commit(retry, url(lan)))
        assertTrue(state.switchServer(live).isEmpty())
        state.switchServer(retry)
        assertEquals(listOf(Effect.Chooser(false)), state.cancel())
    }

    @Test fun reloadUsesExistingViewAndRetryUsesNewCandidate() {
        val live = connect()
        val id = submit(server)
        assertEquals(listOf(Effect.Chooser(false), Effect.Load(id, live, page, true), Effect.Deadline(id, 10_000)),
            state.saved(id, false))
        assertEquals(listOf(Effect.Chooser(true, "timeout")), state.failure(id, "timeout"))
        assertEquals(listOf(Effect.Chooser(false)), state.cancel())
        val second = submit(server)
        state.saved(second, true)
        state.failure(second, "offline", false)
        assertTrue(state.switchServer(live).isEmpty())
        val retry = state.retry(false)
        assertTrue(retry.first() is Effect.Create)
        assertTrue(retry.last() is Effect.AskPermission)
        assertTrue(state.cancel().none { it == Effect.Chooser(false) })
    }

    @Test fun monotonicDeadlineExtendsOnceOnlyForInMountProvisionalLoad() {
        val id = submit(server)
        state.saved(id, true)
        now = 9_999
        assertTrue(state.deadline(id, page).isEmpty())
        now++
        assertEquals(listOf(Effect.Deadline(id, 20_000)), state.deadline(id, page))
        now = 29_999
        assertTrue(state.deadline(id, page).isEmpty())
        now++
        assertEquals(listOf(Effect.Retire(id), Effect.Chooser(true, "The server did not respond in time.")),
            state.deadline(id, page))
        val next = (state.retry(true).first() as Effect.Create).session
        now += 10_000
        assertEquals(Effect.Retire(next), state.deadline(next, url(lan)).first())
    }

    @Test fun recreationPreservesDraftAndOnlyInMountRoutes() {
        val live = connect()
        state.routeChanged(live, url(server + "next"))
        state.routeChanged(live, url(lan))
        state.switchServer(live)
        val snapshot = state.snapshot("draft", "alias")
        assertEquals(Snapshot(server, "Name", server + "next", true, "draft", "alias"), snapshot)
        val restored = ConnectionState(37) { now }
        val load = restored.restore(snapshot, true).filterIsInstance<Effect.Load>().single()
        assertEquals(snapshot.route, load.route.text)
        assertEquals(Effect.Chooser(true), restored.commit(load.attempt, load.route).last())
        val fallback = ConnectionState(37) { now }.restore(snapshot.copy(route = lan), true)
        assertEquals(server, fallback.filterIsInstance<Effect.Load>().single().route.text)
    }
}
