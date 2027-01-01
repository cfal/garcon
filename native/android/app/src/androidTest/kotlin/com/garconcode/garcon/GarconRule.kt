package com.garconcode.garcon

import android.os.SystemClock
import android.graphics.Rect
import android.view.InputDevice
import android.view.MotionEvent
import android.webkit.WebView
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.UiObject
import androidx.test.uiautomator.UiSelector
import okhttp3.mockwebserver.*
import org.junit.Assert.*
import org.junit.rules.ExternalResource
import java.io.File
import java.net.InetAddress
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

class GarconRule : ExternalResource() {
    val instrumentation = InstrumentationRegistry.getInstrumentation()
    val server = MockWebServer()
    val other = MockWebServer()
    lateinit var scenario: ActivityScenario<MainActivity>
    val base get() = "http://127.0.0.1:" + server.port + "/mount/"
    val outside get() = "http://127.0.0.1:" + other.port + "/"
    @Volatile var respond: (RecordedRequest) -> MockResponse = { html("ready") }
    private val device get() = UiDevice.getInstance(instrumentation)

    fun html(body: String) = MockResponse().setHeader("Content-Type", "text/html")
        .setHeader("Cache-Control", "no-store").setBody("<link rel=icon href='data:,'>$body")

    override fun before() {
        File(instrumentation.targetContext.dataDir, "servers.json").deleteRecursively()
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest) = respond(request)
        }
        other.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest) = html("outside")
        }
        listOf(server, other).forEach { it.start(InetAddress.getByName("127.0.0.1"), 0) }
        scenario = ActivityScenario.launch(MainActivity::class.java)
        eventually("chooser ready") { exists("connect") && enabled("connect") }
    }

    override fun after() {
        scenario.close()
        other.shutdown()
        server.shutdown()
    }

    fun <T> ui(action: MainActivity.() -> T): T {
        var result: Result<T>? = null
        scenario.onActivity { result = runCatching { it.action() } }
        return requireNotNull(result).getOrThrow()
    }

    fun eventually(description: String, check: () -> Boolean) {
        val end = SystemClock.elapsedRealtime() + 20_000
        while (SystemClock.elapsedRealtime() < end) {
            if (check()) return
            SystemClock.sleep(60)
        }
        fail(description)
    }

    private fun node(tag: String) = device.findObject(UiSelector().resourceId(tag))

    fun exists(tag: String) = node(tag).exists()

    fun enabled(tag: String): Boolean {
        eventually("$tag enabled") { node(tag).exists() }
        return node(tag).isEnabled
    }

    fun ready(tag: String): Boolean {
        val target = node(tag)
        return target.exists() && target.isEnabled
    }

    fun fieldText(tag: String): String {
        eventually("$tag visible") { node(tag).exists() }
        return node(tag).text
    }

    fun setField(tag: String, text: String) {
        val field = node(tag)
        eventually("$tag editable") { field.exists() && field.isEnabled }
        field.setText(text)
        eventually("$tag text") { field.text == text }
    }

    private fun stableBounds(target: UiObject) {
        eventually("stable bounds") {
            val before = target.visibleBounds
            SystemClock.sleep(100)
            before == target.visibleBounds
        }
    }

    fun clickTag(tag: String) {
        val target = node(tag)
        eventually("$tag clickable") { target.exists() && target.isEnabled }
        stableBounds(target)
        target.click()
    }

    fun clickRow(url: String) = clickTag("row:$url")

    fun scrollToRow(url: String) {
        val row = node("row:$url")
        repeat(15) {
            if (row.exists()) {
                stableBounds(row)
                return
            }
            device.swipe(device.displayWidth / 2, device.displayHeight * 70 / 100,
                device.displayWidth / 2, device.displayHeight * 35 / 100, 40)
            SystemClock.sleep(1_000)
        }
        fail("Row not found after 15 swipes: $url")
    }

    fun bounds(tag: String): Rect {
        val target = node(tag)
        eventually("$tag bounds") { target.exists() }
        stableBounds(target)
        return target.visibleBounds
    }

    fun dismissNotice() {
        val dismiss = device.findObject(UiSelector().description("Dismiss"))
        eventually("notice dismiss") { dismiss.exists() && dismiss.isEnabled }
        stableBounds(dismiss)
        dismiss.click()
        eventually("notice dismissed") { !exists("snackbar") }
    }

    fun openRowMenu(url: String, longPress: Boolean = false) {
        if (longPress) {
            val row = node("row:$url")
            eventually("row long press") { row.exists() && row.isEnabled }
            stableBounds(row)
            row.longClick()
        } else clickTag("overflow:$url")
    }

    fun submit(address: String = base) {
        eventually("server form") { exists("address") || exists("add_server") }
        if (exists("add_server")) clickTag("add_server")
        setField("address", address)
        val startedInDialog = exists("dialog")
        clickTag("connect")
        try {
            eventually("submission accepted") {
                if (startedInDialog) !exists("dialog") || exists("form_error")
                else !exists("connect") || exists("add_server") || exists("retry") || exists("form_error")
            }
        } catch (error: AssertionError) {
            val addressText = runCatching { fieldText("address") }.getOrDefault("")
            val nameText = runCatching { fieldText("name") }.getOrDefault("")
            val formError = runCatching { node("form_error").text }.getOrDefault("")
            throw AssertionError("Submit did not complete: address=$addressText, name=$nameText, dialog=${exists("dialog")}, error=$formError", error)
        }
    }

    fun status(message: String) = eventually(message) {
        device.findObject(UiSelector().textContains(message)).exists()
    }

    fun opened(url: String? = null) = eventually("committed page") {
        ui { live?.interactive == true && (url == null || live?.deployment?.url?.text == url) }
    }
    fun connect() { submit(); opened() }

    fun connectReady() {
        connect()
        awaitJs("document.readyState==='complete'")
    }

    fun openChooser() {
        evaluate("window.__GARCON_NATIVE__.requestServerChooser()")
        eventually("chooser") { ui { choosing } }
    }

    fun evaluate(source: String): String {
        val latch = CountDownLatch(1)
        var value = ""
        ui { requireNotNull(live).view.evaluateJavascript(source) { value = it; latch.countDown() } }
        assertTrue(latch.await(5, TimeUnit.SECONDS))
        return value
    }

    fun awaitJs(expression: String) = eventually(expression) { evaluate(expression) == "true" }

    fun takeRequest(path: String): RecordedRequest {
        val until = SystemClock.elapsedRealtime() + 8000
        while (SystemClock.elapsedRealtime() < until) {
            val request = server.takeRequest(100, TimeUnit.MILLISECONDS)
            if (request != null && request.path == path) return request
        }
        throw AssertionError("Missing request $path")
    }

    fun tapPage() {
        ui {
            val view: WebView = requireNotNull(live).view
            val point = IntArray(2)
            view.getLocationInWindow(point)
            point[0] += view.width / 2
            point[1] += view.height / 2
            val down = SystemClock.uptimeMillis()
            for (action in intArrayOf(MotionEvent.ACTION_DOWN, MotionEvent.ACTION_UP)) {
                val event = MotionEvent.obtain(down, SystemClock.uptimeMillis(), action,
                    point[0].toFloat(), point[1].toFloat(), 0)
                event.source = InputDevice.SOURCE_TOUCHSCREEN
                try {
                    val handled = window.decorView.dispatchTouchEvent(event)
                    if (action == MotionEvent.ACTION_DOWN) assertTrue(handled)
                } finally {
                    event.recycle()
                }
            }
        }
    }
}
