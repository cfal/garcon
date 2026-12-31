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

class FileChooserTest {
    @get:Rule val app = GarconRule()

    private class Monitor(val files: List<Uri>) : Instrumentation.ActivityMonitor() {
        @Volatile var cancel = false
        @Volatile var missing = false
        @Volatile var hold = false
        @Volatile var opened = 0
        override fun onStartActivity(intent: Intent): Instrumentation.ActivityResult? {
            if (intent.action == Intent.ACTION_GET_CONTENT) {
                intent.component = ComponentName("com.garconcode.garcon.test",
                    if (missing) "missing.Picker" else StubPicker::class.java.name)
                intent.putExtra("cancel", cancel)
                intent.putExtra("hold", hold)
                val clip = ClipData.newRawUri("one", files.first())
                if (intent.getBooleanExtra(Intent.EXTRA_ALLOW_MULTIPLE, false)) clip.addItem(ClipData.Item(files.last()))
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
            for (index in 1..2) {
                val values = ContentValues().apply {
                    put(MediaStore.MediaColumns.DISPLAY_NAME, "garcon-picker-$index.txt")
                    put(MediaStore.MediaColumns.MIME_TYPE, "text/plain")
                }
                val uri = requireNotNull(resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values))
                files.add(uri)
                requireNotNull(resolver.openOutputStream(uri)).use { it.write(byteArrayOf(0, 10, -1, index.toByte())) }
            }
            val attribute = if (multiple) "multiple" else ""
            app.respond = {
                app.html("""<input type=file $attribute accept="text/plain" style="position:fixed;inset:0;width:100%;height:100%">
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

    private fun assertNothingUploaded() {
        var request = app.server.takeRequest(100, java.util.concurrent.TimeUnit.MILLISECONDS)
        while (request != null) {
            assertNotEquals("/mount/upload", request.path)
            request = app.server.takeRequest(100, java.util.concurrent.TimeUnit.MILLISECONDS)
        }
        repeat(5) {
            val next = app.server.takeRequest(100, java.util.concurrent.TimeUnit.MILLISECONDS)
            if (next != null) assertNotEquals("/mount/upload", next.path)
        }
    }

    @Test fun heldResultAfterRecreationDoesNotUpload() = picker { monitor ->
        monitor.hold = true
        app.tapPage()
        awaitHeldPicker(monitor)
        val first = app.ui { this }
        app.ui { recreate() }
        app.eventually("recreated activity") { app.ui { this !== first } }
        releasePicker(monitor)
        app.opened()
        app.awaitJs("document.readyState==='complete'")
        app.eventually("picker result") { app.ui { live?.chrome?.picking == false } }
        assertNothingUploaded()
        app.tapPage()
        uploaded(1)
    }

    @Test fun heldResultAfterRendererCrashDoesNotUpload() = picker { monitor ->
        monitor.hold = true
        app.tapPage()
        awaitHeldPicker(monitor)
        val crashed = app.ui { requireNotNull(live).view }
        app.ui { crashed.loadUrl("chrome://crash") }
        app.eventually("crashed page retired") { app.ui { live == null } }
        releasePicker(monitor)
        app.opened()
        assertNotSame(crashed, app.ui { requireNotNull(live).view })
        app.awaitJs("document.readyState==='complete'")
        app.eventually("picker result") { app.ui { live?.chrome?.picking == false } }
        assertNothingUploaded()
        app.tapPage()
        uploaded(1)
    }

    @Test fun secondRequestDoesNotCancelFirst() = picker { monitor ->
        monitor.hold = true
        val firstAnswers = mutableListOf<Array<Uri>?>()
        var secondAnswers = 0
        app.ui {
            val browser = requireNotNull(live)
            assertTrue(browser.interactive)
            val params = object : FileChooserParams() {
                override fun getMode() = MODE_OPEN
                override fun getAcceptTypes() = emptyArray<String>()
                override fun isCaptureEnabled() = false
                override fun getTitle(): CharSequence? = null
                override fun getFilenameHint(): String? = null
                override fun createIntent() = Intent(Intent.ACTION_GET_CONTENT)
            }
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
            val params = object : FileChooserParams() {
                override fun getMode() = MODE_OPEN
                override fun getAcceptTypes() = emptyArray<String>()
                override fun isCaptureEnabled() = false
                override fun getTitle(): CharSequence? = null
                override fun getFilenameHint(): String? = null
                override fun createIntent() = Intent(Intent.ACTION_GET_CONTENT)
            }
            try {
                assertFalse(candidate.chrome.onShowFileChooser(candidate.view, { fail("unexpected callback") }, params))
            } finally {
                candidate.retire()
            }
        }
    }
}
