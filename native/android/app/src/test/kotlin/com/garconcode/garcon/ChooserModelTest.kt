package com.garconcode.garcon

import com.garconcode.garcon.chooser.ChooserModel
import com.garconcode.garcon.chooser.ChooserStatus
import com.garconcode.garcon.policy.Deployment
import com.garconcode.garcon.session.Destination
import com.garconcode.garcon.store.SavedSelection
import org.junit.Assert.*
import org.junit.Test

class ChooserModelTest {
    @Test fun loadingAndAttemptsDisableBothSubmitPaths() {
        val model = ChooserModel()
        assertFalse(model.canSubmit)
        model.saved = SavedSelection()
        model.first = model.first.copy(url = " HTTP://example.test")
        assertTrue(model.first.insecure)
        model.first = model.first.copy(url = "\u0085http://example.test")
        assertTrue(model.first.insecure)
        assertTrue(model.canSubmit)
        assertFalse(model.hasOpenConnection)
        model.present(null, Destination(Deployment.parse("https://host.test/"), null), null, null)
        assertFalse(model.canSubmit)
        assertTrue(model.hasOpenConnection)
    }

    @Test fun canonicalRecentFillsAndManualNameSurvivesEdits() {
        val model = ChooserModel()
        model.saved = SavedSelection().select(Deployment.parse("https://host.test/"), "Work")
        model.openEdit(model.rows.single())
        assertEquals("Work", model.dialog?.name)
        model.editDialogAddress("https://other.test/")
        assertEquals("", model.dialog?.name)
        model.editDialogName("Draft")
        model.editDialogAddress("https://other.test/mount")
        assertEquals("Draft", model.dialog?.name)
        model.openEdit(model.rows.single())
        assertEquals("Work", model.dialog?.name)
        assertFalse(model.dialog!!.insecure)
    }

    @Test fun transientRowsAndDialogDraftsKeepTheirIdentity() {
        val model = ChooserModel()
        val destination = Destination(Deployment.parse("https://candidate.test/"), "Candidate")
        val selection = SavedSelection().select(destination.deployment, destination.name)
        model.saved = selection
        model.present(null, null, destination, "offline")
        model.saved = selection.removeRecent(destination.deployment.url.text)
        val failed = model.rows.single()
        assertFalse(failed.saved)
        assertEquals(ChooserStatus.FAILED, failed.status)
        assertEquals("offline Tap to retry.", failed.failure)
        model.openEdit(failed)
        assertNull(model.dialog?.originalUrl)
        assertEquals("Candidate", model.dialog?.name)
        model.present(null, destination, null, null)
        assertEquals(ChooserStatus.CONNECTING, model.rows.single().status)
        assertEquals(destination, model.pending)
    }

    @Test fun savedRowEditKeepsOriginalAddress() {
        val model = ChooserModel()
        val deployment = Deployment.parse("https://host.test/")
        model.saved = SavedSelection().select(deployment, "Work")
        model.present(Destination(deployment, "Work"), null, null, null)
        val row = model.rows.single()
        assertEquals(ChooserStatus.OPEN, row.status)
        model.openEdit(row)
        assertEquals(deployment.url.text, model.dialog?.originalUrl)
        model.editDialogAddress("https://other.test/")
        assertEquals("", model.dialog?.name)
        model.editDialogName("Draft")
        assertEquals("Draft", model.dialog?.name)
    }

    @Test fun failedAndPendingStatusesTakePriorityOverOpen() {
        val model = ChooserModel()
        val destination = Destination(Deployment.parse("https://host.test/"), "Work")
        model.saved = SavedSelection().select(destination.deployment, destination.name)
        model.present(destination, null, destination, "offline")
        assertEquals(ChooserStatus.FAILED, model.rows.single().status)
        assertEquals("offline Tap to retry.", model.rows.single().failure)
        model.present(destination, destination, null, null)
        assertEquals(ChooserStatus.CONNECTING, model.rows.single().status)
    }

    @Test fun duplicateRecentsAndSupplementaryInitialsAreSafeForDisplay() {
        val url = "https://host.test/"
        val name = "\uD800\uDC00"
        val model = ChooserModel()
        model.saved = SavedSelection(recents = listOf(url, url), names = mapOf(url to name))
        assertEquals(1, model.rows.size)
        assertEquals(name, model.rows.single().initial)
    }
}
