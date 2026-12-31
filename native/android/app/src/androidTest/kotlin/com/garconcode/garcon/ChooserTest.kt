package com.garconcode.garcon

import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

class ChooserTest {
    @get:Rule val app = GarconRule()

    @Test fun invalidUrlAndHttpWarning() {
        app.submit("file:///blocked")
        app.status("Use an HTTP or HTTPS server URL.")
        app.setField("address", app.base)
        assertTrue(app.exists("insecure"))
        assertTrue(app.enabled("connect"))
    }

    @Test fun currentRowReturnsWithoutReload() {
        app.submit()
        app.opened()
        app.takeRequest("/mount/")
        app.evaluate("sessionStorage.setItem('test','yes');window.__GARCON_NATIVE__.requestServerChooser()")
        app.eventually("launcher") { app.ui { choosing } }
        app.clickRow(app.base)
        app.opened()
        app.awaitJs("sessionStorage.getItem('test')==='yes'")
        assertEquals(1, app.server.requestCount)
    }

    @Test fun differentServerGetsFreshSession() {
        app.connect()
        val first = app.ui { requireNotNull(live) }
        app.evaluate("sessionStorage.setItem('test','yes');window.__GARCON_NATIVE__.requestServerChooser()")
        app.eventually("launcher") { app.ui { choosing } }
        app.submit(app.outside)
        app.opened()
        app.awaitJs("sessionStorage.getItem('test')===null")
        assertTrue(app.ui { first.retired })
        app.openChooser()
        app.submit()
        app.opened()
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
    }

    @Test fun typingClearsRetry() = changeFailedTarget(false)
    @Test fun selectingCurrentClearsRetry() = changeFailedTarget(true)

    @Test fun longPressEditKeepsPositionAndDoesNotConnect() {
        app.respond = { okhttp3.mockwebserver.MockResponse().setResponseCode(502) }
        app.submit()
        app.status("HTTP 502.")
        app.openRowMenu(app.base, longPress = true)
        app.clickTag("edit")
        app.setField("name", "Edited")
        app.clickTag("connect")
        app.status("Edited")
        assertFalse(app.exists("dialog"))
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
        assertTrue(app.exists("edit") && app.exists("remove"))
        app.clickTag("edit")
        app.setField("address", app.outside)
        app.clickTag("connect")
        app.status("This server is already saved.")
        assertTrue(app.exists("dialog"))
        app.clickTag("dismiss")
    }
}
