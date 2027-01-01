package com.garconcode.garcon

import com.garconcode.garcon.policy.CanonicalUrl
import com.garconcode.garcon.policy.Deployment
import com.garconcode.garcon.session.*
import com.garconcode.garcon.store.SavedSelection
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
        (machine.submit(Destination(Deployment.parse(target), SavedSelection.serverName(" Name "))).single() as Effect.Save).attempt

    private fun connect(): Long {
        val id = submit(server)
        val start = state.saved(id, false)
        assertTrue(start.first() is Effect.Create)
        assertEquals(Effect.Load(id, id, url(server), false), start[1])
        assertEquals(listOf(Effect.Attach(id), Effect.Chooser(false)), state.commit(id, page))
        return id
    }

    @Test fun validationAndSaveFailuresNeverCreateViews() {
        val id = submit(server)
        assertEquals(listOf(Effect.Chooser(true, "conflict")), state.saved(id, true, "conflict"))
        assertTrue(state.saved(id, true).isEmpty())
        assertTrue(state.retry(true).isEmpty())
    }

    @Test fun permissionFencesLoadAndOutstandingAnswerUsesLatestAttempt() {
        val first = submit(lan)
        assertEquals(Effect.AskPermission, state.saved(first, false).last())
        assertTrue(state.deadline(first, null).isEmpty())
        assertEquals(listOf(Effect.Retire(first)), state.cancel())
        val second = submit(lan)
        state.saved(second, false)
        assertTrue(state.commit(first, url(lan)).isEmpty())
        assertEquals(listOf(Effect.Load(second, second, url(lan), false), Effect.Deadline(second, 10_000)),
            state.permissionResult())
        assertTrue(state.permissionResult().isEmpty())
        assertTrue(state.resume(granted = true).isEmpty())
        val legacy = ConnectionState(36) { now }
        assertTrue(legacy.saved(submit(lan, legacy), false).none { it is Effect.AskPermission })
    }

    @Test fun answerBeforeRestoreSatisfiesOnlyThatAttempt() {
        val snapshot = Snapshot(lan, "Name", lan, true)
        val restored = ConnectionState(37) { now }
        restored.incoming = snapshot
        assertTrue(restored.permissionResult().isEmpty())
        restored.incoming = null
        val effects = restored.restore(snapshot, false)
        assertTrue(effects.none { it is Effect.AskPermission })
        val load = effects.filterIsInstance<Effect.Load>().single()
        assertEquals(lan, load.route.text)
        restored.commit(load.attempt, load.route)
        val next = submit("http://other.local/", restored)
        assertEquals(Effect.AskPermission, restored.saved(next, false).last())
    }

    @Test fun answerAfterRestoreContinuesWithoutAnotherPrompt() {
        val snapshot = Snapshot(lan, "Name", lan, true)
        val restored = ConnectionState(37) { now }
        restored.restore(snapshot, false).filterIsInstance<Effect.AskPermission>().single()
        val load = restored.permissionResult().filterIsInstance<Effect.Load>().single()
        assertEquals(load.attempt, restored.activeAttempt)
        assertTrue(restored.permissionResult().isEmpty())
    }

    @Test fun restoreWithOutstandingPromptWaitsForPublicHostnameAnswer() {
        val target = "http://public.test/"
        val snapshot = Snapshot(target, null, target, true)
        val restored = ConnectionState(37) { now }
        val effects = restored.restore(snapshot, granted = false, permissionOutstanding = true)
        assertTrue(effects.none { it is Effect.Load })
        assertTrue(effects.any { it is Effect.AskPermission })
        val load = restored.permissionResult().filterIsInstance<Effect.Load>().single()
        assertEquals(target, load.route.text)
        assertTrue(restored.permissionResult().none { it is Effect.Load })
    }

    @Test fun answerAfterCancelDoesNotSuppressNextPrompt() {
        val first = submit(lan)
        state.saved(first, false)
        state.cancel()
        assertTrue(state.permissionResult().isEmpty())
        val second = submit(lan)
        assertEquals(Effect.AskPermission, state.saved(second, false).last())
    }

    @Test fun retryAfterDeniedPermissionPromptsAgain() {
        val first = submit(lan)
        state.saved(first, false)
        state.permissionResult()
        state.failure(first, "denied")
        val retry = state.retry(false)
        assertTrue(retry.last() is Effect.AskPermission)
        assertTrue(state.permissionResult().any { it is Effect.Load })
    }

    @Test fun unusedRestoredAnswerDoesNotSuppressLaterPrompt() {
        val snapshot = Snapshot(null, null, null, true)
        val restored = ConnectionState(37) { now }
        restored.incoming = snapshot
        restored.permissionResult()
        restored.incoming = null
        assertEquals(listOf(Effect.Chooser(true)), restored.restore(snapshot, false))
        val next = submit(lan, restored)
        assertEquals(Effect.AskPermission, restored.saved(next, false).last())
    }

    @Test fun failedCandidatePreservesLiveSessionUntilReplacementCommits() {
        val live = connect()
        assertEquals(listOf(Effect.Chooser(true)), state.switchServer(live))
        val next = submit(lan)
        state.saved(next, true)
        assertTrue(state.commit(next, page).isEmpty())
        assertEquals(listOf(Effect.Retire(next), Effect.Chooser(true, "offline")), state.failure(next, "offline"))
        assertEquals(page.text, state.snapshot().route)
        state.retry(false)
        val retryId = requireNotNull(state.activeAttempt)
        assertNotEquals(next, retryId)
        state.permissionResult()
        assertTrue(state.commit(next, url(lan)).isEmpty())
        assertEquals(listOf(Effect.Attach(retryId), Effect.Retire(live), Effect.Chooser(false)),
            state.commit(retryId, url(lan)))
        assertTrue(state.switchServer(live).isEmpty())
        state.switchServer(retryId)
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
        assertEquals(listOf(Effect.Timeout(id, id)), state.deadline(id, page))
        state.failure(id, "timeout")
        val next = (state.retry(true).first() as Effect.Create).session
        now += 10_000
        assertEquals(listOf(Effect.Timeout(next, next)), state.deadline(next, url(lan)))
    }

    @Test fun recreationPreservesDraftAndOnlyInMountRoutes() {
        val live = connect()
        state.routeChanged(live, url(server + "next"))
        state.routeChanged(live, url(lan))
        state.switchServer(live)
        val snapshot = state.snapshot()
        assertEquals(Snapshot(server, "Name", server + "next", true), snapshot)
        val restored = ConnectionState(37) { now }
        val load = restored.restore(snapshot, true).filterIsInstance<Effect.Load>().single()
        assertEquals(snapshot.route, load.route.text)
        assertEquals(Effect.Chooser(true), restored.commit(load.attempt, load.route).last())
        val fallback = ConnectionState(37) { now }.restore(snapshot.copy(route = lan), true)
        assertEquals(server, fallback.filterIsInstance<Effect.Load>().single().route.text)
    }
    @Test fun firstRendererFailureRebuildsAndSecondStops() {
        val live = connect()
        val recovery = state.rendererGone(live, resumed = true, granted = true)
        val load = recovery.filterIsInstance<Effect.Load>().single()
        assertEquals(page, load.route)
        assertNotEquals(live, load.session)
        state.commit(load.attempt, load.route)
        now += 14_999
        assertEquals(listOf(Effect.Retire(load.session),
            Effect.Chooser(true, "WebView stopped unexpectedly. Reopen Garcon to try again.")),
            state.rendererGone(load.session, resumed = true, granted = true))
        assertNull(state.pendingDestination)
    }

    @Test fun refusedOriginFailsBeforePermissionOrNetwork() {
        val id = submit(lan)
        state.saved(id, false)
        assertEquals(listOf(Effect.Retire(id), Effect.Chooser(true, "invalid")),
            state.failure(id, "invalid"))
        assertTrue(state.permissionResult().isEmpty())
    }

    @Test fun sentinelReloadUsesCurrentRouteWithoutSaving() {
        val live = connect()
        val action = state.reload(live).first() as Effect.Load
        assertEquals(page, action.route)
        assertTrue(action.reload)
        assertTrue(state.reload(live).isEmpty())
        state.commit(action.attempt, page)
        state.switchServer(live)
        assertTrue(state.reload(live).isEmpty())
    }

    @Test fun expiredReloadDoesNotExposeUncommittedDocumentOnCancel() {
        val live = connect()
        val attempt = (state.reload(live).first() as Effect.Load).attempt
        now += 10_000
        assertEquals(listOf(Effect.Timeout(live, attempt)), state.deadline(attempt, null))
        state.failure(attempt, "timeout", false)
        assertTrue(state.cancel().isEmpty())
        assertTrue(state.switchServer(live).isEmpty())
    }

    @Test fun onlyLiveDocumentLossOffersRetry() {
        val id = connect()
        assertTrue(state.documentLost(id + 1, "late").isEmpty())
        assertEquals(listOf(Effect.Chooser(true, "offline")), state.documentLost(id, "offline"))
        assertNotNull(state.failedDestination)
        assertTrue(state.cancel().isEmpty())
        assertTrue(state.switchServer(id).isEmpty())
    }

    @Test fun draftEditsAndInvalidSubmissionDiscardFailure() {
        for (edit in listOf(true, false)) {
            val id = submit(server)
            state.saved(id, true)
            state.failure(id, "offline")
            assertNotNull(state.failedDestination)
            if (edit) state.draftChanged() else submit(server)
            assertNull(state.failedDestination)
            assertTrue(state.retry(true).isEmpty())
        }
    }

    @Test fun backgroundCrashInvalidatesPendingReloadSaveBeforeResume() {
        val live = connect()
        val save = submit(server)
        assertEquals(listOf(Effect.Retire(live)), state.rendererGone(live, resumed = false, granted = true))
        assertNull(state.openDestination)
        assertNull(state.pendingDestination)
        assertTrue(state.saved(save, true).isEmpty())
        assertTrue(state.commit(save, page).isEmpty())
        assertEquals(page.text, state.snapshot().route)
        val recovery = state.resume(granted = true)
        val replacement = recovery.filterIsInstance<Effect.Create>().single()
        assertNotEquals(live, replacement.session)
        val load = recovery.filterIsInstance<Effect.Load>().single()
        assertEquals(replacement.session, load.session)
        assertEquals(page, load.route)
        assertFalse(load.reload)
        assertTrue(state.resume(granted = true).isEmpty())
    }

    @Test fun newerSubmissionSupersedesDeferredRecovery() {
        state.rendererGone(connect(), resumed = false, granted = true)
        val save = submit(lan)
        assertTrue(state.resume(granted = true).isEmpty())
        assertEquals(url(lan), state.saved(save, true).filterIsInstance<Effect.Load>().single().route)
    }

    @Test fun repeatWindowStartsAtCrashRatherThanResume() {
        state.rendererGone(connect(), resumed = false, granted = true)
        now += 16_000
        val load = state.resume(true).filterIsInstance<Effect.Load>().single()
        state.commit(load.attempt, page)
        assertTrue(state.rendererGone(load.session, resumed = true, granted = true).any { it is Effect.Create })
    }

    private fun loseCoveredPage(edited: Boolean, crash: Boolean = false) {
        val live = connect()
        state.switchServer(live)
        val next = submit(lan)
        state.saved(next, true)
        state.failure(next, "offline")
        if (edited) state.draftChanged()
        if (crash) {
            assertEquals(listOf(Effect.Retire(live)), state.rendererGone(live, resumed = false, granted = true))
            assertNull(state.openDestination)
            assertFalse(state.canCancel)
            assertTrue(state.resume(granted = true).isEmpty())
            assertTrue(state.snapshot().chooserVisible)
        } else {
            assertTrue(state.documentLost(live, "lost").isEmpty())
        }
        assertEquals(!edited, state.failedDestination != null)
        val retry = state.retry(true)
        if (edited) assertTrue(retry.isEmpty())
        else assertEquals(url(lan), retry.filterIsInstance<Effect.Load>().single().route)
        assertFalse(state.cancel().contains(Effect.Chooser(false)))
    }

    @Test fun coveredLossKeepsFailedSwitchTarget() = loseCoveredPage(false)
    @Test fun coveredLossDoesNotReviveEditedRetry() = loseCoveredPage(true)

    @Test fun coveredCrashKeepsFailedSwitchTarget() = loseCoveredPage(false, crash = true)
    @Test fun coveredCrashDoesNotReviveEditedRetry() = loseCoveredPage(true, crash = true)

    @Test fun coveredCrashCancelsSameServerSave() {
        val live = connect()
        state.switchServer(live)
        val save = submit(server)
        assertEquals(listOf(Effect.Retire(live)), state.rendererGone(live, resumed = false, granted = true))
        assertNull(state.pendingDestination)
        assertTrue(state.saved(save, true).isEmpty())
        assertTrue(state.resume(granted = true).isEmpty())
    }

    @Test fun coveredCrashKeepsDifferentServerSaveAndAttachesOnce() {
        val live = connect()
        state.switchServer(live)
        val save = submit(lan)
        assertEquals(listOf(Effect.Retire(live)), state.rendererGone(live, resumed = true, granted = true))
        assertEquals(url(lan), state.pendingDestination?.route)
        val start = state.saved(save, true)
        assertEquals(save, (start.first() as Effect.Create).session)
        assertEquals(lan, (start.first() as Effect.Create).deployment.url.text)
        assertEquals(Effect.Load(save, save, url(lan), false), start[1])
        assertEquals(listOf(Effect.Attach(save), Effect.Chooser(false)), state.commit(save, url(lan)))
        assertEquals(Snapshot(lan, "Name", lan, false), state.snapshot())
    }

    @Test fun firstSubmissionRestoresOnlyAfterItsSaveCompletes() {
        val id = submit(server)
        val unsaved = state.snapshot()
        assertEquals(Snapshot(null, null, null, true), unsaved)
        assertTrue(ConnectionState(37) { now }.restore(unsaved, true).none { it is Effect.Create })
        state.saved(id, true)
        val saved = state.snapshot()
        assertEquals(Snapshot(server, "Name", server, false), saved)
        assertEquals(url(server), ConnectionState(37) { now }.restore(saved, true)
            .filterIsInstance<Effect.Load>().single().route)
    }

    @Test fun staleCompletionOfCancelledSubmissionLeavesReplacementActive() {
        val first = submit(server)
        assertTrue(state.cancel().isEmpty())
        val second = submit(lan)
        assertTrue(state.saved(first, true).isEmpty())
        assertTrue(state.saved(first, true, "Unable to save server settings.").isEmpty())
        assertEquals(second, state.activeAttempt)
        assertEquals(url(lan), state.pendingDestination?.route)
        val start = state.saved(second, true)
        assertEquals(second, (start.first() as Effect.Create).session)
        assertEquals(Effect.Load(second, second, url(lan), false), start[1])
        assertEquals(listOf(Effect.Attach(second), Effect.Chooser(false)), state.commit(second, url(lan)))
    }

    @Test fun clearedBrowserAttemptLeavesPostedFailureInCharge() {
        val live = connect()
        val id = state.reload(live).filterIsInstance<Effect.Load>().single().attempt
        now += 10_000
        assertTrue(state.deadline(null, page).isEmpty())
        assertEquals(listOf(Effect.Chooser(true, "SSL error")), state.failure(id, "SSL error", true))
        assertEquals(listOf(Effect.Chooser(false)), state.cancel())
    }

    @Test fun repeatedRecreationKeepsDraftAndIntendedVisibility() {
        for (visible in listOf(false, true)) {
            val original = Snapshot(server, "Name", page.text, visible)
            val restored = ConnectionState(37) { now }
            restored.incoming = original
            assertEquals(original, restored.snapshot())
            restored.incoming = null
            restored.restore(original, true)
            val again = restored.snapshot()
            assertEquals(original, again)
            val next = ConnectionState(37) { now }
            val load = next.restore(again, true).filterIsInstance<Effect.Load>().single()
            assertEquals(Effect.Chooser(visible), next.commit(load.attempt, load.route).last())
        }
    }

    @Test fun recoveryOverlayDoesNotBecomeSavedChooser() {
        val live = connect()
        val original = state.snapshot()
        state.rendererGone(live, resumed = true, granted = true)
        assertEquals(original, state.snapshot())
    }
}
