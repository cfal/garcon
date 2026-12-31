package com.garconcode.garcon

import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

class BridgeAndAppearanceTest {
    @get:Rule val app = GarconRule()

    @Test fun topFrameShapeAtDocumentStart() {
        app.respond = { app.html("<script>window.keys=Object.keys(window.__GARCON_NATIVE__).sort().join(',')</script>") }
        app.connect()
        app.awaitJs("window.keys === 'appearance,lifecycle,requestServerChooser,version' && typeof window['i'+'pc']==='undefined' && typeof window['__TA'+'URI_INTERNALS__']==='undefined'")
        app.awaitJs("Object.isFrozen(window.__GARCON_NATIVE__) && !('keyboard' in window.__GARCON_NATIVE__)")
    }

    @Test fun bootstrapColorSurvivesFramesAndRecreation() {
        app.respond = {
            app.html("<script>window.__GARCON_NATIVE__.appearance.setBackgroundColor('#141719')</script>" +
                "<iframe srcdoc=\"<script>window.garconAppearance.postMessage('#ff0000');parent.childHost=typeof window.__GARCON_NATIVE__</script>\"></iframe>")
        }
        app.connect()
        repeat(2) { index ->
            if (index != 0) { app.scenario.recreate(); app.opened() }
            app.awaitJs("window.childHost==='undefined'")
            app.eventually("bootstrap theme") {
                app.ui { (window.decorView.background as? ColorDrawable)?.color == Color.rgb(20, 23, 25) }
            }
        }
    }

    @Test fun otherOriginFrameHasNoAppearanceChannel() {
        app.other.dispatcher = object : okhttp3.mockwebserver.Dispatcher() {
            override fun dispatch(request: okhttp3.mockwebserver.RecordedRequest) =
                app.html("<script>parent.postMessage([typeof window.garconAppearance,typeof window.__GARCON_NATIVE__].join(','),'*')</script>")
        }
        app.respond = { app.html("<script>onmessage=e=>window.childHost=e.data</script><iframe src='" + app.outside + "'></iframe>") }
        app.connect()
        app.awaitJs("window.childHost==='undefined,undefined'")
    }
}
