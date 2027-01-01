package com.garconcode.garcon

import android.app.Activity
import android.app.Instrumentation
import android.content.Intent
import android.net.Uri
import android.webkit.WebResourceRequest
import com.garconcode.garcon.policy.Deployment
import com.garconcode.garcon.session.BrowserSession
import okhttp3.mockwebserver.MockResponse
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.TimeUnit

class NavigationConfinementTest {
    @get:Rule val app = GarconRule()

    private class MainFrameGet(val target: String) : WebResourceRequest {
        override fun getUrl() = Uri.parse(target)
        override fun isForMainFrame() = true
        override fun isRedirect() = false
        override fun hasGesture() = false
        override fun getMethod() = "GET"
        override fun getRequestHeaders(): Map<String, String> = emptyMap()
    }

    private class Viewer : Instrumentation.ActivityMonitor() {
        val started = CopyOnWriteArrayList<Intent>()
        override fun onStartActivity(intent: Intent): Instrumentation.ActivityResult? {
            started += intent
            return Instrumentation.ActivityResult(Activity.RESULT_CANCELED, null)
        }
    }

    private fun assertStayed() {
        app.takeRequest("/mount/")
        assertNull(app.server.takeRequest(600, TimeUnit.MILLISECONDS))
        assertEquals(0, app.other.requestCount)
        app.awaitJs("location.href === '" + app.base + "'")
    }

    @Test fun automaticFormPostNeverReachesRedirects() {
        app.respond = { request ->
            if (request.path == "/mount/") app.html("<form method=post action=post></form><script>document.forms[0].submit()</script>")
            else MockResponse().setResponseCode(307).setHeader("Location", app.outside)
        }
        app.connect()
        assertStayed()
    }

    @Test fun clickedPostCannotRedirectOutOfMount() {
        app.respond = { request ->
            if (request.path == "/mount/") app.html("<form method=post action=post><button style='position:fixed;inset:0;width:100%;height:100%'>Go</button></form>")
            else MockResponse().setResponseCode(308).setHeader("Location", app.outside)
        }
        app.connectReady()
        app.tapPage()
        assertStayed()
    }

    @Test fun subresourcePostKeepsBodyAndCookie() {
        app.connect()
        app.evaluate("document.cookie='test=one';fetch('send',{method:'POST',body:'body'})")
        val request = app.takeRequest("/mount/send")
        assertEquals("body", request.body.readUtf8())
        assertTrue(request.getHeader("Cookie").orEmpty().contains("test=one"))
    }

    @Test fun siblingRedirectPreservesDocument() {
        app.respond = { if (it.path == "/mount/") app.html("ready") else
            MockResponse().setResponseCode(302).setHeader("Location", "/sibling") }
        app.connect()
        app.evaluate("location.href='redirect'")
        app.takeRequest("/mount/redirect")
        assertNull(app.server.takeRequest(500, TimeUnit.MILLISECONDS))
        app.awaitJs("document.body.innerText.includes('ready')")
    }

    @Test fun inMountRedirectCommits() {
        app.respond = { request ->
            if (request.path == "/mount/") MockResponse().setResponseCode(302).setHeader("Location", "room")
            else app.html("ready")
        }
        app.submit()
        app.opened()
        app.takeRequest("/mount/room")
        app.awaitJs("location.pathname==='/mount/room' && document.body.innerText.includes('ready')")
        assertEquals(2, app.server.requestCount)
        assertEquals(0, app.other.requestCount)
    }

    @Test fun siblingMainFrameGetIsRefused() {
        val mount = app.base + "room"
        val sibling = app.base.replace("mount/", "sibling/")
        app.ui {
            val candidate = BrowserSession(this, 100, Deployment.parse(app.base))
            try {
                assertNull(candidate.client.shouldInterceptRequest(candidate.view, MainFrameGet(mount)))
                assertEquals(204, candidate.client.shouldInterceptRequest(candidate.view, MainFrameGet(sibling))?.statusCode)
            } finally {
                candidate.retire()
            }
        }
    }

    @Test fun retiredViewRefusesItsOwnMount() {
        app.ui {
            val candidate = BrowserSession(this, 100, Deployment.parse(app.base))
            candidate.retire()
            assertEquals(403, candidate.client.shouldInterceptRequest(candidate.view, MainFrameGet(app.base + "room"))?.statusCode)
        }
    }

    @Test fun automaticBlankOutsideIsBlocked() {
        app.connect()
        app.evaluate("const a=document.createElement('a');a.href='" + app.outside + "';a.target='_blank';a.click()")
        assertStayed()
        assertFalse(app.ui { hasExternalDialog })
    }

    @Test fun clickedBlankInsideStaysInHost() {
        app.respond = { app.html("<a target=_blank href=next style='position:fixed;inset:0;width:100%;height:100%'>go</a>") }
        app.connectReady()
        app.tapPage()
        app.takeRequest("/mount/next")
        assertEquals(0, app.other.requestCount)
    }

    @Test fun gestureRequiredAndNewDocumentDismissesConfirmation() {
        app.respond = { app.html("<a href='" + app.outside + "' style='position:fixed;inset:0;width:100%;height:100%'>go</a>") }
        app.connectReady()
        app.evaluate("document.links[0].click()")
        assertStayed()
        assertFalse(app.ui { hasExternalDialog })
        app.tapPage()
        app.eventually("confirmation") { app.ui { hasExternalDialog } }
        app.evaluate("location.href='next'")
        app.takeRequest("/mount/next")
        app.eventually("stale confirmation dismissed") { !app.ui { hasExternalDialog } }
        assertEquals(0, app.other.requestCount)
    }

    @Test fun isolatedBlankExternalLinkRequiresConfirmation() {
        app.respond = {
            app.html("<a href='" + app.outside + "' target='_blank' rel='noopener noreferrer' " +
                "style='position:fixed;inset:0;width:100%;height:100%'>external</a>")
        }
        app.connectReady()
        app.tapPage()
        app.eventually("external confirmation") { app.ui { hasExternalDialog } }
        assertEquals(0, app.other.requestCount)
    }

    private fun confirmationClosed() = app.eventually("confirmation closed") { !app.ui { hasExternalDialog } }

    @Test fun confirmationStartsNothingBeforeOpenAndAfterCancel() {
        val viewer = Viewer()
        app.instrumentation.addMonitor(viewer)
        try {
            externalConfirmation()
            assertTrue(viewer.started.isEmpty())
            app.clickTag("android:id/button2")
            confirmationClosed()
            assertTrue(viewer.started.isEmpty())
            assertEquals(0, app.other.requestCount)
        } finally {
            app.instrumentation.removeMonitor(viewer)
        }
    }

    @Test fun openStartsExactlyOneBrowsableIntentForTheLink() {
        val viewer = Viewer()
        app.instrumentation.addMonitor(viewer)
        try {
            externalConfirmation()
            app.clickTag("android:id/button1")
            confirmationClosed()
            assertNotNull(viewer.started.singleOrNull())
            val opened = viewer.started.single()
            assertEquals(Intent.ACTION_VIEW, opened.action)
            assertEquals(app.outside, opened.dataString)
            assertEquals(setOf(Intent.CATEGORY_BROWSABLE), opened.categories)
            assertNull(opened.component)
            assertEquals(0, app.other.requestCount)
        } finally {
            app.instrumentation.removeMonitor(viewer)
        }
    }

    @Test fun externalLinkStaysClosedWhenSourceLeftMountBeforeOpen() {
        val viewer = Viewer()
        app.instrumentation.addMonitor(viewer)
        try {
            externalConfirmation()
            app.evaluate("history.pushState({}, '', '/sibling')")
            app.eventually("source left mount") {
                app.ui { requireNotNull(live).view.url == app.base.replace("mount/", "sibling") }
            }
            app.clickTag("android:id/button1")
            confirmationClosed()
            assertTrue(viewer.started.isEmpty())
            assertEquals(0, app.other.requestCount)
        } finally {
            app.instrumentation.removeMonitor(viewer)
        }
    }

    private fun externalConfirmation() {
        app.respond = {
            app.html("<a href='" + app.outside + "' style='position:fixed;inset:0;width:100%;height:100%'>go</a>")
        }
        app.connectReady()
        app.tapPage()
        app.eventually("confirmation") { app.ui { hasExternalDialog } }
    }
}
