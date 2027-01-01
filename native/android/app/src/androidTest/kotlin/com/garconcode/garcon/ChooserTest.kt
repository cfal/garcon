package com.garconcode.garcon

import android.os.SystemClock
import com.garconcode.garcon.policy.Deployment
import com.garconcode.garcon.store.SavedSelection
import com.garconcode.garcon.store.SelectionStore
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

class ChooserTest {
    @get:Rule val app = GarconRule()

    private fun blockSettings() {
        val file = File(app.instrumentation.targetContext.dataDir, "servers.json")
        file.delete()
        assertTrue(file.mkdir())
        File(file, "block").writeText("blocked")
    }

    @Test fun invalidUrlAndHttpWarning() {
        app.setField("address", "file:///blocked")
        app.clickTag("connect")
        app.status("Use an HTTP or HTTPS server URL.")
        app.scenario.recreate()
        app.status("Use an HTTP or HTTPS server URL.")
        assertEquals("file:///blocked", app.fieldText("address"))
        app.setField("address", app.base)
        app.eventually("insecure visible") { app.exists("insecure") }
        assertTrue(app.enabled("connect"))
    }

    @Test fun currentRowReturnsWithoutReload() {
        app.submit()
        app.opened()
        app.takeRequest("/mount/")
        app.evaluate("sessionStorage.setItem('test','yes')")
        app.openChooser()
        app.clickRow(app.base)
        app.opened()
        app.awaitJs("sessionStorage.getItem('test')==='yes'")
        assertEquals(1, app.server.requestCount)
    }

    @Test fun differentServerGetsFreshSession() {
        app.connect()
        val first = app.ui { requireNotNull(live) }
        app.evaluate("sessionStorage.setItem('test','yes')")
        app.openChooser()
        app.submit(app.outside)
        app.opened(app.outside)
        app.awaitJs("sessionStorage.getItem('test')===null")
        assertTrue(app.ui { first.retired })
        app.openChooser()
        app.submit()
        app.opened(app.base)
        assertNotSame(first.view, app.ui { live?.view })
        app.awaitJs("sessionStorage.getItem('test')===null")
    }

    private fun changeFailedTarget(current: Boolean) {
        app.submit(app.outside)
        app.opened()
        app.openChooser()
        app.respond = { okhttp3.mockwebserver.MockResponse().setResponseCode(502) }
        app.submit()
        app.status("HTTP 502.")
        if (current) app.clickRow(app.outside)
        else {
            app.clickTag("add_server")
            app.setField("address", app.outside)
            app.clickTag("connect")
        }
        app.opened()
        assertEquals(1, app.server.requestCount)
        app.openChooser()
        app.eventually("retry cleared") { app.exists("add_server") && !app.exists("retry") }
    }

    @Test fun submittingNewServerClearsRetry() = changeFailedTarget(false)
    @Test fun selectingCurrentClearsRetry() = changeFailedTarget(true)

    @Test fun firstSaveFailureStaysInFormUntilAddressChanges() {
        blockSettings()
        app.submit()
        assertEquals("Unable to save server settings.", app.fieldText("form_error"))
        assertFalse(app.exists("snackbar"))
        app.setField("address", app.outside)
        app.eventually("form error cleared") { !app.exists("form_error") }
        assertEquals(0, app.server.requestCount)
    }

    @Test fun saveFailureNoticeCanBeShownAgain() {
        app.connect()
        app.openChooser()
        app.submit(app.outside)
        app.opened(app.outside)
        app.openChooser()
        blockSettings()
        repeat(2) {
            app.clickRow(app.base)
            app.status("Unable to save server settings.")
            app.eventually("save failure snackbar") { app.exists("snackbar") }
            app.dismissNotice()
        }
        assertEquals(1, app.server.requestCount)
    }

    @Test fun noticeIsClearedWhenChooserCloses() {
        app.connect()
        app.openChooser()
        app.submit(app.outside)
        app.opened(app.outside)
        app.openChooser()
        blockSettings()
        app.clickRow(app.base)
        app.status("Unable to save server settings.")
        app.clickTag("back")
        app.eventually("chooser closed") { app.ui { !choosing } }
        app.openChooser()
        app.eventually("notice cleared") { app.exists("row:" + app.base) && !app.exists("snackbar") }
    }

    @Test fun malformedSavedAddressShowsNotice() {
        val file = File(app.instrumentation.targetContext.dataDir, "servers.json")
        file.writeText(SavedSelection(recents = listOf("file:///bad")).encode())
        app.scenario.recreate()
        app.clickRow("file:///bad")
        app.status("Use an HTTP or HTTPS server URL.")
        assertTrue(app.exists("snackbar"))
        assertFalse(app.exists("form_error"))
    }

    @Test fun removeFailureNoticeCanBeShownAgain() {
        app.connect()
        app.openChooser()
        blockSettings()
        repeat(2) {
            app.openRowMenu(app.base)
            app.clickTag("remove")
            app.status("Unable to save server settings.")
            app.eventually("remove failure snackbar") { app.exists("snackbar") }
            app.dismissNotice()
            assertTrue(app.exists("row:" + app.base))
        }
    }

    @Test fun lateSaveAfterCancelKeepsReplacementDialog() {
        app.respond = { okhttp3.mockwebserver.MockResponse().setSocketPolicy(
            okhttp3.mockwebserver.SocketPolicy.NO_RESPONSE) }
        app.submit()
        app.takeRequest("/mount/")
        app.clickTag("back")
        app.eventually("saved row") { app.exists("row:" + app.base) }
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        MainActivity.disk.execute {
            entered.countDown()
            release.await(30, TimeUnit.SECONDS)
        }
        assertTrue(entered.await(5, TimeUnit.SECONDS))
        try {
            app.clickRow(app.base)
            app.ui { onBackPressedDispatcher.onBackPressed() }
            app.clickTag("add_server")
            app.setField("address", "https://draft.example.com/")
            app.setField("name", "Draft")
            release.countDown()
            val drained = CountDownLatch(1)
            MainActivity.disk.execute { drained.countDown() }
            assertTrue(drained.await(5, TimeUnit.SECONDS))
            app.ui { }
            SystemClock.sleep(500)
            assertTrue(app.exists("dialog"))
            assertEquals("https://draft.example.com/", app.fieldText("address"))
            assertEquals("Draft", app.fieldText("name"))
            assertTrue(app.ui { live == null })
            assertEquals(1, app.server.requestCount)
        } finally {
            release.countDown()
        }
    }

    @Test fun staleDialogSaveFailureKeepsReplacementSubmissionIntact() {
        app.connect()
        val live = app.ui { requireNotNull(live) }
        app.openChooser()
        app.clickTag("add_server")
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        val held = CountDownLatch(1)
        val resume = CountDownLatch(1)
        MainActivity.disk.execute {
            entered.countDown()
            release.await(30, TimeUnit.SECONDS)
        }
        assertTrue(entered.await(5, TimeUnit.SECONDS))
        try {
            app.setField("address", "https://first.example.com/")
            app.clickTag("connect")
            app.eventually("first save pending") { app.exists("dialog") && !app.ready("connect") }
            app.ui { onBackPressedDispatcher.onBackPressed() }
            app.eventually("chooser closed") { app.ui { !choosing } }
            MainActivity.disk.execute {
                held.countDown()
                resume.await(30, TimeUnit.SECONDS)
            }
            app.openChooser()
            app.clickTag("add_server")
            app.setField("address", "https://draft.example.com/")
            app.setField("name", "Draft")
            app.clickTag("connect")
            app.eventually("second save pending") { app.exists("dialog") && !app.ready("connect") }
            blockSettings()
            release.countDown()
            assertTrue(held.await(5, TimeUnit.SECONDS))
            app.ui { }
            assertTrue(app.exists("dialog") && !app.ready("connect"))
            assertFalse(app.exists("form_error"))
            assertEquals("https://draft.example.com/", app.fieldText("address"))
            assertEquals("Draft", app.fieldText("name"))
            resume.countDown()
            app.status("Unable to save server settings.")
            val drained = CountDownLatch(1)
            MainActivity.disk.execute { drained.countDown() }
            assertTrue(drained.await(5, TimeUnit.SECONDS))
            app.ui { }
            assertEquals("Unable to save server settings.", app.fieldText("form_error"))
            assertTrue(app.exists("dialog") && app.ready("connect"))
            assertEquals("https://draft.example.com/", app.fieldText("address"))
            assertEquals("Draft", app.fieldText("name"))
            assertSame(live, app.ui { requireNotNull(live) })
            assertEquals(1, app.server.requestCount)
        } finally {
            release.countDown()
            resume.countDown()
        }
    }

    @Test fun addTypingKeepsFailedRow() {
        app.respond = { okhttp3.mockwebserver.MockResponse().setResponseCode(502) }
        app.submit()
        app.status("HTTP 502.")
        app.clickTag("add_server")
        app.setField("address", app.outside)
        app.clickTag("dismiss")
        app.respond = { app.html("ready") }
        app.eventually("failed row remains") { app.exists("retry") }
        app.clickRow(app.base)
        app.opened()
    }

    @Test fun nameValidationTargetsNameField() {
        app.submit()
        app.opened()
        app.openChooser()
        app.openRowMenu(app.base)
        app.clickTag("edit")
        app.setField("name", "x".repeat(121))
        app.clickTag("connect")
        app.status("Use a server name of at most 120 characters without control characters.")
        app.eventually("address keeps insecure warning") { app.exists("insecure") }
        assertTrue(app.enabled("address"))
        assertEquals(121, app.fieldText("name").length)
    }

    @Test fun longPressEditKeepsPositionAndDoesNotConnect() {
        app.respond = { okhttp3.mockwebserver.MockResponse().setResponseCode(502) }
        app.submit()
        app.status("HTTP 502.")
        app.openRowMenu(app.base, longPress = true)
        app.clickTag("edit")
        app.setField("name", "Edited")
        app.clickTag("connect")
        app.eventually("edit saved") { !app.exists("dialog") }
        app.status("Edited")
        assertEquals(1, app.server.requestCount)
    }

    @Test fun duplicateEditStaysInDialog() {
        app.submit()
        app.opened()
        app.openChooser()
        app.submit(app.outside)
        app.opened()
        app.openChooser()
        app.openRowMenu(app.base)
        app.eventually("row menu") { app.exists("edit") && app.exists("remove") }
        app.clickTag("edit")
        app.setField("address", app.outside)
        app.clickTag("connect")
        app.status("This server is already saved.")
        app.eventually("dialog visible") { app.exists("dialog") }
        app.clickTag("dismiss")
    }

    @Test fun damagedSettingsKeepFirstLaunchDisabled() {
        val file = File(app.instrumentation.targetContext.dataDir, "servers.json")
        file.writeText("{")
        app.scenario.recreate()
        assertEquals("Saved server settings are invalid.", app.fieldText("form_error"))
        assertFalse(app.exists("snackbar"))
        assertFalse(app.enabled("address"))
        assertFalse(app.enabled("connect"))
        assertEquals("{", file.readText())
    }

    @Test fun mountConflictWithEmptyListShowsError() {
        val store = SelectionStore(app.instrumentation.targetContext.dataDir)
        store.select(Deployment.parse(app.base), null)
        store.removeRecent(app.base)
        app.scenario.recreate()
        app.submit(app.base.replace("mount/", "other/"))
        app.status("This origin was used with another mount")
        assertEquals(app.base.replace("mount/", "other/"), app.fieldText("address"))
        assertEquals(0, app.server.requestCount)
    }

    @Test fun addMountConflictKeepsDialogDraft() {
        app.submit()
        app.opened()
        app.openChooser()
        app.clickTag("add_server")
        val address = app.base.replace("mount/", "other/")
        app.setField("address", address)
        app.setField("name", "Draft")
        app.clickTag("connect")
        app.status("This origin was used with another mount")
        app.eventually("dialog visible") { app.exists("dialog") }
        assertEquals(address, app.fieldText("address"))
        assertEquals("Draft", app.fieldText("name"))
    }

    @Test fun removeLastSavedRowReturnsFirstLaunch() {
        app.submit()
        app.opened()
        app.openChooser()
        app.openRowMenu(app.base)
        app.clickTag("remove")
        app.eventually("first launch") { app.exists("connect") && !app.exists("row:" + app.base) }
        assertTrue(app.enabled("connect"))
    }

    @Test fun firstLaunchRestoresStoredNameAfterRemoval() {
        app.submit()
        app.opened()
        app.openChooser()
        app.openRowMenu(app.base)
        app.clickTag("edit")
        app.setField("name", "Office")
        app.clickTag("connect")
        app.eventually("name saved") { !app.exists("dialog") }
        app.openRowMenu(app.base)
        app.clickTag("remove")
        app.eventually("first launch") { app.exists("connect") && !app.exists("row:" + app.base) }
        app.setField("address", app.base.replace("http://", "HTTP://").removeSuffix("/"))
        app.clickTag("connect")
        app.opened()
        app.openChooser()
        app.status("Office")
    }

    @Test fun failedSavedRowNeedsOnlyOneRemove() {
        app.respond = { okhttp3.mockwebserver.MockResponse().setResponseCode(502) }
        app.submit()
        app.status("HTTP 502.")
        app.openRowMenu(app.base)
        app.clickTag("remove")
        app.eventually("failed row removed") { !app.exists("row:" + app.base) }
        assertTrue(app.enabled("connect"))
        assertEquals(1, app.server.requestCount)
    }

    @Test fun httpWarningInDialogUsesInputTrimming() {
        app.submit()
        app.opened()
        app.openChooser()
        app.clickTag("add_server")
        app.setField("address", " \u0085http://example.test/")
        app.eventually("insecure visible") { app.exists("insecure") }
        app.setField("address", "https://example.test/")
        app.eventually("no insecure warning") { !app.exists("insecure") }
        app.clickTag("dismiss")
    }

    @Test fun cancelIsVisibleDuringHangingFirstConnection() {
        app.respond = { okhttp3.mockwebserver.MockResponse().setSocketPolicy(
            okhttp3.mockwebserver.SocketPolicy.NO_RESPONSE) }
        app.submit()
        app.takeRequest("/mount/")
        app.eventually("back available") { app.enabled("back") }
        app.clickTag("back")
        app.eventually("add server enabled") { app.enabled("add_server") }
        assertTrue(app.ui { live == null })
    }
}
