package com.garconcode.garcon

import android.os.SystemClock
import android.view.InputDevice
import android.view.MotionEvent
import android.webkit.WebView
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.UiDevice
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
        File(instrumentation.targetContext.dataDir, "servers.json").delete()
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
        lateinit var result: ResultHolder<T>
        scenario.onActivity { result = ResultHolder(it.action()) }
        return result.value
    }

    private class ResultHolder<T>(val value: T)

    fun eventually(description: String, check: () -> Boolean) {
        val end = SystemClock.elapsedRealtime() + 20_000
        while (SystemClock.elapsedRealtime() < end) {
            if (check()) return
            SystemClock.sleep(60)
        }
        fail(description)
    }

    private fun node(tag: String) = device.findObject(UiSelector().resourceId(
        instrumentation.targetContext.packageName + ":id/" + tag))

    fun exists(tag: String) = node(tag).exists()

    fun enabled(tag: String): Boolean {
        eventually("$tag enabled") { node(tag).exists() }
        return node(tag).isEnabled
    }

    fun fieldText(tag: String): String {
        eventually("$tag visible") { node(tag).exists() }
        return node(tag).text
    }

    fun setField(tag: String, text: String) {
        eventually("$tag editable") { node(tag).exists() && node(tag).isEnabled }
        node(tag).setText(text)
    }

    fun clickTag(tag: String) {
        eventually("$tag clickable") { node(tag).exists() && node(tag).isEnabled }
        node(tag).click()
    }

    fun clickRow(url: String) = clickTag("row:$url")

    fun openRowMenu(url: String, longPress: Boolean = false) {
        if (longPress) {
            val row = node("row:$url")
            eventually("row long press") { row.exists() && row.isEnabled }
            row.longClick()
        } else clickTag("overflow:$url")
    }

    fun submit(address: String = base, name: String = "") {
        if (exists("add_server")) clickTag("add_server")
        setField("address", address)
        if (name.isNotEmpty() && exists("name")) setField("name", name)
        clickTag("connect")
    }

    fun status(message: String) = eventually(message) {
        device.findObject(UiSelector().textContains(message)).exists()
    }

    fun opened() = eventually("committed page") { ui { live?.interactive == true } }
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
        val point = ui {
            val view: WebView = requireNotNull(live).view
            IntArray(2).also {
                view.getLocationInWindow(it)
                it[0] += view.width / 2
                it[1] += view.height / 2
            }
        }
        val down = SystemClock.uptimeMillis()
        ui {
            val downEvent = MotionEvent.obtain(down, SystemClock.uptimeMillis(), MotionEvent.ACTION_DOWN,
                point[0].toFloat(), point[1].toFloat(), 0)
            downEvent.source = InputDevice.SOURCE_TOUCHSCREEN
            try {
                assertTrue(window.decorView.dispatchTouchEvent(downEvent))
            } finally {
                downEvent.recycle()
            }
            val upEvent = MotionEvent.obtain(down, SystemClock.uptimeMillis(), MotionEvent.ACTION_UP,
                point[0].toFloat(), point[1].toFloat(), 0)
            upEvent.source = InputDevice.SOURCE_TOUCHSCREEN
            try {
                window.decorView.dispatchTouchEvent(upEvent)
            } finally {
                upEvent.recycle()
            }
        }
    }
}
