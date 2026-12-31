package com.garconcode.garcon

import android.app.AlertDialog
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.net.Uri
import android.os.*
import android.view.View
import android.view.ViewGroup
import android.webkit.WebResourceRequest
import android.widget.FrameLayout
import android.widget.TextView
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.graphics.ColorUtils
import androidx.core.graphics.Insets
import androidx.core.view.*
import androidx.webkit.*
import com.garconcode.garcon.chooser.*
import com.garconcode.garcon.policy.*
import com.garconcode.garcon.session.*
import com.garconcode.garcon.store.*
import java.util.concurrent.Executors

class MainActivity : ComponentActivity() {
    companion object {
        private const val LAN = "android.permission.ACCESS_LOCAL_NETWORK"
        private val disk = Executors.newSingleThreadExecutor()
        private var workersBlocked = false
    }

    private val main = Handler(Looper.getMainLooper())
    private val sessions = mutableMapOf<Long, BrowserSession>()
    private val connection = ConnectionState(Build.VERSION.SDK_INT, SystemClock::elapsedRealtime)
    private val gate = LaunchGate(SystemClock::elapsedRealtime)
    private val model = ChooserModel()
    private lateinit var frame: FrameLayout
    private lateinit var chooser: ChooserView
    private lateinit var store: SelectionStore
    private val bridge by lazy { assets.open("bridge.js").bufferedReader().use { it.readText() } + "({\"platform\":\"android\"})" }
    private var dialog: AlertDialog? = null
    internal val hasExternalDialog get() = dialog?.isShowing == true
    private var permissionOutstanding = false
    private val permission = registerForActivityResult(ActivityResultContracts.RequestPermission()) {
        permissionOutstanding = false
        refreshPermission()
        val effects = connection.permissionResult()
        if (effects.isNotEmpty()) applyEffects(effects)
    }
    private var picking = false
    private val picker = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        picking = false
        live?.chrome?.onPickResult(result)
    }
    private var granted = false
    private var error: String? = null
    internal var live: BrowserSession? = null
        private set
    internal var foreground = false
        private set
    internal val choosing get() = chooser.isVisible

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        picking = savedInstanceState?.getBoolean("picking") == true
        permissionOutstanding = savedInstanceState?.getBoolean("permissionOutstanding") == true
        enableEdgeToEdge()
        frame = FrameLayout(this)
        ViewCompat.setOnApplyWindowInsetsListener(frame) { parent, insets ->
            val bars = WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
            val mask = bars or WindowInsetsCompat.Type.ime()
            val padding = insets.getInsets(mask)
            parent.setPadding(padding.left, padding.top, padding.right, padding.bottom)
            WindowInsetsCompat.Builder(insets).setInsets(mask, Insets.NONE)
                .setInsetsIgnoringVisibility(bars, Insets.NONE).build()
        }
        setContentView(frame)
        launcherColor()
        if (!runCatching { prepareWebView() }.getOrDefault(false)) {
            frame.addView(TextView(this).apply { setText(R.string.update); textSize = 18f })
            return
        }
        model.dialog = savedInstanceState?.getBundle("dialog")?.let { saved ->
            ChooserDialog(saved.getString("originalUrl"), saved.getString("url").orEmpty(),
                saved.getString("name").orEmpty(), saved.getString("error"))
        }
        model.menuUrl = savedInstanceState?.getString("menuUrl")
        model.fieldError = savedInstanceState?.getString("fieldError")
        installChooser()
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                if (choosing && connection.canCancel) cancel()
                else if (live?.back() != true) moveTaskToBack(true)
            }
        })
        refreshPermission()
        connection.incoming = savedInstanceState?.getBundle("browser")?.let { saved ->
            Snapshot(saved.getString("deployment"), saved.getString("name"), saved.getString("route"),
                saved.getBoolean("chooser"), saved.getString("url").orEmpty(), saved.getString("draft").orEmpty())
        }
        storage({ store = SelectionStore(dataDir); store.saved }) { failure ->
            error = failure
            val snapshot = connection.incoming
            connection.incoming = null
            if (failure == null && snapshot != null) {
                chooser.fill(snapshot.draftUrl, snapshot.draftName)
                applyEffects(connection.restore(snapshot, granted, permissionOutstanding))
            } else {
                model.saved?.lastUrl?.let { chooser.fill(it) }
                render()
            }
        }
    }

    private fun prepareWebView(): Boolean {
        val features = listOf(WebViewFeature.WEB_MESSAGE_LISTENER, WebViewFeature.DOCUMENT_START_SCRIPT,
            WebViewFeature.SERVICE_WORKER_BASIC_USAGE, WebViewFeature.SERVICE_WORKER_BLOCK_NETWORK_LOADS,
            WebViewFeature.SERVICE_WORKER_CONTENT_ACCESS, WebViewFeature.SERVICE_WORKER_FILE_ACCESS,
            WebViewFeature.SERVICE_WORKER_SHOULD_INTERCEPT_REQUEST)
        if (!features.all { WebViewFeature.isFeatureSupported(it) }) return false
        if (!workersBlocked) {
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
            workersBlocked = true
        }
        return true
    }

    private fun installChooser() {
        chooser = ChooserView(this, model, ::connectServer,
            { applyEffects(connection.retry(granted)) }, ::cancel, ::editServer, ::removeServer, ::draftChanged)
        frame.addView(chooser)
        render()
    }

    private fun validServer(address: String, name: String?): Boolean {
        try {
            Deployment.parse(address)
            SavedSelection.serverName(name)
            return true
        } catch (e: IllegalArgumentException) {
            val open = model.dialog
            if (open != null) model.dialog = open.copy(error = e.message, saving = false)
            else model.fieldError = e.message
            return false
        }
    }

    private fun connectServer(address: String, name: String?) {
        if (!validServer(address, name)) {
            render()
            return
        }
        model.dialog = null
        model.fieldError = null
        applyEffects(connection.submit(address, name))
    }

    private fun editServer(original: String, address: String, name: String?) {
        if (!validServer(address, name)) {
            render()
            return
        }
        val deployment = Deployment.parse(address)
        val draft = model.dialog ?: return
        model.dialog = draft.copy(saving = true, error = null)
        storage({ store.edit(original, deployment, name) }) { failure ->
            if (failure == null) model.dialog = null
            else model.dialog = model.dialog?.copy(saving = false, error = failure)
            render()
        }
    }

    private fun removeServer(url: String) {
        if (model.saved?.recents?.contains(url) != true) {
            if (connection.failedDestination?.deployment?.url?.text == url) {
                connection.draftChanged()
                error = null
            }
            render()
            return
        }
        storage({ store.removeRecent(url) }) { failure ->
            if (failure != null || !connection.canRetry) error = failure
            render()
        }
    }

    private fun draftChanged() {
        if (connection.canRetry) {
            connection.draftChanged()
            error = null
            render()
        }
    }

    private fun storage(work: () -> SavedSelection, done: (String?) -> Unit) {
        disk.execute {
            val result = runCatching(work)
            main.post {
                if (!isDestroyed && !isFinishing) {
                    result.getOrNull()?.let { model.saved = it }
                    done(result.exceptionOrNull()?.message)
                }
            }
        }
    }

    private fun render() {
        chooser.render(connection.openDestination, connection.pendingDestination, connection.failedDestination,
            error, connection.canCancel)
        paint((if (choosing) null else live?.client?.color) ?: getColor(R.color.surface))
        for (browser in sessions.values) {
            val covered = choosing || browser !== live
            browser.view.apply {
                isFocusableInTouchMode = !covered
                isFocusable = !covered
                descendantFocusability = if (covered) ViewGroup.FOCUS_BLOCK_DESCENDANTS else ViewGroup.FOCUS_AFTER_DESCENDANTS
                importantForAccessibility = if (covered) View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS
                    else View.IMPORTANT_FOR_ACCESSIBILITY_AUTO
            }
        }
    }

    private fun cancel() {
        chooser.dismissKeyboard()
        model.dialog = null
        model.menuUrl = null
        error = null
        applyEffects(connection.cancel())
    }

    private fun applyEffects(effects: List<Effect>) {
        if (isDestroyed || isFinishing) return
        for (effect in effects) when (effect) {
            is Effect.Save -> {
                error = null
                storage({ store.select(effect.destination.deployment, effect.destination.name) }) {
                    applyEffects(connection.saved(effect.attempt, granted, it))
                }
            }
            is Effect.Create -> {
                error = null
                val browser = BrowserSession(this, effect.session, effect.deployment)
                sessions[effect.session] = browser
                try {
                    browser.install(bridge)
                } catch (_: IllegalArgumentException) {
                    applyEffects(connection.failure(effect.session, "Unable to load the server."))
                    return
                }
                browser.view.importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS
                frame.addView(browser.view, 0)
            }
            is Effect.AskPermission -> ask()
            is Effect.Load -> sessions.getValue(effect.session).load(effect)
            is Effect.Deadline -> main.postDelayed({
                val browser = sessions.values.firstOrNull { it.client.attempt == effect.attempt }
                    ?: return@postDelayed
                val next = connection.deadline(browser.client.attempt, browser.client.provisionalRoute)
                if (next.isNotEmpty()) applyEffects(next)
            }, effect.delayMs)
            is Effect.Timeout -> failed(sessions.getValue(effect.session), effect.attempt, "The server did not respond in time.")
            is Effect.Attach -> live = sessions.getValue(effect.session)
            is Effect.Retire -> sessions.remove(effect.session)?.let { browser ->
                if (live === browser) live = null
                browser.retire()
            }
            is Effect.Chooser -> {
                if (effect.visible && !choosing && effect.failure != null) {
                    connection.current?.let { chooser.fill(it.deployment.url.text, it.name) }
                }
                error = effect.failure
                if (!effect.visible) chooser.dismissKeyboard()
                else if (live != null) {
                    live?.view?.clearFocus()
                    chooser.dismissKeyboard()
                }
                chooser.isVisible = effect.visible
                if (effect.visible) chooser.requestFocus()
            }
        }
        render()
        if (!choosing && effects.any { it is Effect.Chooser }) live?.view?.requestFocus()
    }

    private fun refreshPermission() {
        granted = Build.VERSION.SDK_INT < 37 || checkSelfPermission(LAN) == PackageManager.PERMISSION_GRANTED
    }

    private fun ask() {
        if (permissionOutstanding) return
        permissionOutstanding = true
        permission.launch(LAN)
    }

    internal fun pick(intent: Intent) {
        check(!picking)
        picking = true
        try {
            picker.launch(intent)
        } catch (error: RuntimeException) {
            picking = false
            throw error
        }
    }

    internal fun loadError() = "Unable to load the server." + if (granted) "" else
        " Allow local network access in Android settings or tap Retry to request permission."

    internal fun failed(browser: BrowserSession, id: Long, message: String) {
        if (connection.activeAttempt != id) return
        browser.client.stopAttempt()
        applyEffects(connection.failure(id, message, browser.client.committed))
    }

    internal fun committed(browser: BrowserSession, id: Long?, route: CanonicalUrl) {
        if (id != null) applyEffects(connection.commit(id, route))
        else connection.routeChanged(browser.id, route)
    }

    internal fun documentLost(browser: BrowserSession, message: String) {
        if (live === browser) applyEffects(connection.documentLost(browser.id, message))
    }

    internal fun rendererGone(browser: BrowserSession) {
        documentChanged(browser)
        browser.retire()
        applyEffects(connection.rendererGone(browser.id, foreground, granted))
    }

    internal fun switchServer(browser: BrowserSession) {
        val effects = connection.switchServer(browser.id)
        if (effects.isEmpty()) return
        dialog?.dismiss()
        connection.current?.let { chooser.fill(it.deployment.url.text, it.name) }
        applyEffects(effects)
    }

    internal fun reload(browser: BrowserSession) {
        val document = browser.client.document
        main.post {
            if (browser.interactive && document == browser.client.document) applyEffects(connection.reload(browser.id))
        }
    }

    internal fun documentChanged(browser: BrowserSession) {
        if (browser === live) dialog?.dismiss()
    }

    internal fun external(browser: BrowserSession, target: CanonicalUrl) {
        if (!browser.interactive || dialog != null) return
        val document = browser.client.document
        dialog = AlertDialog.Builder(this).setTitle(R.string.external).setMessage(target.text)
            .setNegativeButton(R.string.cancel, null)
            .setPositiveButton(R.string.open) { _, _ ->
                val source = browser.allows(browser.view.url)
                val uri = Uri.parse(target.text)
                if (browser.interactive && document == browser.client.document && uri.toString() == target.text &&
                    source != null && ExternalLinkPolicy.allows(browser.deployment, source, target) && gate.admit()) {
                    runCatching { startActivity(Intent(Intent.ACTION_VIEW, uri).addCategory(Intent.CATEGORY_BROWSABLE)) }
                }
            }.setOnDismissListener { dialog = null }.show()
    }

    private fun launcherColor() = paint(getColor(R.color.surface))

    internal fun paint(color: Int) {
        frame.setBackgroundColor(color)
        window.decorView.setBackgroundColor(color)
        val light = ColorUtils.calculateLuminance(color) > 0.5
        WindowCompat.getInsetsController(window, frame).apply {
            isAppearanceLightStatusBars = light
            isAppearanceLightNavigationBars = light
        }
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        if (::chooser.isInitialized) render()
    }

    override fun onResume() {
        super.onResume()
        foreground = true
        if (!::chooser.isInitialized) return
        refreshPermission()
        applyEffects(connection.resume(granted))
    }

    override fun onPause() {
        foreground = false
        super.onPause()
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        if (!::chooser.isInitialized) return
        outState.putBoolean("picking", picking)
        outState.putBoolean("permissionOutstanding", permissionOutstanding)
        outState.putString("menuUrl", model.menuUrl)
        outState.putString("fieldError", model.fieldError)
        model.dialog?.let { draft ->
            outState.putBundle("dialog", Bundle().apply {
                putString("originalUrl", draft.originalUrl)
                putString("url", draft.url)
                putString("name", draft.name)
                putString("error", draft.error)
            })
        }
        val snapshot = connection.snapshot(model.url, model.name)
        outState.putBundle("browser", Bundle().apply {
            putString("deployment", snapshot.deployment)
            putString("name", snapshot.name)
            putString("route", snapshot.route)
            putBoolean("chooser", snapshot.chooserVisible)
            putString("url", snapshot.draftUrl)
            putString("draft", snapshot.draftName)
        })
    }

    override fun onDestroy() {
        main.removeCallbacksAndMessages(null)
        dialog?.dismiss()
        sessions.values.forEach { it.retire() }
        sessions.clear()
        live = null
        super.onDestroy()
    }
}
