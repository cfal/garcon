package com.garconcode.garcon

import android.graphics.Bitmap
import android.graphics.Color
import android.net.Uri
import android.net.http.SslError
import android.webkit.*
import java.io.ByteArrayInputStream
import com.garconcode.garcon.GarconAndroidBridge as Bridge

internal fun blocked(status: Int) = WebResourceResponse(
    "text/plain", "UTF-8", status, if (status == 204) "No Content" else "Forbidden",
    mapOf("Content-Security-Policy" to "sandbox; default-src 'none'; frame-ancestors 'none'", "Cache-Control" to "no-store"),
    ByteArrayInputStream(ByteArray(0))
)

internal class GarconWebViewClient(
    private val activity: MainActivity,
    private val wryDelegate: WebViewClient,
    private val epoch: Long,
    private val launcher: String
) : WebViewClient() {
    private var loadSeq = 0L
    private var expectedUrl: String? = null
    private var loadFailed = false
    private var provisionalRoute: String? = null
    private var pendingFinish = false
    @Volatile private var loadCommitted = false
    @Volatile private var document = Bridge.DENY
    private var clearHistoryOnFinish = false
    private var queued: Pair<String, String>? = null
    val localDocument get() = document == Bridge.ALLOW_LOCAL
    val canNavigateBack get() = document == Bridge.ALLOW_REMOTE && !clearHistoryOnFinish && loadCommitted && !loadFailed

    private fun stripFragment(url: String?) = url?.substringBefore('#')

    private val launcherOrigins = setOf(Bridge.LOCAL, launcher).map { Uri.parse(it) }
    private val frameDestinations = setOf("iframe", "frame", "embed", "object", "document")

    private fun trustedResource(request: WebResourceRequest) = request.requestHeaders.all { (name, value) ->
        when (name.lowercase()) {
            "sec-fetch-dest" -> value.trim().lowercase() !in frameDestinations
            "origin", "referer" -> {
                val source = Uri.parse(value)
                launcherOrigins.any {
                    it.scheme.equals(source.scheme, true) && it.encodedAuthority.equals(source.encodedAuthority, true)
                }
            }
            else -> true
        }
    }

    override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse? {
        val url = request.url.toString()
        if (!activity.live(epoch)) return blocked(403)
        val decision = when {
            !request.isForMainFrame -> Bridge.decideSubresourceRequest(epoch, url)
            request.method != "GET" -> Bridge.DENY
            else -> Bridge.decideMainFrameRequest(epoch, url)
        }
        if (decision == Bridge.ALLOW_LOCAL && !request.isForMainFrame && !trustedResource(request)) return blocked(403)
        return when (decision) {
            Bridge.ALLOW_LOCAL -> wryDelegate.shouldInterceptRequest(view, request)
                ?: if (launcher != Bridge.LOCAL && request.url.authority == android.net.Uri.parse(launcher).authority) null else blocked(403)
            Bridge.ALLOW_REMOTE -> null
            else -> {
                if (!request.isForMainFrame) return blocked(403)
                recover("blocked", url)
                blocked(204)
            }
        }
    }

    override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean =
        !activity.live(epoch) || !Bridge.handleNavigation(epoch, request.url.toString(), view.url,
            request.isForMainFrame, request.isRedirect, request.hasGesture())

    override fun onPageStarted(view: WebView, url: String, favicon: Bitmap?) {
        if (!activity.live(epoch)) return
        expectedUrl = stripFragment(url)
        if (document == Bridge.ALLOW_REMOTE && expectedUrl == stripFragment(launcher)) {
            clearHistoryOnFinish = true
        }
        provisionalRoute = null
        pendingFinish = false
        loadFailed = false
        loadCommitted = false
        queued = null
        Bridge.onPageStarted(epoch, ++loadSeq, expectedUrl ?: return)
    }

    private fun recover(kind: String, url: String, status: Int = 0): Boolean {
        if (!Bridge.failure(epoch, kind, url, status)) return false
        if (kind == "blocked" && localDocument && loadCommitted) {
            activity.emitChooserUpdateOnUi(epoch)
            return true
        }
        activity.stopLoadingOnUi(epoch)
        activity.loadUrlOnUi(epoch, launcher)
        return true
    }

    override fun onReceivedError(view: WebView, request: WebResourceRequest, error: WebResourceError) {
        if (request.isForMainFrame && activity.live(epoch)) {
            if (error.description.toString().contains("ERR_ABORTED") && reconcileIdle(view)) return
            val failedUrl = request.url.toString()
            if (recover("error", failedUrl) || stripFragment(failedUrl) == expectedUrl) loadFailed = true
        }
    }

    override fun onReceivedHttpError(view: WebView, request: WebResourceRequest, response: WebResourceResponse) {
        if (request.isForMainFrame && response.statusCode >= 400 && recover("http", request.url.toString(), response.statusCode)) {
            loadFailed = true
        }
    }

    override fun onReceivedSslError(view: WebView, handler: SslErrorHandler, error: SslError) {
        handler.cancel()
        val target = error.url ?: ""
        if (recover("ssl", target)) loadFailed = true
    }

    private fun reconcileIdle(view: WebView): Boolean {
        val current = view.url ?: return false
        if (document != Bridge.ALLOW_REMOTE || !Bridge.idle(epoch, loadSeq, current)) return false
        expectedUrl = stripFragment(current)
        loadCommitted = true
        replay(view)
        return true
    }

    override fun onPageCommitVisible(view: WebView, url: String) {
        if (!activity.live(epoch) || loadFailed || loadCommitted || expectedUrl != stripFragment(url) ||
            url.startsWith("chrome-error://") || view.url?.startsWith("chrome-error://") == true) return
        val kind = Bridge.onPageCommitted(epoch, loadSeq, expectedUrl ?: return, view.url)
        if (kind == Bridge.DENY) return
        clearHistoryOnFinish = clearHistoryOnFinish || document != kind
        document = kind
        loadCommitted = true
        if (localDocument) activity.launcherColor()
        replay(view)
        if (pendingFinish) {
            pendingFinish = false
            finish(view)
        }
    }

    override fun onPageFinished(view: WebView, url: String) {
        if (!activity.live(epoch) || loadFailed || url.startsWith("chrome-error://") ||
            view.url?.startsWith("chrome-error://") == true) return
        val finishedUrl = stripFragment(url)
        val matching = expectedUrl == finishedUrl || (provisionalRoute != null && provisionalRoute == finishedUrl)
        if (!loadCommitted) {
            if (matching) onPageCommitVisible(view, expectedUrl ?: url)
            else reconcileIdle(view)
        }
        if (loadCommitted) finish(view) else if (matching) pendingFinish = true
    }

    private fun finish(view: WebView) {
        if (clearHistoryOnFinish) {
            view.clearHistory()
            clearHistoryOnFinish = view.copyBackForwardList().currentIndex != 0
        }
        replay(view)
    }

    override fun doUpdateVisitedHistory(view: WebView, url: String, isReload: Boolean) {
        if (loadFailed) return
        if (loadCommitted) Bridge.history(epoch, url)
        else if (!url.startsWith("chrome-error://") && Bridge.decideMainFrameRequest(epoch, url) == Bridge.ALLOW_REMOTE) {
            provisionalRoute = stripFragment(url)
        }
    }

    fun appearance(view: WebView, origin: String, color: String) {
        if (loadFailed || !color.matches(Regex("#[0-9a-fA-F]{6}"))) return
        queued = origin to color
        if (loadCommitted) replay(view)
    }

    private fun replay(view: WebView) {
        val (origin, color) = queued ?: return
        queued = null
        if (document == Bridge.ALLOW_REMOTE && Bridge.isTrustedAppearanceSource(epoch, origin, view.url ?: return)) {
            activity.paint(Color.parseColor(color))
        }
    }

    override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
        activity.rendererGone(view, epoch)
        return true
    }
}
