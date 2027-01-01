package com.garconcode.garcon

import android.app.Instrumentation
import android.content.ComponentName
import android.content.Intent
import android.content.ClipData
import android.content.ContentValues
import android.net.Uri
import android.provider.MediaStore
import android.webkit.WebChromeClient.FileChooserParams
import com.garconcode.garcon.policy.Deployment
import com.garconcode.garcon.session.BrowserSession
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import java.util.concurrent.CopyOnWriteArrayList

class FileChooserTest {
    @get:Rule val app = GarconRule()

    private data class Launched(val action: String?, val openable: Boolean, val type: String?,
        val mimes: List<String>?, val multiple: Boolean)

    private class Monitor(val files: List<Uri>) : Instrumentation.ActivityMonitor() {
        @Volatile var cancel = false
        @Volatile var missing = false
        @Volatile var hold = false
        @Volatile var outcome: List<Uri>? = null
        @Volatile var choice = 0
        @Volatile var opened = 0
        val launched = CopyOnWriteArrayList<Launched>()
        override fun onStartActivity(intent: Intent): Instrumentation.ActivityResult? {
            if (intent.action == Intent.ACTION_GET_CONTENT) {
                val multiple = intent.getBooleanExtra(Intent.EXTRA_ALLOW_MULTIPLE, false)
                launched += Launched(intent.action, intent.hasCategory(Intent.CATEGORY_OPENABLE), intent.type,
                    intent.getStringArrayExtra(Intent.EXTRA_MIME_TYPES)?.toList(), multiple)
                intent.component = ComponentName("com.garconcode.garcon.test",
                    if (missing) "missing.Picker" else StubPicker::class.java.name)
                intent.putExtra("cancel", cancel)
                intent.putExtra("hold", hold)
                val items = outcome ?: if (multiple) files.take(2) else listOf(files[choice])
                val clip = ClipData.newRawUri("one", items.first())
                items.drop(1).forEach { clip.addItem(ClipData.Item(it)) }
                intent.clipData = clip
                intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                opened++
            }
            return null
        }
    }

    private fun picker(multiple: Boolean = false, run: (Monitor) -> Unit) {
        val resolver = app.instrumentation.targetContext.contentResolver
        val files = mutableListOf<Uri>()
        val monitor = Monitor(files)
        app.instrumentation.addMonitor(monitor)
        try {
            for (index in 1..3) {
                val values = ContentValues().apply {
                    put(MediaStore.MediaColumns.DISPLAY_NAME, "garcon-picker-$index.txt")
                    put(MediaStore.MediaColumns.MIME_TYPE, "text/plain")
                }
                val uri = requireNotNull(resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values))
                files.add(uri)
                requireNotNull(resolver.openOutputStream(uri)).use { it.write(byteArrayOf(0, 10, -1, index.toByte())) }
            }
            val attribute = if (multiple) "multiple" else ""
            app.respond = { app.html("""<input type=file $attribute accept="text/plain" style="position:fixed;inset:0;width:100%;height:100%">
                  <script>
                    const input = document.querySelector('input');
                    input.onchange = async () => {
                      for (const file of input.files) await fetch('upload',{method:'POST',body:file});
                      input.value = '';
                    };
                  </script>""")
            }
            app.connectReady()
            run(monitor)
            monitor.launched.forEach {
                assertEquals(Intent.ACTION_GET_CONTENT, it.action)
                assertTrue(it.openable)
            }
        } finally {
            sendRelease()
            app.instrumentation.removeMonitor(monitor)
            files.forEach { resolver.delete(it, null, null) }
        }
    }

    private fun uploaded(last: Byte) {
        val request = app.takeRequest("/mount/upload")
        assertArrayEquals(byteArrayOf(0, 10, -1, last), request.body.readByteArray())
    }

    @Test fun singleAndSecondPickReturnExactBytes() = picker { monitor ->
        repeat(2) { app.tapPage(); uploaded(1) }
        assertEquals(2, monitor.opened)
    }

    @Test fun multipleReturnsClipInOrder() = picker(true) {
        app.tapPage()
        uploaded(1)
        uploaded(2)
    }

    private fun awaitHeldPicker(monitor: Monitor) {
        app.eventually("held picker") {
            monitor.opened == 1 && app.scenario.state == androidx.lifecycle.Lifecycle.State.CREATED
        }
    }

    private fun sendRelease() =
        app.instrumentation.context.sendBroadcast(Intent("com.garconcode.garcon.test.RELEASE_PICKER")
            .setPackage("com.garconcode.garcon.test"))

    private fun releasePicker(monitor: Monitor) {
        monitor.hold = false
        app.eventually("picker released") {
            sendRelease()
            app.ui { foreground }
        }
    }

    private fun startHeldPicker(monitor: Monitor) {
        monitor.hold = true
        monitor.choice = 2
        app.tapPage()
        awaitHeldPicker(monitor)
    }

    private fun finishHeldPicker(monitor: Monitor) {
        releasePicker(monitor)
        app.opened()
        app.awaitJs("document.readyState==='complete'")
        app.eventually("picker result") { app.ui { live?.chrome?.picking == false } }
        monitor.choice = 1
        app.tapPage()
        uploaded(2)
        monitor.choice = 0
        app.tapPage()
        uploaded(1)
        assertEquals(3, monitor.opened)
    }

    private fun fileChooserParams(accept: Array<String> = emptyArray<String>(),
        mode: Int = FileChooserParams.MODE_OPEN) = object : FileChooserParams() {
        override fun getMode() = mode
        override fun getAcceptTypes() = accept
        override fun isCaptureEnabled() = false
        override fun getTitle(): CharSequence? = null
        override fun getFilenameHint(): String? = null
        override fun createIntent() = Intent(Intent.ACTION_GET_CONTENT)
    }

    @Test fun heldResultAfterRecreationDoesNotUpload() = picker { monitor ->
        startHeldPicker(monitor)
        val first = app.ui { this }
        app.ui { recreate() }
        app.eventually("recreated activity") { app.ui { this !== first } }
        finishHeldPicker(monitor)
    }

    @Test fun heldResultAfterRendererCrashDoesNotUpload() = picker { monitor ->
        startHeldPicker(monitor)
        val crashed = app.ui { requireNotNull(live).view }
        app.ui { crashed.loadUrl("chrome://crash") }
        app.eventually("crashed page retired") { app.ui { live == null } }
        finishHeldPicker(monitor)
        assertNotSame(crashed, app.ui { requireNotNull(live).view })
    }

    @Test fun secondRequestDoesNotCancelFirst() = picker { monitor ->
        monitor.hold = true
        val firstAnswers = mutableListOf<Array<Uri>?>()
        var secondAnswers = 0
        app.ui {
            val browser = requireNotNull(live)
            assertTrue(browser.interactive)
            val params = fileChooserParams()
            assertTrue(browser.chrome.onShowFileChooser(browser.view, { firstAnswers += it }, params))
            assertFalse(browser.chrome.onShowFileChooser(browser.view, { secondAnswers++ }, params))
        }
        awaitHeldPicker(monitor)
        releasePicker(monitor)
        app.opened()
        app.ui {
            assertEquals(0, secondAnswers)
            val answer = requireNotNull(firstAnswers.single())
            assertEquals(1, answer.size)
            assertEquals(monitor.files.first(), answer.single())
        }
    }

    private fun directPick(answers: MutableList<Array<Uri>?>, params: FileChooserParams = fileChooserParams()) {
        app.eventually("page interactive") { app.ui { live?.interactive == true } }
        app.ui {
            val browser = requireNotNull(live)
            assertTrue(browser.chrome.onShowFileChooser(browser.view, { answers += it }, params))
        }
    }

    @Test fun malformedPickerResultsAnswerNullOnceAndKeepTheNextPick() = picker { monitor ->
        val answers = CopyOnWriteArrayList<Array<Uri>?>()
        val outside = Uri.parse("https://example.test/garcon-picker.txt")
        val malformed = listOf(listOf(outside) to FileChooserParams.MODE_OPEN,
            listOf(monitor.files.first(), outside) to FileChooserParams.MODE_OPEN_MULTIPLE,
            monitor.files.take(2) to FileChooserParams.MODE_OPEN)
        malformed.forEachIndexed { index, (uris, mode) ->
            monitor.outcome = uris
            directPick(answers, fileChooserParams(arrayOf(".pdf", "image/*"), mode))
            app.eventually("null answer $index") { answers.size == index + 1 }
            assertNull(answers.last())
        }
        val filtered = listOf("application/pdf", "image/*")
        assertEquals(listOf(false, true, false).map { multiple ->
            Launched(Intent.ACTION_GET_CONTENT, true, "*/*", filtered, multiple)
        }, monitor.launched.toList())
        monitor.outcome = null
        directPick(answers, fileChooserParams(arrayOf("text/plain")))
        app.eventually("next pick") { answers.size == malformed.size + 1 }
        assertEquals(listOf(monitor.files.first()), answers.last()?.toList())
        assertEquals(Launched(Intent.ACTION_GET_CONTENT, true, "text/plain", null, false), monitor.launched.last())
        assertEquals(4, monitor.opened)
    }

    @Test fun heldResultAfterNavigationAnswersNullOnceAndKeepsNextPick() = picker { monitor ->
        val answers = CopyOnWriteArrayList<Array<Uri>?>()
        monitor.hold = true
        directPick(answers)
        awaitHeldPicker(monitor)
        app.evaluate("location.href='next'")
        app.takeRequest("/mount/next")
        app.eventually("null answer") { answers.size == 1 }
        assertNull(answers.single())
        releasePicker(monitor)
        app.opened()
        app.awaitJs("document.readyState==='complete'")
        app.ui { }
        assertEquals(1, answers.size)
        directPick(answers)
        app.eventually("next pick") { answers.size == 2 }
        assertEquals(listOf(monitor.files.first()), answers.last()?.toList())
        assertEquals(2, monitor.opened)
    }

    private fun recover(missing: Boolean) = picker { monitor ->
        monitor.missing = missing
        monitor.cancel = !missing
        app.tapPage()
        app.eventually("picker returned") {
            monitor.opened == 1 && app.ui { live?.chrome?.picking == false }
        }
        monitor.cancel = false
        monitor.missing = false
        app.tapPage()
        uploaded(1)
    }

    @Test fun cancellationAllowsNextPicker() = recover(false)
    @Test fun noHandlerAllowsNextPicker() = recover(true)

    @Test fun beforeCommitLeavesCallbackToChromium() {
        app.ui {
            val candidate = BrowserSession(this, 100, Deployment.parse(app.base))
            val params = fileChooserParams()
            try {
                assertFalse(candidate.chrome.onShowFileChooser(candidate.view, { fail("unexpected callback") }, params))
            } finally {
                candidate.retire()
            }
        }
    }
}
