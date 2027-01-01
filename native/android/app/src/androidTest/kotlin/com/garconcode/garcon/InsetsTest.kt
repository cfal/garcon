package com.garconcode.garcon

import android.view.ViewGroup
import androidx.core.graphics.Insets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

class InsetsTest {
    @get:Rule val app = GarconRule()

    @Test fun imeAndCutoutAreAppliedOnce() {
        app.ui {
            val frame = findViewById<ViewGroup>(android.R.id.content).getChildAt(0)
            val ime = WindowInsetsCompat.Type.ime()
            val cutout = WindowInsetsCompat.Type.displayCutout()
            val insets = WindowInsetsCompat.Builder().setInsets(ime, Insets.of(0, 0, 0, 500))
                .setInsets(cutout, Insets.of(40, 20, 0, 0)).build()
            val remaining = ViewCompat.dispatchApplyWindowInsets(frame, insets)
            assertEquals(40, frame.paddingLeft)
            assertEquals(500, frame.paddingBottom)
            assertEquals(Insets.NONE, remaining.getInsets(ime or cutout))
        }
    }
}
