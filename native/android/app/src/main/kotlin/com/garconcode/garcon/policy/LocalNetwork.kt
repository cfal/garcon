package com.garconcode.garcon.policy

object LocalNetwork {
    fun shouldPrompt(url: CanonicalUrl): Boolean {
        val host = url.hostText.trimEnd('.')
        if (host.startsWith('[')) {
            val first = host.drop(1).substringBefore(':').toIntOrNull(16) ?: return false
            return first in 0xfc00..0xfdff || first in 0xfe80..0xfebf
        }
        val ip = CanonicalUrl.ipv4(host) ?: return host != "localhost" && ('.' !in host || host.endsWith(".local"))
        return when (ip[0]) {
            10 -> true
            172 -> ip[1] in 16..31
            192 -> ip[1] == 168
            100 -> ip[1] in 64..127
            169 -> ip[1] == 254
            else -> false
        }
    }
}
