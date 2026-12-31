package com.garconcode.garcon

import android.app.Activity
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.Bundle
import androidx.core.content.ContextCompat

class StubPicker : Activity() {
    private var releaseReceiver: BroadcastReceiver? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (intent.getBooleanExtra("hold", false)) {
            val receiver = object : BroadcastReceiver() {
                override fun onReceive(context: Context?, intent: Intent?) {
                    finishWithResult()
                    finish()
                }
            }
            ContextCompat.registerReceiver(this, receiver, IntentFilter("com.garconcode.garcon.test.RELEASE_PICKER"),
                ContextCompat.RECEIVER_EXPORTED)
            releaseReceiver = receiver
            return
        }
        finishWithResult()
        finish()
    }

    override fun onDestroy() {
        val receiver = releaseReceiver
        if (receiver != null) {
            releaseReceiver = null
            unregisterReceiver(receiver)
        }
        super.onDestroy()
    }

    private fun finishWithResult() {
        val items = intent.clipData
        if (items != null && !intent.getBooleanExtra("cancel", false)) {
            val result = Intent()
            if (items.itemCount > 1) result.clipData = items else result.data = items.getItemAt(0).uri
            result.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            setResult(RESULT_OK, result)
        }
    }
}
