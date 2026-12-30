package com.garconcode.garcon

import java.util.concurrent.atomic.AtomicLong

object GarconAndroidBridge {
    const val ALLOW_LOCAL = 1
    const val ALLOW_REMOTE = 2
    const val DENY = 0
    const val LOCAL = "http://tauri.localhost/"
    private val serial = AtomicLong()
    fun nextEpoch() = serial.incrementAndGet()

    private external fun attach(activity: MainActivity, epoch: Long, missing: Boolean): String?
    private external fun route(epoch: Long, op: String, url: String, current: String?, x: Long, y: Long, z: Long): Int

    fun onWebViewAttached(activity: MainActivity, epoch: Long, missing: Boolean) = attach(activity, epoch, missing)
    fun disable(activity: MainActivity, epoch: Long) {
        attach(activity, epoch, false)
        rendererGone(epoch)
    }

    fun onWebViewDestroyed(epoch: Long) = route(epoch, "destroy", LOCAL, null, 0, 0, 0)
    fun rendererGone(epoch: Long) = route(epoch, "gone", LOCAL, null, 0, 0, 0)
    fun decideMainFrameRequest(epoch: Long, url: String) = route(epoch, "main", url, null, 0, 0, 0)
    fun decideSubresourceRequest(epoch: Long, url: String) = route(epoch, "resource", url, null, 0, 0, 0)
    fun canGoBackInDeployment(epoch: Long, url: String) = route(epoch, "back", url, null, 0, 0, 0) == 1
    fun isTrustedAppearanceSource(epoch: Long, origin: String, url: String) = route(epoch, "appearance", url, origin, 0, 0, 0) == 1
    fun handleNavigation(epoch: Long, url: String, current: String?, main: Boolean, redirect: Boolean, gesture: Boolean) =
        route(epoch, "navigate", url, current, main.flag(), redirect.flag(), gesture.flag()) == 1
    private fun Boolean.flag() = if (this) 1L else 0L
    fun onPageStarted(epoch: Long, seq: Long, url: String) = route(epoch, "started", url, null, seq, 0, 0)
    fun onPageCommitted(epoch: Long, seq: Long, url: String, current: String?) = route(epoch, "commit", url, current, seq, 0, 0)
    fun idle(epoch: Long, seq: Long, current: String) = route(epoch, "idle", current, null, seq, 0, 0) == 1
    fun syncPermission(epoch: Long, missing: Boolean) = route(epoch, "syncPermission", LOCAL, null, missing.flag(), 0, 0)
    fun history(epoch: Long, url: String) = route(epoch, "history", url, null, 0, 0, 0)
    fun failure(epoch: Long, kind: String, url: String, status: Int = 0) = route(epoch, kind, url, null, status.toLong(), 0, 0) == 1
    fun permission(epoch: Long, url: String, id: Long, generation: Long, missing: Boolean) =
        route(epoch, "permission", url, null, id, generation, missing.flag())
    fun confirmExternalOpen(epoch: Long, url: String, id: Long, generation: Long, document: Long) =
        route(epoch, "confirm", url, null, id, generation, document) == 1
}
