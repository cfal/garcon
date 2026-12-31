package com.garconcode.garcon

import com.garconcode.garcon.chooser.ChooserModel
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
        model.edit(" HTTP://example.test")
        assertTrue(model.insecure)
        model.edit("\u0085http://example.test")
        assertTrue(model.insecure)
        assertTrue(model.canSubmit)
        model.busy = true
        assertFalse(model.canSubmit)
    }

    @Test fun canonicalRecentFillsAndManualNameSurvivesEdits() {
        val model = ChooserModel()
        model.saved = SavedSelection().select(Deployment.parse("https://host.test/"), "Work")
        model.edit("https://HOST.test")
        assertEquals("Work", model.name)
        model.edit("https://other.test/")
        assertEquals("", model.name)
        model.fill("https://other.test/", "Draft")
        model.edit("https://other.test/mount")
        assertEquals("Draft", model.name)
        model.fill("https://host.test/")
        assertEquals("Work", model.name)
        assertFalse(model.insecure)
    }

    @Test fun transientRowsAndDialogDraftsKeepTheirIdentity() {
        val model = ChooserModel()
        val destination = Destination(Deployment.parse("https://candidate.test/"), "Candidate")
        val selection = SavedSelection().select(destination.deployment, destination.name)
        model.saved = selection
        model.present(null, null, destination, "offline", true)
        model.saved = selection.removeRecent(destination.deployment.url.text)
        val failed = model.rows.single()
        assertFalse(failed.saved)
        assertEquals("offline Tap to retry.", failed.failure)
        model.openEdit(failed)
        assertNull(model.dialog?.originalUrl)
        assertEquals("Candidate", model.dialog?.name)
        model.present(null, destination, null, null, true)
        assertTrue(model.rows.single().connecting)
        assertEquals(destination, model.pending)
    }

    @Test fun savedRowEditKeepsOriginalAddress() {
        val model = ChooserModel()
        val deployment = Deployment.parse("https://host.test/")
        model.saved = SavedSelection().select(deployment, "Work")
        model.present(Destination(deployment, "Work"), null, null, null, true)
        val row = model.rows.single()
        assertTrue(row.opened)
        model.openEdit(row)
        assertEquals(deployment.url.text, model.dialog?.originalUrl)
        model.editDialogAddress("https://other.test/")
        assertEquals("", model.dialog?.name)
        model.editDialogName("Draft")
        assertEquals("Draft", model.dialog?.name)
    }
}
