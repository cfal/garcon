package com.garconcode.garcon.session

import android.net.Uri
import android.view.ViewGroup
import android.webkit.WebView
import androidx.webkit.*
import com.garconcode.garcon.MainActivity
import com.garconcode.garcon.policy.CanonicalUrl
import com.garconcode.garcon.policy.Deployment

internal class BrowserSession(val host: MainActivity, val id: Long, val deployment: Deployment) {
    @Volatile var retired = false
        private set
    val view = WebView(host)
    val client = GarconWebViewClient(this)
    val chrome = GarconWebChromeClient(this)
    val current get() = !retired && host.live === this
    val interactive get() = current && client.committed && host.foreground && !host.choosing

    fun allows(text: String?) = text?.let(CanonicalUrl::parse)?.takeIf(deployment::allows)

    fun install(bridge: String) {
        view.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = true
            mediaPlaybackRequiresUserGesture = false
            allowFileAccess = false
            allowContentAccess = false
            setSupportMultipleWindows(false)
            javaScriptCanOpenWindowsAutomatically = false
            setGeolocationEnabled(false)
        }
        view.webViewClient = client
        view.webChromeClient = chrome
        val origins = setOf(deployment.origin)
        WebViewCompat.addWebMessageListener(view, "garconAppearance", origins) { sender, message, origin, main, _ ->
            if (main && !retired && sender === view && origin.toString().trimEnd('/') == deployment.origin &&
                message.type == WebMessageCompat.TYPE_STRING) message.data?.let(client::appearance)
        }
        WebViewCompat.addDocumentStartJavaScript(view, bridge, origins)
    }

    fun load(effect: Effect.Load) {
        val target = effect.route.text
        if (Uri.parse(target).toString() != target || !deployment.allows(effect.route)) {
            host.failed(this, effect.attempt, "Unable to load the server.")
            return
        }
        client.begin(effect.attempt, target)
        if (effect.reload && view.url == target) view.reload() else view.loadUrl(target)
    }

    fun back(): Boolean {
        if (!interactive || !view.canGoBack()) return false
        val list = view.copyBackForwardList()
        if (list.currentIndex <= 0 || (0 until list.currentIndex).any { allows(list.getItemAtIndex(it).url) == null }) return false
        view.goBack()
        return true
    }

    fun retire() {
        if (retired) return
        retired = true
        chrome.cancel()
        (view.parent as? ViewGroup)?.removeView(view)
        view.destroy()
    }
}
