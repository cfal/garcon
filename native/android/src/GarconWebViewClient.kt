package com.garconcode.garcon

import android.graphics.Bitmap
import android.graphics.Color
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
    private var loadCommitted = false
    private var finished = false
    private var document = Bridge.DENY
    private var clearHistoryOnFinish = false
    private var queued: Pair<String, String>? = null
    val canNavigateBack get() = document == Bridge.ALLOW_REMOTE && !clearHistoryOnFinish && loadCommitted && !loadFailed

    private fun stripFragment(url: String?) = url?.substringBefore('#')

    override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse? {
        val url = request.url.toString()
        if (!activity.live(epoch)) return blocked(403)
        val decision = when {
            !request.isForMainFrame -> Bridge.decideSubresourceRequest(epoch, url)
            request.method != "GET" -> Bridge.DENY
            else -> Bridge.decideMainFrameRequest(epoch, url)
        }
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
        loadFailed = false
        loadCommitted = false
        finished = false
        queued = null
        Bridge.onPageStarted(epoch, ++loadSeq, expectedUrl ?: return)
    }

    private fun recover(kind: String, url: String, status: Int = 0): Boolean {
        if (!Bridge.failure(epoch, kind, url, status)) return false
        activity.stopLoadingOnUi(epoch)
        activity.loadUrlOnUi(epoch, launcher)
        return true
    }

    override fun onReceivedError(view: WebView, request: WebResourceRequest, error: WebResourceError) {
        if (request.isForMainFrame && activity.live(epoch)) {
            loadFailed = true
            recover("error", request.url.toString())
        }
    }

    override fun onReceivedHttpError(view: WebView, request: WebResourceRequest, response: WebResourceResponse) {
        if (request.isForMainFrame && response.statusCode >= 400 && recover("http", request.url.toString(), response.statusCode)) {
            loadFailed = true
        }
    }

    override fun onReceivedSslError(view: WebView, handler: SslErrorHandler, error: SslError) {
        handler.cancel()
        if (recover("ssl", error.url)) loadFailed = true
    }

    override fun onPageCommitVisible(view: WebView, url: String) {
        if (!activity.live(epoch) || loadFailed || loadCommitted || expectedUrl != stripFragment(url) ||
            stripFragment(view.url) != expectedUrl || url.startsWith("chrome-error://")) return
        val kind = Bridge.onPageCommitted(epoch, loadSeq, expectedUrl ?: return)
        if (kind == Bridge.DENY) return
        loadCommitted = true
        clearHistoryOnFinish = clearHistoryOnFinish || document != kind
        document = kind
        if (kind == Bridge.ALLOW_LOCAL) activity.launcherColor()
        replay(view)
        if (finished) finish(view)
    }

    override fun onPageFinished(view: WebView, url: String) {
        if (!activity.live(epoch) || loadFailed || expectedUrl != stripFragment(url) || stripFragment(view.url) != expectedUrl) return
        finished = true
        if (loadCommitted) finish(view)
    }

    private fun finish(view: WebView) {
        if (clearHistoryOnFinish) {
            view.clearHistory()
            clearHistoryOnFinish = view.copyBackForwardList().currentIndex != 0
        }
        replay(view)
        if (document == Bridge.ALLOW_LOCAL) activity.emitChooserUpdateOnUi(epoch)
    }

    override fun doUpdateVisitedHistory(view: WebView, url: String, isReload: Boolean) {
        if (loadCommitted && !loadFailed) Bridge.history(epoch, url)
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
