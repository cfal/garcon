package com.garconcode.garcon

import android.net.Uri
import android.webkit.GeolocationPermissions
import android.webkit.PermissionRequest
import androidx.webkit.ServiceWorkerControllerCompat
import com.garconcode.garcon.policy.Deployment
import com.garconcode.garcon.session.BrowserSession
import okhttp3.mockwebserver.MockResponse
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import java.util.Collections

class DenialTest {
    @get:Rule val app = GarconRule()

    @Test fun viewAndWorkerKeepFileAndContentAccessOff() {
        app.connect()
        val worker = ServiceWorkerControllerCompat.getInstance().serviceWorkerWebSettings
        assertFalse(worker.allowFileAccess)
        assertFalse(worker.allowContentAccess)
        assertTrue(worker.blockNetworkLoads)
        app.ui {
            val view = requireNotNull(live).view.settings
            assertFalse(view.allowFileAccess)
            assertFalse(view.allowContentAccess)
            assertFalse(view.javaScriptCanOpenWindowsAutomatically)
        }
    }

    @Test fun serviceWorkerCanNeitherRegisterNorFetch() {
        val requested = Collections.synchronizedSet(mutableSetOf<String>())
        app.respond = { request ->
            requested += request.path
            when (request.path) {
                "/mount/" -> app.html("""<script>
                    (async () => {
                      let outcome;
                      try { await navigator.serviceWorker.register('worker.js'); outcome = 'registered'; }
                      catch (error) { outcome = 'refused:' + error.name; }
                      const registrations = (await navigator.serviceWorker.getRegistrations()).length;
                      window.worker = outcome + ':' + registrations;
                    })();
                    </script>""")
                "/mount/worker.js" -> MockResponse().setHeader("Content-Type", "text/javascript")
                    .setBody("self.addEventListener('install', (event) => event.waitUntil(fetch('worker-marker')));")
                else -> app.html("ready")
            }
        }
        app.connectReady()
        app.awaitJs("typeof window.worker === 'string'")
        val outcome = app.evaluate("window.worker")
        assertTrue(outcome, app.evaluate("window.worker.startsWith('refused') && window.worker.endsWith(':0')") == "true")
        assertFalse(requested.contains("/mount/worker.js"))
        assertTrue(requested.none { it.contains("worker-marker") })
    }

    @Test fun permissionCallbackDeniesEveryResource() {
        app.ui {
            val candidate = BrowserSession(this, 100, Deployment.parse(app.base))
            var grants = mutableListOf<Array<String>>()
            var denials = 0
            candidate.chrome.onPermissionRequest(object : PermissionRequest() {
                override fun getOrigin() = Uri.parse(app.base)
                override fun getResources() = arrayOf(PermissionRequest.RESOURCE_VIDEO_CAPTURE,
                    PermissionRequest.RESOURCE_AUDIO_CAPTURE)
                override fun grant(resources: Array<String>) { grants += resources }
                override fun deny() { denials++ }
            })
            assertEquals(emptyList<Array<String>>(), grants)
            assertEquals(1, denials)
            candidate.retire()
        }
    }

    @Test fun geolocationCallbackDeniesAndRetainsNothing() {
        app.ui {
            val candidate = BrowserSession(this, 100, Deployment.parse(app.base))
            val answers = mutableListOf<List<Any>>()
            candidate.chrome.onGeolocationPermissionsShowPrompt("https://a.test/") { origin, allow, retain ->
                answers += listOf<Any>(origin, allow, retain)
            }
            assertEquals(listOf(listOf<Any>("https://a.test/", false, false)), answers)
            candidate.retire()
        }
    }

    @Test fun pageCannotUseCameraMicrophoneOrLocation() {
        app.connectReady()
        app.evaluate("""(async () => {
          const media = async (constraints) => {
            try {
              const stream = await navigator.mediaDevices.getUserMedia(constraints);
              stream.getTracks().forEach((track) => track.stop());
              return 'granted';
            } catch (error) { return error.name; }
          };
          const location = await new Promise((resolve) => navigator.geolocation.getCurrentPosition(
            () => resolve('granted'), (error) => resolve('code:' + error.code)));
          window.denied = [await media({ video: true }), await media({ audio: true }), location];
        })(); 0""")
        app.awaitJs("Array.isArray(window.denied) && window.denied.length === 3")
        val outcome = app.evaluate("window.denied.join(',')")
        assertTrue(outcome, app.evaluate("window.denied.every((result) => result !== 'granted')") == "true")
        assertEquals(app.evaluate("window.denied[1]"), "\"NotAllowedError\"")
        assertEquals(app.evaluate("window.denied[2]"), "\"code:1\"")
    }
}
