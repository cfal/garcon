package com.garconcode.garcon

import com.garconcode.garcon.policy.*
import com.garconcode.garcon.store.SavedSelection
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class PolicyVectorTest {
    private val sections = mapOf(
        "deployment" to "input url error",
        "allows" to "deployment url allow",
        "navigation" to "deployment url frame redirect method gesture action",
        "external" to "deployment source target limitOffset open",
        "localNetwork" to "url prompt",
        "launchGate" to "atMs admit",
        "serverName" to "input name error",
        "backgroundColor" to "input rgb",
        "savedSelection" to "json raw lastUrl recents error restoreUrl fillScenes evictOldest fillOrigins select"
    )

    private val errors = mapOf(
        "invalid" to "Enter a valid HTTP or HTTPS server URL.",
        "incomplete" to "Enter a complete HTTP or HTTPS server URL.",
        "scheme" to "Use an HTTP or HTTPS server URL.",
        "extras" to "Use a server URL without credentials, query parameters, or a fragment.",
        "mount" to "Use an unescaped server mount path without repeated slashes.",
        "name" to "Use a server name of at most 120 characters without control characters.",
        "settings" to "Saved server settings are invalid.",
        "origins" to "The server-origin limit has been reached. Clear the app's data before adding another origin.",
        "conflict" to "This origin was used with another mount: https://example.test/. Use that base URL or a different hostname to keep credentials and drafts separate."
    )

    private fun vectors() = JSONObject(requireNotNull(javaClass.getResourceAsStream("/policy-vectors.json"))
        .bufferedReader().use { it.readText() })

    private fun JSONObject.string(key: String) = get(key) as String

    private fun JSONObject.keySetCompat(): Set<String> = keys().asSequence().toSet()

    private fun JSONArray.toListCompat(): List<Any?> = List(length()) { get(it) }

    @Test fun sharedContract() = verify(vectors(), true)

    private fun verify(root: JSONObject, report: Boolean = false) {
        assertEquals(1, root.get("schema"))
        assertEquals(sections.keys + setOf("schema", "limits"), root.keySetCompat())
        val limits = root.getJSONObject("limits")
        assertEquals(setOf("origins", "scenes", "nameCharacters", "externalUrlBytes", "launchGateMs",
            "pointerRects", "suppressMenuMs"), limits.keySetCompat())
        assertTrue(limits.keySetCompat().all { limits.opt(it) is Int })
        assertEquals(SavedSelection.MAX_ORIGINS, limits.get("origins"))
        assertEquals(SavedSelection.MAX_NAME, limits.get("nameCharacters"))
        assertEquals(CanonicalUrl.MAX_BYTES, limits.get("externalUrlBytes"))
        assertEquals(LaunchGate.INTERVAL_MS.toInt(), limits.get("launchGateMs"))
        val failures = mutableListOf<String>()
        for ((section, fields) in sections) {
            val keys = fields.split(" ") + listOf("id", "only", "reason")
            val cases = root.getJSONArray(section)
            val ids = mutableSetOf<String>()
            var count = 0
            for (index in 0 until cases.length()) {
                val row = cases.getJSONObject(index)
                val id = row.opt("id") as? String ?: ""
                runCatching {
                    require(id.isNotBlank() && ids.add(id)) { "Invalid or duplicate id" }
                    require(keys.containsAll(row.keySetCompat())) { "Unexpected fields: " + (row.keySetCompat() - keys.toSet()) }
                    if (row.has("only")) {
                        val only = row.getJSONArray("only").toListCompat()
                        require(only.isNotEmpty() && only.all { it in listOf("rust", "swift", "kotlin") })
                        require(only.distinct().size == only.size)
                        if ("kotlin" !in only) return@runCatching
                    }
                    count++
                    if (row.has("error")) {
                        val failure = assertThrows(IllegalArgumentException::class.java) { runCase(section, row) }
                        assertEquals(errors.getValue(row.string("error")), failure.message)
                    } else runCase(section, row)
                }.onFailure { failures.add("$section/$id: $it") }
            }
            if (report) println("$section: $count")
            if (count == 0) failures.add("$section ran no cases")
        }
        assertTrue(failures.joinToString("\n"), failures.isEmpty())
    }

    private fun runCase(section: String, row: JSONObject) {
        fun url(key: String) = CanonicalUrl.parse(row.string(key))
        fun deployment() = Deployment.parse(row.string("deployment"))
        when (section) {
            "deployment" -> {
                val actual = Deployment.parse(row.string("input")).url.text
                assertEquals(row.string("url"), actual)
            }
            "allows" -> assertEquals(row.get("allow"), url("url")?.let(deployment()::allows) == true)
            "navigation" -> {
                val frame = row.opt("frame")
                require(frame == null || frame == "main" || frame == "subframe")
                val method = row.opt("method")
                require(method == null || method is String)
                val gesture = row.opt("gesture")
                require(gesture == null || gesture is Boolean)
                val redirect = row.opt("redirect")
                require(redirect == null || redirect is Boolean)
                val action = NavigationPolicy.decide(if (row.isNull("deployment")) null else deployment(),
                    NavigationTarget.parse(row.string("url")), frame != "subframe",
                    method as? String ?: "GET", redirect == true, gesture != false)
                assertEquals(row.string("action"), action.name.lowercase())
            }
            "external" -> {
                val raw = row.string("target")
                val target = CanonicalUrl.parse(if (row.has("limitOffset"))
                    raw.padEnd(CanonicalUrl.MAX_BYTES + row.getInt("limitOffset"), 'x') else raw)
                val source = url("source")
                assertEquals(row.get("open"), source != null && target != null &&
                    ExternalLinkPolicy.allows(deployment(), source, target))
            }
            "localNetwork" -> assertEquals(row.get("prompt"), LocalNetwork.shouldPrompt(requireNotNull(url("url"))))
            "launchGate" -> {
                var now = 0L
                val gate = LaunchGate { now }
                val times = row.getJSONArray("atMs")
                assertEquals(row.getJSONArray("admit").toListCompat(), List(times.length()) {
                    now = times.getLong(it)
                    gate.admit()
                })
            }
            "serverName" -> {
                val actual = SavedSelection.serverName(row.string("input"))
                assertEquals(row.get("name"), actual ?: JSONObject.NULL)
            }
            "backgroundColor" -> assertEquals(row.optJSONArray("rgb")?.toListCompat(),
                NavigationPolicy.parseBackgroundColor(row.string("input")))
            "savedSelection" -> {
                val raw = if (row.has("raw")) row.string("raw") else JSONObject(row.getJSONObject("json").toString()).apply {
                    if (row.opt("fillOrigins") == true) repeat(SavedSelection.MAX_ORIGINS) {
                        getJSONObject("mounts").put("https://s$it.test", "/")
                    }
                }.toString()
                var saved = SavedSelection.decode(raw)
                if (row.has("select")) saved = saved.select(Deployment.parse(row.string("select")), null)
                assertEquals(row.get("lastUrl"), saved.lastUrl ?: JSONObject.NULL)
                assertEquals(row.getJSONArray("recents").toListCompat(), saved.recents)
            }
            else -> error("Unknown section")
        }
    }

}
