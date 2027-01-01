package com.garconcode.garcon

import android.os.SystemClock
import okhttp3.mockwebserver.*
import okhttp3.tls.HandshakeCertificates
import okhttp3.tls.HeldCertificate
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import java.net.ServerSocket
import java.util.concurrent.TimeUnit

class ConnectionRecoveryTest {
    @get:Rule val app = GarconRule()

    @Test fun unreachable() {
        val port = ServerSocket(0).use { it.localPort }
        app.submit("http://127.0.0.1:$port/")
        app.status("Unable to load the server.")
    }

    @Test fun failedHttpAndOneRequestPerRetry() {
        app.respond = { MockResponse().setResponseCode(502) }
        app.submit()
        app.status("HTTP 502.")
        app.respond = { app.html("ready") }
        app.clickRow(app.base)
        app.opened()
        assertEquals(2, app.server.requestCount)
    }

    private fun redirect(code: Int, target: String) {
        app.respond = { MockResponse().setResponseCode(code).setHeader("Location", target) }
        app.submit()
        app.status("Server redirected outside its mount.")
        assertEquals(0, app.other.requestCount)
        assertEquals(1, app.server.requestCount)
    }

    @Test fun foundOutsideMount() = redirect(302, app.base.replace("mount/", "other/"))
    @Test fun temporaryRedirectOutsideOrigin() = redirect(307, app.outside)
    @Test fun permanentRedirectOutsideOrigin() = redirect(308, app.outside)

    @Test fun cancelHungCandidate() {
        app.respond = { MockResponse().setSocketPolicy(SocketPolicy.NO_RESPONSE) }
        app.submit()
        app.takeRequest("/mount/")
        assertFalse(app.enabled("add_server"))
        app.ui { onBackPressedDispatcher.onBackPressed() }
        app.eventually("add server enabled") { app.ui { live == null } && app.enabled("add_server") }
    }

    @Test fun noResponseTimesOutAfterTenSecondsAndOffersRetry() {
        app.respond = { MockResponse().setSocketPolicy(SocketPolicy.NO_RESPONSE) }
        app.submit()
        app.takeRequest("/mount/")
        val submitted = SystemClock.elapsedRealtime()
        app.eventually("timeout notice") { app.exists("retry") && app.ui { choosing } }
        val elapsed = SystemClock.elapsedRealtime() - submitted
        assertTrue("Timed out after $elapsed ms", elapsed in 7_000L..18_000L)
        app.status("The server did not respond in time.")
    }

    @Test fun selfSignedCertificateCannotCommit() {
        val identity = HeldCertificate.Builder().addSubjectAlternativeName("127.0.0.1").build()
        val tls = HandshakeCertificates.Builder().heldCertificate(identity).build()
        MockWebServer().use { https ->
            https.useHttps(tls.sslSocketFactory(), false)
            https.start()
            app.submit("https://127.0.0.1:" + https.port + "/mount/")
            app.status("Unable to load the server.")
            assertTrue(app.ui { live == null })
            assertNull(https.takeRequest(250, TimeUnit.MILLISECONDS)?.path)
        }
    }

    private fun lost(script: String, http: Boolean = false, path: String? = null) {
        app.connectReady()
        app.respond = {
            if (http) app.html("<body>distinct gateway failure</body>").setResponseCode(502)
            else MockResponse().setSocketPolicy(SocketPolicy.DISCONNECT_AFTER_REQUEST)
        }
        app.evaluate(script)
        if (path != null) app.takeRequest(path)
        app.status(if (http) "HTTP 502." else "Unable to load the server.")
        assertTrue(app.ui { choosing } && app.exists("retry"))
        app.ui { onBackPressedDispatcher.onBackPressed() }
        assertTrue(app.ui { choosing && live?.client?.committed == false && live?.view?.isFocusable == false })
    }

    @Test fun nativeReloadNetworkError() = lost("window.__GARCON_NATIVE__.lifecycle.requestReload()")
    @Test fun nativeReloadCannotRevealGatewayBody() = lost("window.__GARCON_NATIVE__.lifecycle.requestReload()", true)
    @Test fun pageReloadNetworkError() = lost("location.reload()")
    @Test fun pageLinkNetworkError() = lost("location.href='missing'")
    @Test fun pageReloadHttpError() = lost("location.reload()", true)

    @Test fun pushedRouteReloadCannotRevealGatewayBody() =
        lost("history.pushState({}, '', 'room');location.reload()", true, "/mount/room")

    @Test fun inMountNavigationCannotRevealGatewayBody() =
        lost("location.href='other'", true, "/mount/other")

    @Test fun bootstrapReplaceStateRestoresItsRouteOnRecreation() {
        app.respond = { request ->
            if (request.path == "/mount/") app.html("<script>history.replaceState({},'', 'room')</script>")
            else app.html("ready")
        }
        app.connect()
        app.takeRequest("/mount/")
        app.awaitJs("location.pathname==='/mount/room'")
        app.scenario.recreate()
        assertEquals("/mount/room", app.server.takeRequest(20, TimeUnit.SECONDS)?.path)
        app.opened()
    }

    @Test fun cancelledFailedSwitchPreservesOldDocument() {
        app.connect()
        val first = app.ui { live }
        app.evaluate("window.marker='untouched'")
        app.openChooser()
        val port = ServerSocket(0).use { it.localPort }
        app.submit("http://127.0.0.1:$port/")
        app.status("Unable to load the server.")
        app.clickTag("back")
        app.opened()
        assertSame(first, app.ui { live })
        app.awaitJs("window.marker==='untouched'")
    }
}
