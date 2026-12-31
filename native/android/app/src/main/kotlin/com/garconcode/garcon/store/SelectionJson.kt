package com.garconcode.garcon.store

internal object SelectionJson {
    fun decode(text: String): SavedSelection {
        val reader = Reader(text)
        var last: String? = null
        var mounts: Map<String, String>? = null
        var recents: List<String>? = null
        var names = emptyMap<String, String>()
        reader.members { key ->
            when (key) {
                "last_url" -> last = if (reader.take("null")) null else reader.string()
                "mounts" -> mounts = reader.dictionary()
                "names" -> names = reader.dictionary()
                "recents" -> if (!reader.take("null")) recents = reader.strings()
                else -> error("Unknown field")
            }
        }
        reader.end()
        return SavedSelection(last, requireNotNull(mounts), recents ?: listOfNotNull(last), names)
    }

    private fun quote(text: String) = buildString {
        append('"')
        for (c in text) when {
            c == '"' || c == '\\' -> append('\\').append(c)
            c < ' ' -> append("\\u").append(c.code.toString(16).padStart(4, '0'))
            else -> append(c)
        }
        append('"')
    }

    private fun map(values: Map<String, String>) =
        values.toSortedMap().entries.joinToString(",", "{", "}") { quote(it.key) + ":" + quote(it.value) }

    fun encode(saved: SavedSelection) = listOf(
        "\"last_url\":" + (saved.lastUrl?.let(::quote) ?: "null"),
        "\"mounts\":" + map(saved.mounts),
        "\"recents\":" + saved.recents.joinToString(",", "[", "]", transform = ::quote),
        "\"names\":" + map(saved.names)
    ).joinToString(",", "{", "}")

    private class Reader(val text: String) {
        private var pos = 0

        fun take(token: String): Boolean {
            while (pos < text.length && text[pos] in " \t\r\n") pos++
            if (!text.startsWith(token, pos)) return false
            pos += token.length
            return true
        }

        fun end() {
            require(take("") && pos == text.length)
        }

        fun string(): String {
            require(take("\""))
            val result = StringBuilder()
            while (true) {
                val c = text[pos++]
                require(c >= ' ')
                if (c == '"') break
                if (c != '\\') result.append(c)
                else result.append(when (val escape = text[pos++]) {
                    '"', '/', '\\' -> escape
                    'b' -> '\b'
                    'f' -> '\u000c'
                    'n' -> '\n'
                    'r' -> '\r'
                    't' -> '\t'
                    'u' -> {
                        val digits = text.substring(pos, pos + 4)
                        require(digits.matches(Regex("[a-fA-F0-9]{4}")))
                        pos += 4
                        digits.toInt(16).toChar()
                    }
                    else -> error("Invalid escape")
                })
            }
            val value = result.toString()
            value.encodeToByteArray(throwOnInvalidSequence = true)
            return value
        }

        fun members(read: (String) -> Unit) {
            require(take("{"))
            if (take("}")) return
            val seen = mutableSetOf<String>()
            do {
                val key = string()
                require(seen.add(key) && take(":"))
                read(key)
            } while (take(","))
            require(take("}"))
        }

        fun dictionary(): Map<String, String> {
            val values = mutableMapOf<String, String>()
            members { values[it] = string() }
            return values
        }

        fun strings(): List<String> {
            require(take("["))
            if (take("]")) return emptyList()
            val values = mutableListOf<String>()
            do { values.add(string()) } while (take(","))
            require(take("]"))
            return values
        }
    }
}
