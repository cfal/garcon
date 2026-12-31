package com.garconcode.garcon.session

import android.app.Activity
import android.content.Intent
import android.graphics.Bitmap
import android.net.Uri
import android.webkit.*
import androidx.activity.result.ActivityResult

internal class GarconWebChromeClient(private val session: BrowserSession) : WebChromeClient() {
    private val poster by lazy { Bitmap.createBitmap(1, 1, Bitmap.Config.ARGB_8888) }
    private var pending: Pick? = null

    val picking get() = pending != null

    private class Pick(val document: Long, val multiple: Boolean, val callback: ValueCallback<Array<Uri>>)

    fun onPickResult(result: ActivityResult) {
        val pick = pending ?: return
        val uris = runCatching {
            val data = result.data
            if (result.resultCode != Activity.RESULT_OK || !session.current ||
                pick.document != session.client.document || !session.client.committed) return@runCatching null
            val clip = data?.clipData
            val items = if (clip != null) List(clip.itemCount) { clip.getItemAt(it).uri }
                else listOfNotNull(data?.data)
            items.takeIf { it.isNotEmpty() && (pick.multiple || it.size == 1) &&
                it.all { uri -> uri?.scheme == "content" } }?.filterNotNull()?.toTypedArray()
        }.getOrNull()
        finish(pick, uris)
    }

    override fun getDefaultVideoPoster() = poster

    override fun onPermissionRequest(request: PermissionRequest) = request.deny()

    override fun onGeolocationPermissionsShowPrompt(origin: String, callback: GeolocationPermissions.Callback) =
        callback.invoke(origin, false, false)

    private fun finish(pick: Pick, result: Array<Uri>?) {
        if (pending !== pick) return
        pending = null
        pick.callback.onReceiveValue(result)
    }

    fun cancel() {
        pending?.let { finish(it, null) }
    }

    override fun onShowFileChooser(view: WebView, callback: ValueCallback<Array<Uri>>, params: FileChooserParams): Boolean {
        if (view !== session.view || pending != null || !session.interactive) return false
        val pick = Pick(session.client.document, params.mode == FileChooserParams.MODE_OPEN_MULTIPLE, callback)
        pending = pick
        try {
            val types = AcceptTypes.parse(params.acceptTypes.orEmpty(), MimeTypeMap.getSingleton()::getMimeTypeFromExtension)
            val intent = Intent(Intent.ACTION_GET_CONTENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = types.type
                if (types.extra.isNotEmpty()) putExtra(Intent.EXTRA_MIME_TYPES, types.extra.toTypedArray())
                putExtra(Intent.EXTRA_ALLOW_MULTIPLE, pick.multiple)
            }
            session.host.pick(intent)
        } catch (_: RuntimeException) {
            finish(pick, null)
        }
        return true
    }
}
