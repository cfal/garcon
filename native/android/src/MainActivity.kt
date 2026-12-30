package com.garconcode.garcon

import android.app.AlertDialog
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.View
import android.view.ViewGroup
import android.webkit.*
import android.widget.FrameLayout
import android.widget.TextView
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.graphics.ColorUtils
import androidx.core.graphics.Insets
import androidx.core.view.*
import androidx.webkit.*
import androidx.activity.enableEdgeToEdge
import java.util.concurrent.Executors
import com.garconcode.garcon.GarconAndroidBridge as Bridge

class MainActivity : TauriActivity() {
    companion object {
        private const val LAN = "android.permission.ACCESS_LOCAL_NETWORK"
        private val ipcExecutor = Executors.newSingleThreadExecutor()
        private var lastCrash = 0L
        @Volatile private var activeEpoch = 0L
    }

    private val main = Handler(Looper.getMainLooper())
    @Volatile private var epoch = 0L
    private var owned: WebView? = null
    private var rendererDead = false
    private lateinit var frame: FrameLayout
    private var client: GarconWebViewClient? = null
    private var dialog: AlertDialog? = null
    private var afterPermission: (() -> Unit)? = null
    private lateinit var permission: androidx.activity.result.ActivityResultLauncher<String>

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        permission = registerForActivityResult(ActivityResultContracts.RequestPermission()) {
            val callback = afterPermission
            afterPermission = null
            callback?.invoke()
        }
    }

    override fun onResume() {
        super.onResume()
        if (live(epoch)) Bridge.syncPermission(epoch, missingPermission())
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        if (live(epoch) && client?.localDocument == true) launcherColor()
    }

    private fun missingPermission() = Build.VERSION.SDK_INT >= 37 && checkSelfPermission(LAN) != PackageManager.PERMISSION_GRANTED
    fun live(token: Long) = token != 0L && activeEpoch == token && token == epoch

    private fun post(token: Long, block: (WebView) -> Unit) {
        main.post { if (live(token)) owned?.let(block) }
    }

    override fun setContentView(view: View?) {
        if (view !is WebView) {
            super.setContentView(view)
            return
        }
        val token = Bridge.nextEpoch()
        epoch = token
        activeEpoch = token
        owned = view
        view.removeJavascriptInterface("ipc")
        val features = listOf(WebViewFeature.GET_WEB_VIEW_CLIENT, WebViewFeature.WEB_MESSAGE_LISTENER,
            WebViewFeature.DOCUMENT_START_SCRIPT, WebViewFeature.SERVICE_WORKER_BASIC_USAGE,
            WebViewFeature.SERVICE_WORKER_BLOCK_NETWORK_LOADS, WebViewFeature.SERVICE_WORKER_CONTENT_ACCESS,
            WebViewFeature.SERVICE_WORKER_FILE_ACCESS, WebViewFeature.SERVICE_WORKER_SHOULD_INTERCEPT_REQUEST)
        if (view !is RustWebView || !features.all { WebViewFeature.isFeatureSupported(it) }) {
            unavailable(view)
            return
        }
        val delegate = WebViewCompat.getWebViewClient(view) ?: return unavailable(view)
        view.settings.apply {
            javaScriptCanOpenWindowsAutomatically = false
            setSupportMultipleWindows(false)
            allowFileAccess = false
            allowContentAccess = false
        }
        ServiceWorkerControllerCompat.getInstance().apply {
            serviceWorkerWebSettings.apply {
                allowFileAccess = false
                allowContentAccess = false
                blockNetworkLoads = true
            }
            setServiceWorkerClient(object : ServiceWorkerClientCompat() {
                override fun shouldInterceptRequest(request: WebResourceRequest) = blocked(403)
            })
        }
        val launcher = Bridge.onWebViewAttached(this, token, missingPermission()) ?: return unavailable(view)
        val uri = Uri.parse(launcher)
        val allowedLauncherOrigins = setOf("http://tauri.localhost", "${uri.scheme}://${uri.authority}")
        val webViewId: String = view.id
        WebViewCompat.addWebMessageListener(view, "ipc", allowedLauncherOrigins) { _, message, origin, mainFrame, _ ->
            val source = origin.toString()
            if (mainFrame && live(token) && source in allowedLauncherOrigins && message.type == WebMessageCompat.TYPE_STRING) {
                val payload = message.data ?: return@addWebMessageListener
                ipcExecutor.execute { if (live(token)) Rust.ipc(webViewId, "$source/", payload) }
            }
        }
        val client = GarconWebViewClient(this, delegate, token, launcher)
        WebViewCompat.addWebMessageListener(view, "garconAppearance", setOf("*")) { _, message, origin, mainFrame, _ ->
            if (mainFrame && live(token) && message.type == WebMessageCompat.TYPE_STRING) {
                message.data?.let { client.appearance(view, origin.toString(), it) }
            }
        }
        this.client = client
        view.webViewClient = client
        frame = FrameLayout(this)
        frame.addView(view)
        ViewCompat.setOnApplyWindowInsetsListener(frame) { parent, insets ->
            val bars = WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
            val mask = bars or WindowInsetsCompat.Type.ime()
            val padding = insets.getInsets(mask)
            parent.setPadding(padding.left, padding.top, padding.right, padding.bottom)
            WindowInsetsCompat.Builder(insets).setInsets(mask, Insets.NONE)
                .setInsetsIgnoringVisibility(bars, Insets.NONE).build()
        }
        super.setContentView(frame)
        launcherColor()
        val backCallback = object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                if (!live(token)) {
                    moveTaskToBack(true)
                    return
                }
                val list = view.copyBackForwardList()
                if (client.canNavigateBack && list.currentIndex > 0 && (0 until list.currentIndex).all {
                        Bridge.canGoBackInDeployment(token, list.getItemAtIndex(it).url)
                    }) view.goBack() else moveTaskToBack(true)
            }
        }
        view.post { if (live(token)) onBackPressedDispatcher.addCallback(this, backCallback) }
    }

    private fun unavailable(view: WebView) {
        activeEpoch = 0
        Bridge.disable(this, epoch)
        view.stopLoading()
        view.settings.javaScriptEnabled = false
        view.webViewClient = object : WebViewClient() {
            override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest) = blocked(403)
        }
        super.setContentView(TextView(this).apply { text = "Update Android System WebView" })
    }

    fun launcherColor() {
        val dark = (resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES
        paint(if (dark) Color.rgb(20, 23, 25) else Color.rgb(244, 246, 249))
    }

    fun paint(color: Int) {
        frame.setBackgroundColor(color)
        window.decorView.setBackgroundColor(color)
        val light = ColorUtils.calculateLuminance(color) > 0.5
        WindowCompat.getInsetsController(window, frame).apply {
            isAppearanceLightStatusBars = light
            isAppearanceLightNavigationBars = light
        }
    }

    fun loadUrlOnUi(epoch: Long, url: String) = post(epoch) {
        val uri = Uri.parse(url)
        if (uri.scheme in listOf("http", "https") && !uri.host.isNullOrEmpty() &&
            Bridge.decideMainFrameRequest(epoch, url) != Bridge.DENY) it.loadUrl(url)
    }

    fun reloadOnUi(epoch: Long, target: String) = post(epoch) {
        if (it.url == target && Bridge.decideMainFrameRequest(epoch, target) == Bridge.ALLOW_REMOTE) it.reload()
        else loadUrlOnUi(epoch, target)
    }

    fun stopLoadingOnUi(epoch: Long) = post(epoch) { it.stopLoading() }
    fun emitChooserUpdateOnUi(epoch: Long) = post(epoch) {
        it.evaluateJavascript("window.dispatchEvent(new Event('garcon-chooser-update'))", null)
    }

    fun requestLocalNetworkPermissionOnUi(epoch: Long, url: String, attemptId: Long, generation: Long) = post(epoch) {
        val resume: () -> Unit = {
            if (live(epoch)) Bridge.permission(epoch, url, attemptId, generation, missingPermission())
        }
        if (missingPermission()) {
            val pending = afterPermission != null
            afterPermission = resume
            if (!pending) permission.launch(LAN)
        } else resume()
    }

    fun showExternalLinkDialogOnUi(epoch: Long, url: String, captureId: Long, generation: Long, documentGeneration: Long) = post(epoch) {
        if (dialog != null || isFinishing || isDestroyed) return@post
        dialog = AlertDialog.Builder(this).setTitle("Open external link?").setMessage(url)
            .setNegativeButton("Cancel", null).setPositiveButton("Open") { _, _ ->
                if (live(epoch) && Bridge.confirmExternalOpen(epoch, url, captureId, generation, documentGeneration)) {
                    runCatching { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)).addCategory(Intent.CATEGORY_BROWSABLE)) }
                }
            }.setOnDismissListener { dialog = null }.show()
    }

    fun rendererGone(view: WebView, token: Long) {
        if (!live(token)) return
        activeEpoch = 0
        rendererDead = true
        Bridge.rendererGone(token)
        (view.parent as? ViewGroup)?.removeView(view)
        val now = android.os.SystemClock.elapsedRealtime()
        val repeated = lastCrash != 0L && now - lastCrash < 15000
        lastCrash = now
        if (repeated) super.setContentView(TextView(this).apply { text = "WebView stopped unexpectedly. Reopen Garcon to try again." })
        else main.post { if (!isDestroyed) recreate() }
    }

    override fun onDestroy() {
        if (activeEpoch == epoch) activeEpoch = 0
        dialog?.dismiss()
        dialog = null
        client = null
        super.onDestroy()
        val view = owned ?: return
        owned = null
        if (!rendererDead) view.stopLoading()
        (view.parent as? ViewGroup)?.removeView(view)
        view.destroy()
        Bridge.onWebViewDestroyed(epoch)
    }
}
