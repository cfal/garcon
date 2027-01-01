package com.garconcode.garcon

import android.app.Activity
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.Build
import android.os.Bundle

class StubPicker : Activity() {
    private var releaseReceiver: BroadcastReceiver? = null

    @Suppress("DEPRECATION")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (intent.getBooleanExtra("hold", false)) {
            val receiver = object : BroadcastReceiver() {
                override fun onReceive(context: Context?, intent: Intent?) {
                    finishWithResult()
                    finish()
                }
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                registerReceiver(receiver, IntentFilter("com.garconcode.garcon.test.RELEASE_PICKER"),
                    Context.RECEIVER_EXPORTED)
            } else {
                registerReceiver(receiver, IntentFilter("com.garconcode.garcon.test.RELEASE_PICKER"))
            }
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
