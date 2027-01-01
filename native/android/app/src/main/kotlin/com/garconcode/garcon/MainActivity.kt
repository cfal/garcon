package com.garconcode.garcon

import android.app.AlertDialog
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.net.Uri
import android.os.*
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.webkit.WebResourceRequest
import android.widget.FrameLayout
import android.widget.TextView
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.ui.platform.ComposeView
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
        internal val disk = Executors.newSingleThreadExecutor()
        private var workersBlocked = false
    }

    private val main = Handler(Looper.getMainLooper())
    private val sessions = mutableMapOf<Long, BrowserSession>()
    private val connection = ConnectionState(Build.VERSION.SDK_INT, SystemClock::elapsedRealtime)
    private val gate = LaunchGate(SystemClock::elapsedRealtime)
    private val model = ChooserModel()
    private lateinit var frame: FrameLayout
    private lateinit var chooser: ComposeView
    private lateinit var store: SelectionStore
    private val bridge by lazy { assets.open("bridge.js").bufferedReader().use { it.readText() } + "({\"platform\":\"android\"})" }
    private var dialog: AlertDialog? = null
    internal val hasExternalDialog get() = dialog?.isShowing == true
    private var permissionOutstanding = false
    private val permission = registerForActivityResult(ActivityResultContracts.RequestPermission()) {
        permissionOutstanding = false
        val effects = connection.permissionResult()
        if (effects.isNotEmpty()) applyEffects(effects)
    }
    private var picking = false
    private val picker = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        picking = false
        live?.chrome?.onPickResult(result)
    }
    private val granted get() = Build.VERSION.SDK_INT < 37 || checkSelfPermission(LAN) == PackageManager.PERMISSION_GRANTED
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
            frame.addView(TextView(this).apply { setText(R.string.update); textSize = 18f; gravity = Gravity.CENTER })
            return
        }
        model.dialog = savedInstanceState?.getBundle("dialog")?.let { saved ->
            ChooserDialog(saved.getString("originalUrl"), saved.getString("url").orEmpty(),
                saved.getString("name").orEmpty(), saved.getString("error"), saved.getString("addressError"),
                saved.getString("nameError"))
        }
        model.first = savedInstanceState?.getBundle("first")?.let { saved ->
            ChooserDialog(url = saved.getString("url").orEmpty(), addressError = saved.getString("addressError"),
                error = saved.getString("error"))
        } ?: ChooserDialog()
        installChooser()
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                if (choosing && connection.canCancel) cancel()
                else if (live?.back() != true) moveTaskToBack(true)
            }
        })
        connection.incoming = savedInstanceState?.getBundle("browser")?.let { saved ->
            Snapshot(saved.getString("deployment"), saved.getString("name"), saved.getString("route"), saved.getBoolean("chooser"))
        }
        storage({ store = SelectionStore(dataDir); store.saved }) { failure ->
            if (failure != null) model.first = model.first.copy(error = failure)
            val snapshot = connection.incoming
            connection.incoming = null
            if (failure == null && snapshot != null) {
                applyEffects(connection.restore(snapshot, granted, permissionOutstanding))
            } else {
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
        chooser = ComposeView(this)
        frame.addView(chooser, FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT,
            FrameLayout.LayoutParams.MATCH_PARENT))
        chooser.setContent {
            ChooserScreen(model, ::connectServer, {
                model.notice = null
                applyEffects(connection.retry(granted))
            }, ::cancel, ::editServer, ::removeServer)
        }
        render()
    }

    private fun parseDestination(address: String, name: String?): Destination? {
        val deployment = try {
            Deployment.parse(address)
        } catch (e: IllegalArgumentException) {
            val open = model.dialog
            if (open != null) model.dialog = open.copy(addressError = e.message)
            else if (model.rows.isEmpty()) model.first = model.first.copy(addressError = e.message)
            else model.notice = e.message
            return null
        }
        val serverName = if (name == null) model.saved?.names?.get(deployment.url.text) else try {
            SavedSelection.serverName(name)
        } catch (e: IllegalArgumentException) {
            model.dialog = model.dialog?.copy(nameError = e.message)
            return null
        }
        return Destination(deployment, serverName)
    }

    private fun connectServer(address: String, name: String?) {
        if (!model.canSubmit) return
        val destination = parseDestination(address, name) ?: return
        val effects = connection.submit(destination)
        if (effects.isEmpty()) return
        model.dialog = model.dialog?.copy(saving = true, error = null)
        model.first = model.first.copy(error = null)
        model.notice = null
        applyEffects(effects)
    }

    private fun editServer(original: String, address: String, name: String?) {
        if (!model.canSubmit) return
        val destination = parseDestination(address, name) ?: return
        val draft = model.dialog ?: return
        model.dialog = draft.copy(saving = true, error = null)
        storage({ store.edit(original, destination.deployment, destination.name) }) { failure ->
            if (failure == null) {
                model.dialog = null
                model.notice = null
                clearFailure(original)
            } else model.dialog = model.dialog?.copy(saving = false, error = failure)
            render()
        }
    }

    private fun clearFailure(url: String) {
        if (connection.failedDestination?.deployment?.url?.text == url) {
            connection.draftChanged()
            error = null
        }
    }

    private fun removeServer(url: String) {
        if (model.saved?.recents?.contains(url) != true) {
            clearFailure(url)
            model.notice = null
            render()
            return
        }
        model.notice = null
        storage({ store.removeRecent(url) }) { failure ->
            model.notice = failure
            if (failure == null) clearFailure(url)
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
        model.present(connection.openDestination, connection.pendingDestination, connection.failedDestination, error)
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

    private fun hideKeyboard() {
        WindowCompat.getInsetsController(window, frame).hide(WindowInsetsCompat.Type.ime())
    }

    private fun cancel() {
        hideKeyboard()
        model.dialog = null
        model.notice = null
        error = null
        applyEffects(connection.cancel())
    }

    private fun applyEffects(effects: List<Effect>) {
        if (isDestroyed || isFinishing) return
        for (effect in effects) when (effect) {
            is Effect.Save -> {
                error = null
                val draft = model.dialog
                storage({ store.select(effect.destination.deployment, effect.destination.name) }) { failure ->
                    val effects = connection.saved(effect.attempt, granted, failure)
                    if (effects.isEmpty()) {
                        if (model.dialog === draft && draft?.saving == true) model.dialog = draft.copy(saving = false)
                        render()
                    } else if (failure != null) {
                        render()
                        if (draft != null) model.dialog = draft.copy(saving = false, error = failure)
                        else if (model.rows.isEmpty()) model.first = model.first.copy(error = failure)
                        else model.notice = failure
                    } else {
                        model.dialog = null
                        model.first = ChooserDialog()
                        applyEffects(effects)
                    }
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
                error = effect.failure?.takeIf { connection.failedDestination != null }
                if (effect.failure != null && connection.failedDestination == null) model.notice = effect.failure
                if (!effect.visible) {
                    model.notice = null
                    hideKeyboard()
                } else if (live != null) {
                    live?.view?.clearFocus()
                    hideKeyboard()
                }
                chooser.isVisible = effect.visible
                if (effect.visible) chooser.requestFocus()
            }
        }
        render()
        if (!choosing && effects.any { it is Effect.Chooser }) live?.view?.requestFocus()
    }

    private fun ask() {
        if (permissionOutstanding) return
        permissionOutstanding = true
        permission.launch(LAN)
    }

    internal fun pick(intent: Intent) {
        check(!picking)
        picker.launch(intent)
        picking = true
    }

    internal fun loadError() = "Unable to load the server." + if (granted) "" else
        " Check local network access in Android settings."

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
                if (browser.interactive && document == browser.client.document &&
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
        outState.putBundle("first", Bundle().apply {
            putString("url", model.first.url)
            putString("error", model.first.error)
            putString("addressError", model.first.addressError)
        })
        model.dialog?.let { draft ->
            outState.putBundle("dialog", Bundle().apply {
                putString("originalUrl", draft.originalUrl)
                putString("url", draft.url)
                putString("name", draft.name)
                putString("error", draft.error)
                putString("addressError", draft.addressError)
                putString("nameError", draft.nameError)
            })
        }
        val snapshot = connection.snapshot()
        outState.putBundle("browser", Bundle().apply {
            putString("deployment", snapshot.deployment)
            putString("name", snapshot.name)
            putString("route", snapshot.route)
            putBoolean("chooser", snapshot.chooserVisible)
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
