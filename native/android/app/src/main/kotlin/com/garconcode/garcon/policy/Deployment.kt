package com.garconcode.garcon.policy

internal fun String.trimInput() = trim { it == '\u0085' || it.isWhitespace() && it !in '\u001c'..'\u001f' }

class Deployment private constructor(val url: CanonicalUrl) {
    val origin = url.origin
    val mount = url.path

    fun allows(target: CanonicalUrl): Boolean = target.origin == origin && target.unescapedPath &&
        (target.path.startsWith(mount) || target.path == mount.dropLast(1))

    companion object {
        private const val INVALID = "Enter a valid HTTP or HTTPS server URL."
        private const val INCOMPLETE = "Enter a complete HTTP or HTTPS server URL."
        private const val EXTRAS = "Use a server URL without credentials, query parameters, or a fragment."
        private const val MOUNT = "Use an unescaped server mount path without repeated slashes."

        fun parse(input: String): Deployment {
            val text = input.trimInput()
            require(text.none { it == '\\' || it == '%' || it.isISOControl() } &&
                text.split('/').none { it == "." || it == ".." }) { INVALID }
            val scheme = text.substringBefore(':', "").lowercase()
            require(scheme.matches(Regex("[a-z][a-z0-9+.-]*"))) { INCOMPLETE }
            require(scheme == "http" || scheme == "https") { "Use an HTTP or HTTPS server URL." }
            require(text.substringAfter(':').startsWith("//")) { INVALID }
            val rest = text.substringAfter("://")
            val authority = rest.substringBefore('/').substringBefore('?').substringBefore('#')
            require(authority.isNotEmpty()) { INCOMPLETE }
            require('@' !in authority && '?' !in rest && '#' !in rest) { EXTRAS }
            val host = CanonicalUrl.normalizeAuthority(scheme, authority)
                ?: throw IllegalArgumentException(if (authority.startsWith('[') || ':' in authority &&
                    (authority.substringAfterLast(':').startsWith('0') ||
                        authority.substringAfterLast(':').toIntOrNull() !in 1..65535)) INCOMPLETE else INVALID)
            val path = rest.drop(authority.length)
            require("//" !in path && path.none { it !in '!'..'~' || it in "\"<>`{}^" }) { MOUNT }
            val canonical = "$scheme://$host" + path + if (path.endsWith('/')) "" else "/"
            return Deployment(requireNotNull(CanonicalUrl.parse(canonical)) { INVALID })
        }
    }
}
