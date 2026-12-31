package com.garconcode.garcon.session

import android.graphics.Bitmap
import android.graphics.Color
import android.net.http.SslError
import android.os.Handler
import android.os.Looper
import android.webkit.*
import com.garconcode.garcon.policy.*
import java.io.ByteArrayInputStream

internal fun blocked(status: Int) = WebResourceResponse(
    "text/plain", "UTF-8", status, if (status == 204) "No Content" else "Forbidden",
    mapOf("Content-Security-Policy" to "sandbox; default-src 'none'; frame-ancestors 'none'", "Cache-Control" to "no-store"),
    ByteArrayInputStream(ByteArray(0))
)

internal class GarconWebViewClient(private val session: BrowserSession) : WebViewClient() {
    private val main = Handler(Looper.getMainLooper())
    private val host get() = session.host
    private var loadSeq = 0L
    @Volatile private var latestMainUrl: String? = null
    private var expectedUrl: String? = null
    private var pendingFinish = false
    private var loadCommitted = false
    private var loadFailed = false
    private var lost = false
    private var queued: Int? = null
    private var previous: CanonicalUrl? = null
    var color: Int? = null
        private set
    var provisionalRoute: CanonicalUrl? = null
        private set
    var attempt: Long? = null
        private set
    val document get() = loadSeq
    private val canRestore get() = session.current && previous != null && key(session.view.url) == key(previous?.text)
    val committed get() = !session.retired && loadCommitted && !loadFailed && session.allows(session.view.url) != null

    private fun key(text: String?) = text?.substringBefore('#')

    override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse? {
        if (session.retired) return blocked(403)
        if (!request.isForMainFrame) return null
        val url = request.url.toString()
        if (request.method == "GET" && session.allows(url) != null) {
            latestMainUrl = key(url)
            return null
        }
        main.post {
            if (!session.retired && (attempt == null || matches(url))) refused()
        }
        return blocked(204)
    }

    private fun refused() {
        if (attempt != null) fail("Server redirected outside its mount.")
        else reconcileIdle()
    }

    override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
        if (session.retired) return true
        val text = request.url.toString()
        val target = NavigationTarget.parse(text)
        val action = NavigationPolicy.decide(session.deployment, target, mainFrame = request.isForMainFrame,
            method = request.method,
            gesture = request.hasGesture(), redirect = request.isRedirect, committed = session.interactive)
        if (!request.isForMainFrame) return action != Action.ALLOW
        when (action) {
            Action.ALLOW -> {
                expectNavigation(text)
                return false
            }
            Action.CHOOSER -> host.switchServer(session)
            Action.RELOAD -> host.reload(session)
            Action.PROMPT -> host.external(session, target as CanonicalUrl)
            Action.DENY -> if (request.isRedirect) refused()
            Action.READY -> Unit
        }
        return true
    }

    fun begin(id: Long, target: String) {
        lost = false
        attempt = id
        start(target)
    }

    private fun start(url: String) {
        loadSeq++
        session.chrome.cancel()
        host.documentChanged(session)
        expectNavigation(url)
        loadFailed = false
        loadCommitted = false
        pendingFinish = false
        queued = null
    }

    override fun onPageStarted(view: WebView, url: String, favicon: Bitmap?) {
        if (session.retired || lost || url.startsWith("chrome-error://")) return
        if (attempt != null && expectedUrl == key(url)) return
        if (session.allows(url) == null) {
            refused()
            return
        }
        start(url)
    }

    private fun fail(message: String) {
        if (loadFailed) return
        val id = attempt
        val sequence = loadSeq
        attempt = null
        loadFailed = true
        queued = null
        main.post {
            if (session.retired) return@post
            if (id != null) host.failed(session, id, message)
            else if (sequence == loadSeq && session.current) host.documentLost(session, message)
        }
    }

    fun stopAttempt() {
        if (session.retired) return
        attempt = null
        loadFailed = true
        queued = null
        session.view.stopLoading()
        reconcileIdle()
    }

    private fun remember(route: CanonicalUrl) {
        previous = route
        expectNavigation(route.text)
    }

    private fun expectNavigation(url: String?) {
        expectedUrl = key(url)
        latestMainUrl = null
        provisionalRoute = null
    }

    private fun matchesFailure(url: String): Boolean {
        if (attempt == null) latestMainUrl?.let { return key(url) == it }
        return matches(url)
    }

    private fun matches(url: String?) = key(url) == expectedUrl || provisionalRoute?.let { key(it.text) == key(url) } == true

    override fun onReceivedError(view: WebView, request: WebResourceRequest, error: WebResourceError) {
        if (session.retired || !request.isForMainFrame || !matchesFailure(request.url.toString())) return
        loseDocument(view, host.loadError())
    }

    override fun onReceivedHttpError(view: WebView, request: WebResourceRequest, response: WebResourceResponse) {
        if (session.retired || !request.isForMainFrame || response.statusCode < 400 || !matchesFailure(request.url.toString())) return
        loseDocument(view, "The server returned HTTP " + response.statusCode + ".")
    }

    private fun loseDocument(view: WebView, message: String) {
        if (lost) return
        lost = true
        previous = null
        fail(message)
        view.stopLoading()
    }

    override fun onReceivedSslError(view: WebView, handler: SslErrorHandler, error: SslError) {
        handler.cancel()
        val url = error.url ?: return
        if (!session.retired && matchesFailure(url)) fail(host.loadError())
    }

    private fun reconcileIdle() {
        if (!canRestore) return
        expectNavigation(session.view.url)
        loadCommitted = true
        loadFailed = false
        replay()
    }

    private fun commit(view: WebView, url: String) {
        if (session.retired || loadFailed || loadCommitted || !matches(url)) return
        val route = session.allows(view.url) ?: return
        loadCommitted = true
        remember(route)
        val id = attempt
        attempt = null
        host.committed(session, id, route)
        replay()
    }

    override fun onPageCommitVisible(view: WebView, url: String) = commit(view, url)

    override fun onPageFinished(view: WebView, url: String) {
        if (session.retired || loadFailed || url.startsWith("chrome-error://")) return
        if (matches(url)) {
            commit(view, url)
            pendingFinish = !loadCommitted
        } else if (attempt == null && !loadCommitted) reconcileIdle()
    }

    override fun doUpdateVisitedHistory(view: WebView, url: String, isReload: Boolean) {
        if (session.retired || loadFailed) return
        val route = session.allows(url) ?: return
        if (loadCommitted && session.current) {
            remember(route)
            host.committed(session, null, route)
        } else {
            provisionalRoute = route
            if (pendingFinish) commit(view, url)
        }
    }

    fun appearance(value: String) {
        if (session.retired || loadFailed) return
        val rgb = NavigationPolicy.parseBackgroundColor(value) ?: return
        queued = Color.rgb(rgb[0], rgb[1], rgb[2])
        if (committed) replay()
    }

    private fun replay() {
        val next = queued ?: return
        if (!committed || !session.current) return
        queued = null
        color = next
        if (!host.choosing) host.paint(next)
    }

    override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
        if (!session.retired) host.rendererGone(session)
        return true
    }
}
