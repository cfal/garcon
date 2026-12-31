package com.garconcode.garcon.policy

class CanonicalUrl private constructor(
    val text: String,
    val scheme: String,
    val hostText: String,
    val port: Int?,
    val path: String,
    val query: String?,
    val fragment: String?
) : NavigationTarget {
    val unescapedPath = '%' !in path && "//" !in path
    val origin = scheme + "://" + hostText + (port?.let { ":$it" } ?: "")

    override fun toString() = text
    override fun equals(other: Any?) = other is CanonicalUrl && text == other.text
    override fun hashCode() = text.hashCode()

    companion object {
        const val MAX_BYTES = 8192
        private val dns = Regex("[a-z0-9._-]+")
        private val decimal = Regex("[0-9]+")
        private val hex = Regex("[0-9a-f]{1,4}")

        internal fun ipv4(value: String): List<Int>? {
            val parts = value.split('.')
            if (parts.size != 4) return null
            return parts.map {
                if (it.length !in 1..3 || !decimal.matches(it) || it.length > 1 && it[0] == '0') return null
                it.toInt().takeIf { n -> n <= 255 } ?: return null
            }
        }

        private fun ipv6(input: String): String? {
            var text = input
            if ('.' in text) {
                if (':' !in text) return null
                val bytes = ipv4(text.substringAfterLast(':')) ?: return null
                text = text.substringBeforeLast(':') + ":" + bytes.chunked(2).joinToString(":") {
                    (it[0] * 256 + it[1]).toString(16)
                }
            }
            val halves = text.split("::")
            if (halves.size > 2) return null
            val sides = halves.map { side ->
                if (side.isEmpty()) emptyList() else side.split(':').map {
                    if (!hex.matches(it)) return null
                    it.toInt(16).toString(16)
                }
            }
            val gap = 8 - sides.sumOf { it.size }
            if (if (sides.size == 1) gap != 0 else gap < 1) return null
            val words = sides.first() + List(gap) { "0" } + sides.getOrNull(1).orEmpty()
            var best = -1
            var longest = 1
            var run = 0
            for ((index, word) in words.withIndex()) {
                run = if (word == "0") run + 1 else 0
                if (run > longest) {
                    longest = run
                    best = index + 1 - run
                }
            }
            if (best < 0) return words.joinToString(":")
            return words.take(best).joinToString(":") + "::" + words.drop(best + longest).joinToString(":")
        }

        private fun canonicalHost(host: String): String? {
            if (host.startsWith('[') && host.endsWith(']')) {
                return ipv6(host.drop(1).dropLast(1))?.let { "[$it]" }
            }
            if (!dns.matches(host)) return null
            val last = host.trimEnd('.').substringAfterLast('.')
            if (last.isEmpty()) return null
            if (decimal.matches(last) || last.startsWith("0x")) return ipv4(host)?.joinToString(".")
            return host
        }

        internal fun normalizeAuthority(scheme: String, authority: String): String? {
            val end = if (authority.startsWith('[')) authority.indexOf(']') + 1
                else authority.substringBefore(':').length
            val raw = authority.take(end)
            if (raw.any { it.code > 127 }) return null
            val host = canonicalHost(raw.lowercase()) ?: return null
            val suffix = authority.drop(end)
            if (suffix.isEmpty()) return host
            val digits = suffix.drop(1)
            if (!suffix.startsWith(':') || digits.length !in 1..5 || digits.first() !in '1'..'9' || !decimal.matches(digits)) return null
            val port = digits.toInt()
            if (port > 65535) return null
            return if (port == (if (scheme == "https") 443 else 80)) host else "$host:$port"
        }

        fun parse(text: String): CanonicalUrl? {
            if (text.length !in 1..MAX_BYTES || text.any { it !in '!'..'~' || it in "\\\"<>" }) return null
            val scheme = text.substringBefore("://")
            if (scheme != "http" && scheme != "https") return null
            val rest = text.substringAfter("://", "")
            val end = rest.indexOfAny(charArrayOf('/', '?', '#'))
            if (end < 1 || rest[end] != '/') return null
            val authority = rest.take(end)
            if (normalizeAuthority(scheme, authority) != authority) return null
            val port = authority.substringAfterLast(':', "").toIntOrNull()
            val host = if (port == null) authority else authority.substringBeforeLast(':')
            val route = rest.drop(end)
            val beforeHash = route.substringBefore('#')
            val path = beforeHash.substringBefore('?')
            if (path.any { it in "`{}^" }) return null
            for (segment in path.split('/')) {
                val decoded = segment.replace("%2e", ".", ignoreCase = true)
                if (decoded == "." || decoded == "..") return null
            }
            val query = if ('?' in beforeHash) beforeHash.substringAfter('?') else null
            if (query?.contains('\'') == true) return null
            val fragment = if ('#' in route) route.substringAfter('#') else null
            if (fragment?.contains('`') == true) return null
            return CanonicalUrl(text, scheme, host, port, path, query, fragment)
        }
    }
}
