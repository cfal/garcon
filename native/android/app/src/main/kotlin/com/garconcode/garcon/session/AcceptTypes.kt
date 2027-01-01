package com.garconcode.garcon.session

data class AcceptTypes(val type: String, val extra: List<String>) {
    companion object {
        fun parse(entries: Array<out String>, lookup: (String) -> String?): AcceptTypes {
            val any = AcceptTypes("*/*", emptyList())
            val types = linkedSetOf<String>()
            for (raw in entries.flatMap { it.split(',') }) {
                val entry = raw.trim()
                when {
                    entry.isEmpty() -> continue
                    entry.startsWith('.') -> types.add(lookup(entry.drop(1).lowercase()) ?: return any)
                    '/' in entry && entry != any.type -> types.add(entry)
                    else -> return any
                }
            }
            return types.singleOrNull()?.let { AcceptTypes(it, emptyList()) } ?: AcceptTypes(any.type, types.toList())
        }
    }
}
