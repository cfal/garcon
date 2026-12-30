package com.garconcode.garcon

import android.view.View
import android.view.ViewGroup
import android.webkit.WebResourceRequest
import android.webkit.WebView
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.RecordedRequest
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.net.InetAddress
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

class NavigationBoundaryTest {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()

    private fun findWebView(view: View): WebView? {
        if (view is WebView) return view
        if (view is ViewGroup) {
            for (index in 0 until view.childCount) {
                findWebView(view.getChildAt(index))?.let { return it }
            }
        }
        return null
    }

    private fun evaluate(view: WebView, script: String): String {
        val done = CountDownLatch(1)
        var result = ""
        instrumentation.runOnMainSync {
            view.evaluateJavascript(script) { result = it; done.countDown() }
        }
        assertTrue("JavaScript result timed out", done.await(10, TimeUnit.SECONDS))
        return result
    }

    private fun eventually(description: String, check: () -> Boolean) {
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(20)
        while (System.nanoTime() < deadline) {
            if (check()) return
            Thread.sleep(50)
        }
        fail(description)
    }

    private fun server() = MockWebServer().apply { start(InetAddress.getByName("0.0.0.0"), 0) }
    private fun url(server: MockWebServer, path: String) = "http://127.0.0.1:${server.port}$path"

    private fun takeRequest(server: MockWebServer, path: String): RecordedRequest? {
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
        while (System.nanoTime() < deadline) {
            val request = server.takeRequest(100, TimeUnit.MILLISECONDS)
            if (request?.path == path) return request
        }
        return null
    }

    @Test
    fun guardedHostConfinesNavigationsAcrossRecreation() {
        assertEquals("false", InstrumentationRegistry.getArguments().getString("waitForActivitiesToComplete"))
        val scenario = ActivityScenario.launch(MainActivity::class.java)
        fun webView(): WebView {
            var found: WebView? = null
            eventually("Missing host WebView") {
                scenario.onActivity { found = findWebView(it.window.decorView) }
                found != null
            }
            return requireNotNull(found)
        }
        var view = webView()
        fun js(script: String) = evaluate(view, script)
        fun await(script: String) = eventually(script) { js(script) == "true" }
        fun launcher() = await("document.querySelector('#server-form button')?.disabled === false && !document.querySelector('#server-selection').hidden")
        fun intercept(path: String, main: Boolean = false, headers: Map<String, String> = emptyMap()): Int {
            lateinit var client: android.webkit.WebViewClient
            scenario.onActivity { client = view.webViewClient }
            val request = object : WebResourceRequest {
                override fun getUrl() = android.net.Uri.parse("http://tauri.localhost/$path")
                override fun isForMainFrame() = main
                override fun isRedirect() = false
                override fun hasGesture() = false
                override fun getMethod() = "GET"
                override fun getRequestHeaders() = headers.toMutableMap()
            }
            val response = requireNotNull(client.shouldInterceptRequest(view, request))
            response.data?.close()
            return response.statusCode
        }
        launcher()
        assertEquals(200, intercept("", main = true))
        assertEquals(200, intercept("launcher.js"))
        assertEquals(403, intercept(""))
        assertEquals(403, intercept("index.html"))
        assertEquals(403, intercept("launcher.js", headers = mapOf("sEc-FeTcH-DeSt" to "IFRAME")))
        assertEquals(403, intercept("launcher.js", headers = mapOf("ORIGIN" to "https://example.org")))
        assertEquals(403, intercept("launcher.js", headers = mapOf("referer" to "http://tauri.localhost.example.org/")))
        fun connect(target: String) {
            launcher()
            js("""
                document.querySelector('#server-url').value = ${JSONObject.quote(target)};
                document.querySelector('#server-form').requestSubmit()
            """)
        }
        fun failed() {
            await("""
                (() => {
                    const retry = document.querySelector('#retry-connection');
                    const cancel = document.querySelector('#cancel-connection');
                    if (document.querySelector('#connection-heading')?.textContent !== 'Connection not ready' ||
                        retry?.disabled !== false || cancel?.disabled !== false) return false;
                    cancel.click();
                    return true;
                })()
            """)
            launcher()
        }
        fun remote() {
            await("document.body?.id === 'fixture' && location.pathname + location.hash === '/allowed/chat#top' && typeof window.ipc === 'undefined'")
            await("""
                (() => {
                  const h = window.__GARCON_NATIVE__;
                  return h?.version === 1 && typeof h.requestServerChooser === 'function' &&
                    typeof h.lifecycle.requestReload === 'function' && typeof h.appearance.setBackgroundColor === 'function' &&
                    !('keyboard' in h) && !('titlebar' in h) && !('closeWindow' in h)
                })()
            """)
        }
        server().use { origin ->
            server().use { outside ->
                val base = url(origin, "/allowed/")
                val sibling = url(origin, "/sibling/escape")
                val external = url(outside, "/sibling/escape")
                val escapeCount = java.util.concurrent.atomic.AtomicInteger()
                val redirectCount = java.util.concurrent.atomic.AtomicInteger()
                val autoPost = java.util.concurrent.atomic.AtomicBoolean()
                val forbiddenPosts = java.util.concurrent.atomic.AtomicInteger()
                val redirect = java.util.concurrent.atomic.AtomicReference<Pair<Int, String>?>()
                outside.dispatcher = object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest) = MockResponse().setResponseCode(403)
                }
                origin.dispatcher = object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val response = MockResponse().setHeader("Cache-Control", "no-store")
                        val path = request.path
                        if (request.method == "POST" && path != "/allowed/api") forbiddenPosts.incrementAndGet()
                        if (path == "/sibling/escape") escapeCount.incrementAndGet()
                        if (path == "/allowed/" && autoPost.compareAndSet(true, false)) {
                            return response.setHeader("Content-Type", "text/html")
                                .setBody("<form method='POST' action='/sibling/escape'></form><script>document.forms[0].submit()</script>")
                        }
                        if (path == "/allowed/api") return response.setBody("ok")
                        if (path == "/allowed/frame") return response.setHeader("Content-Type", "text/html")
                            .setBody("<script>parent.postMessage(typeof window.ipc, '*');window.garconAppearance?.postMessage('#ff0000')</script>")
                        if (path == "/allowed/" || path == "/allowed/chat" || path == "/allowed/redirect") {
                            redirect.get()?.let { (status, target) ->
                                redirectCount.incrementAndGet()
                                if (status == 502) return response.setResponseCode(502)
                                return response.setResponseCode(status).setHeader("Location", target)
                            }
                            val bootstrap = if (path == "/allowed/") "history.replaceState(null, '', '/allowed/chat#top');" else ""
                            return response.setHeader("Content-Type", "text/html").setHeader("Set-Cookie", "probe=yes; Path=/")
                                .setBody("<body id='fixture'><script>$bootstrap window.marker = Math.random();window.__GARCON_NATIVE__.appearance.setBackgroundColor('#141719')</script></body>")
                        }
                        return response.setResponseCode(404)
                    }
                }
                fun noEscape() {
                    assertEquals(0, forbiddenPosts.get())
                    assertEquals(0, escapeCount.get())
                    assertEquals(0, outside.requestCount)
                }
                fun probePost(target: String) {
                    val marker = js("window.marker")
                    val count = redirectCount.get()
                    js("""
                        (() => {
                          const form = document.createElement('form');
                          form.method = 'POST';
                          form.action = ${JSONObject.quote(target)};
                          document.body.append(form);
                          form.submit()
                        })()
                    """)
                    instrumentation.waitForIdleSync()
                    assertNull(origin.takeRequest(500, TimeUnit.MILLISECONDS)?.takeIf { it.method == "POST" })
                    assertEquals(count, redirectCount.get())
                    assertEquals(marker, js("window.marker"))
                    noEscape()
                }
                autoPost.set(true)
                connect(base)
                failed()
                assertFalse(autoPost.get())
                noEscape()
                val unreachable = server().use { url(it, "/allowed/") }
                connect(unreachable)
                failed()
                redirect.set(502 to sibling)
                connect(base)
                await("document.querySelector('#connection-status')?.textContent.includes('HTTP 502')")
                val failedRequests = redirectCount.get()
                await("""
                    (() => {
                        const retry = document.querySelector('#retry-connection');
                        if (!document.querySelector('#connection-status')?.textContent.includes('HTTP 502') ||
                            retry?.disabled !== false || window.beforeRetry) return false;
                        window.beforeRetry = true;
                        retry.click();
                        return true;
                    })()
                """)
                eventually("Retry did not issue another request") { redirectCount.get() == failedRequests + 1 }
                await("window.beforeRetry === undefined")
                failed()
                for (target in listOf(sibling, external)) {
                    for (status in listOf(302, 307, 308)) {
                        redirect.set(status to target)
                        val before = redirectCount.get()
                        connect(base)
                        failed()
                        assertEquals(before + 1, redirectCount.get())
                        noEscape()
                    }
                }
                redirect.set(null)
                connect(base)
                remote()
                fun color(): Int {
                    var result = 0
                    scenario.onActivity {
                        result = ((view.parent as View).background as? android.graphics.drawable.ColorDrawable)?.color ?: 0
                    }
                    return result
                }
                eventually("Bootstrap appearance missing") { color() == android.graphics.Color.parseColor("#141719") }
                js("""
                    window.onmessage = e => window.frameIpc = e.data;
                    const child = document.createElement('iframe');
                    child.src = '/allowed/frame';
                    document.body.append(child);
                """)
                await("window.frameIpc === 'undefined'")
                assertEquals(android.graphics.Color.parseColor("#141719"), color())
                fun installLauncherProbe() {
                    scenario.onActivity {
                        androidx.webkit.WebViewCompat.addDocumentStartJavaScript(view, """
                            window.launcherProbe = typeof window.ipc;
                            if (window !== top) parent.postMessage('launcher:' + window.launcherProbe, '*');
                        """.trimIndent(), setOf("http://tauri.localhost"))
                    }
                }
                installLauncherProbe()
                assertEquals(403, intercept(""))
                js("""
                    const local = document.createElement('iframe');
                    window.addEventListener('message', event => {
                        if (event.source === local.contentWindow) window.launcherMessage = event.data;
                    });
                    local.onload = () => {
                        window.localFinished = true;
                        window.launcherAccessible = !!local.contentDocument?.querySelector('#server-form');
                    };
                    local.src = 'http://tauri.localhost/';
                    document.body.append(local);
                """)
                await("window.localFinished === true && typeof window.ipc === 'undefined'")
                js("fetch('/allowed/api',{method:'POST', body:'synthetic=payload'}).then(r=>r.text()).then(t=>window.reply=t)")
                await("window.reply === 'ok'")
                assertEquals("true", js("window.launcherAccessible === false && window.launcherMessage === undefined"))
                val post = requireNotNull(takeRequest(origin, "/allowed/api"))
                assertEquals("POST", post.method)
                assertEquals("synthetic=payload", post.body.readUtf8())
                assertTrue(post.getHeader("Cookie")?.contains("probe=yes") == true)
                for (target in listOf(sibling, external)) {
                    probePost(target)
                    for (status in listOf(302, 307, 308)) {
                        redirect.set(status to target)
                        if (status != 302) probePost(base + "redirect")
                        val marker = js("window.marker")
                        val before = redirectCount.get()
                        js("(() => { const a=document.createElement('a');a.href='/allowed/redirect';document.body.append(a);a.click() })()")
                        eventually("Expected redirect") { redirectCount.get() == before + 1 }
                        assertNotNull(takeRequest(origin, "/allowed/redirect"))
                        assertNull(origin.takeRequest(500, TimeUnit.MILLISECONDS)?.takeIf { it.path == "/sibling/escape" })
                        assertEquals(marker, js("window.marker"))
                        noEscape()
                    }
                }
                redirect.set(null)
                js("window.__GARCON_NATIVE__.requestServerChooser()")
                launcher()
                await("window.launcherProbe === 'object' && typeof window.ipc.postMessage === 'function'")
                connect(base)
                remote()
                val old = js("window.marker")
                js("window.__GARCON_NATIVE__.lifecycle.requestReload()")
                eventually("Reload missing") { js("window.marker").let { it != old && it != "null" } }
                remote()
                assertNotNull(takeRequest(origin, "/allowed/chat"))
                scenario.recreate()
                view = webView()
                remote()
                assertNotNull(takeRequest(origin, "/allowed/chat"))
                eventually("Restored appearance missing") { color() == android.graphics.Color.parseColor("#141719") }
                js("history.pushState(null, '', '/allowed/chat/2')")
                await("location.pathname === '/allowed/chat/2'")
                scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
                remote()
                assertEquals(androidx.lifecycle.Lifecycle.State.RESUMED, scenario.state)
                scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
                eventually("Back did not background the task") {
                    scenario.state == androidx.lifecycle.Lifecycle.State.CREATED
                }
                scenario.moveToState(androidx.lifecycle.Lifecycle.State.RESUMED)
                remote()
                probePost(sibling)
                js("window.__GARCON_NATIVE__.requestServerChooser()")
                launcher()
                noEscape()
            }
        }
    }
}
