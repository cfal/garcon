package com.garconcode.garcon.policy

class LaunchGate(private val clock: () -> Long) {
    companion object { const val INTERVAL_MS = 1000L }
    private var last: Long? = null

    fun admit(): Boolean {
        val now = clock()
        last?.let { if (now - it < INTERVAL_MS) return false }
        last = now
        return true
    }
}
