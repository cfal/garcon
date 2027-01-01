package com.garconcode.garcon

import android.content.pm.ActivityInfo
import android.content.res.Configuration
import com.garconcode.garcon.policy.Deployment
import com.garconcode.garcon.store.SelectionStore
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

class LifecycleAndBackTest {
    @get:Rule val app = GarconRule()

    @Test fun spaBackAndRecreationStayInMount() {
        app.respond = {
            app.html("""<button style="position:fixed;inset:0;width:100%;height:100%"
                onclick="history.pushState({}, '', 'room#one')">Room</button>""")
        }
        app.connectReady()
        app.tapPage()
        app.awaitJs("location.hash==='#one'")
        app.eventually("history") { app.ui { live?.view?.canGoBack() == true } }
        app.ui { onBackPressedDispatcher.onBackPressed() }
        app.awaitJs("location.pathname==='/mount/'")
        app.evaluate("history.replaceState({},'', 'saved')")
        app.eventually("saved route") { app.ui { live?.view?.url == app.base + "saved" } }
        app.scenario.recreate()
        app.opened()
        app.awaitJs("location.pathname==='/mount/saved'")
    }

    @Test fun pageSurvivesRotationWithoutReload() {
        app.connectReady()
        val first = app.ui { requireNotNull(live) }
        app.evaluate("window.marker='kept'")
        for (orientation in listOf(Configuration.ORIENTATION_LANDSCAPE, Configuration.ORIENTATION_PORTRAIT)) {
            app.ui {
                requestedOrientation = if (orientation == Configuration.ORIENTATION_LANDSCAPE)
                    ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE else ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
            }
            app.eventually("orientation $orientation") { app.ui { resources.configuration.orientation == orientation } }
            assertSame(first, app.ui { live })
            app.awaitJs("window.marker==='kept'")
        }
        assertEquals(1, app.server.requestCount)
    }

    @Test fun chooserDialogRestoresAndBackReturnsToLivePage() {
        app.connect()
        app.openChooser()
        app.clickTag("add_server")
        app.setField("address", app.outside)
        app.setField("name", "Draft")
        app.scenario.recreate()
        app.eventually("restored") {
            app.exists("dialog") && app.ui { choosing && live?.client?.committed == true }
        }
        assertEquals(app.outside, app.fieldText("address"))
        assertEquals("Draft", app.fieldText("name"))
        app.clickTag("dismiss")
        app.ui { onBackPressedDispatcher.onBackPressed() }
        app.opened()
    }

    @Test fun restoredDialogIsDisabledWhileConnectionHangs() {
        app.connect()
        app.openChooser()
        app.clickTag("add_server")
        app.setField("name", "Draft")
        app.respond = { okhttp3.mockwebserver.MockResponse().setSocketPolicy(
            okhttp3.mockwebserver.SocketPolicy.NO_RESPONSE) }
        app.scenario.recreate()
        app.takeRequest("/mount/")
        app.eventually("restored dialog disabled") { app.exists("dialog") && !app.enabled("connect") }
        assertFalse(app.enabled("connect"))
        assertEquals("Draft", app.fieldText("name"))
        app.clickTag("dismiss")
        app.clickTag("back")
        assertTrue(app.ui { live == null })
    }

    @Test fun failedRowIsRevealedAfterRecentsReorder() {
        val store = SelectionStore(app.instrumentation.targetContext.dataDir)
        repeat(12) { index ->
            store.select(Deployment.parse("https://server-$index.example.com/"), "Server $index")
        }
        app.scenario.recreate()
        app.respond = { okhttp3.mockwebserver.MockResponse().setResponseCode(502) }
        app.submit(app.outside)
        app.status("HTTP 502.")
        assertTrue(app.exists("retry"))
    }

    @Test fun editingAndRemovingFarRowsDoNotRevealOpenRow() {
        val store = SelectionStore(app.instrumentation.targetContext.dataDir)
        repeat(12) { index ->
            store.select(Deployment.parse("https://server-$index.example.com/"), "Server $index")
        }
        app.scenario.recreate()
        app.connect()
        app.openChooser()
        val last = "https://server-0.example.com/"
        val remaining = "https://server-1.example.com/"
        app.scrollToRow(last)
        val beforeEdit = app.bounds("row:" + last)
        app.openRowMenu(last)
        app.clickTag("edit")
        app.setField("name", "Renamed")
        app.clickTag("connect")
        app.eventually("edit saved") { !app.exists("dialog") }
        app.status("Renamed")
        assertEquals(beforeEdit, app.bounds("row:" + last))
        val beforeRemove = app.bounds("row:" + remaining)
        app.openRowMenu(last)
        app.clickTag("remove")
        app.eventually("row removed") { !app.exists("row:" + last) }
        assertEquals(beforeRemove, app.bounds("row:" + remaining))
    }

    @Test fun dialogSurvivesOrientationChanges() {
        app.connect()
        app.openChooser()
        app.clickTag("add_server")
        app.setField("name", "Draft")
        for (orientation in listOf(Configuration.ORIENTATION_LANDSCAPE, Configuration.ORIENTATION_PORTRAIT)) {
            app.ui {
                requestedOrientation = if (orientation == Configuration.ORIENTATION_LANDSCAPE)
                    ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE else ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
            }
            app.eventually("orientation $orientation") {
                app.ui { resources.configuration.orientation == orientation } && app.exists("dialog")
            }
            assertEquals("Draft", app.fieldText("name"))
        }
    }

    @Test fun rootBackBackgroundsTask() {
        app.connect()
        app.ui { onBackPressedDispatcher.onBackPressed() }
        app.eventually("background") { app.scenario.state == androidx.lifecycle.Lifecycle.State.CREATED }
    }

    @Test fun fragmentReloadMakesAnotherRequest() {
        app.connect()
        app.takeRequest("/mount/")
        app.evaluate("location.hash='part'")
        app.awaitJs("location.hash==='#part'")
        app.evaluate("window.__GARCON_NATIVE__.lifecycle.requestReload()")
        app.takeRequest("/mount/")
        app.opened()
    }

    @Test fun rendererRecoveryReplacesOnlyBrowser() {
        app.connect()
        val first = app.ui { requireNotNull(live).view }
        app.ui { first.loadUrl("chrome://crash") }
        app.eventually("replacement") { app.ui { live?.interactive == true && live?.view !== first } }
    }
}
