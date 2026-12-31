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

    private fun validate(section: String, row: JSONObject) {
        fun need(vararg keys: String) = require(keys.all(row::has))
        fun array(key: String) = (row.opt(key) as JSONArray).toListCompat()
        for (key in row.keySetCompat()) {
            val value = row.opt(key)
            require(when (key) {
                "only", "recents" -> value is JSONArray && array(key).all { it is String }
                "json" -> value is JSONObject
                "frame" -> value == "main" || value == "subframe"
                "action" -> value is String && Action.entries.any { it.name.lowercase() == value }
                "method", "reason", "id" -> value is String && value.isNotBlank()
                "error" -> value is String && value in errors
                "allow", "prompt", "open", "gesture", "redirect", "fillOrigins", "fillScenes", "evictOldest" -> value is Boolean
                "limitOffset" -> value is Int && value in 0..1
                "atMs" -> value is JSONArray && array(key).all { it is Int && it >= 0 }
                "admit" -> value is JSONArray && array(key).all { it is Boolean }
                "rgb" -> value === JSONObject.NULL || value is JSONArray && value.length() == 3 &&
                    array(key).all { it is Int && it in 0..255 }
                "name", "lastUrl" -> value is String || value === JSONObject.NULL
                "deployment" -> value is String || section == "navigation" && value === JSONObject.NULL
                else -> value is String
            }) { "Invalid $key" }
        }
        require(row.has("only") == row.has("reason"))
        when (section) {
            "deployment", "serverName" -> {
                need("input")
                val deployment = section == "deployment"
                require(row.has("error") != row.has(if (deployment) "url" else "name"))
                if (row.has("error")) require(if (deployment)
                    row.opt("error") in listOf("invalid", "incomplete", "scheme", "extras", "mount")
                    else row.opt("error") == "name")
            }
            "allows" -> need("deployment", "url", "allow")
            "navigation" -> need("deployment", "url", "action")
            "external" -> need("deployment", "source", "target", "open")
            "localNetwork" -> need("url", "prompt")
            "launchGate" -> {
                need("atMs", "admit")
                require(array("atMs").isNotEmpty() && array("atMs").size == array("admit").size)
            }
            "backgroundColor" -> need("input", "rgb")
            "savedSelection" -> {
                require(row.has("json") != row.has("raw"))
                val scene = row.has("restoreUrl") || row.has("fillScenes") || row.has("evictOldest")
                if (scene) {
                    require(row.has("only") && "kotlin" !in array("only"))
                    require(row.getJSONObject("json").opt("scenes") is JSONArray)
                    require(!row.has("select") && !row.has("fillOrigins") && !row.has("error"))
                    require(row.has("restoreUrl") != row.has("evictOldest"))
                    require(row.has("fillScenes") == row.has("evictOldest"))
                }
                if (row.has("fillOrigins")) need("json", "select")
                if (row.has("error")) {
                    require(row.opt("error") in listOf("settings", "origins", "conflict"))
                    if (row.opt("error") != "settings") need("select")
                }
                if (scene || row.has("error")) require(!row.has("lastUrl") && !row.has("recents"))
                else need("lastUrl", "recents")
            }
        }
    }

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
                    validate(section, row)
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
                val action = NavigationPolicy.decide(if (row.isNull("deployment")) null else deployment(),
                    NavigationTarget.parse(row.string("url")), row.opt("frame") != "subframe",
                    row.opt("method") as? String ?: "GET", row.opt("redirect") == true, row.opt("gesture") != false)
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

    private fun rejects(section: String, mutate: (JSONObject) -> Unit) {
        val root = vectors()
        mutate(root.getJSONArray(section).getJSONObject(0))
        val failure = assertThrows(AssertionError::class.java) { verify(root) }
        assertTrue(failure.message.orEmpty().contains("$section/"))
    }

    @Test fun rejectsWrongExpectations() {
        rejects("deployment") { it.put("url", "https://wrong.test/") }
        rejects("allows") { it.put("allow", !it.getBoolean("allow")) }
        rejects("navigation") { it.put("action", if (it.opt("action") == "deny") "allow" else "deny") }
        rejects("external") { it.put("open", !it.getBoolean("open")) }
        rejects("localNetwork") { it.put("prompt", !it.getBoolean("prompt")) }
        rejects("launchGate") { it.getJSONArray("admit").put(0, false) }
        rejects("serverName") { it.put("name", "Wrong") }
        rejects("backgroundColor") { it.put("rgb", JSONArray("[1,2,3]")) }
        rejects("savedSelection") { it.put("lastUrl", "https://wrong.test/") }
    }

    @Test fun rejectsMalformedVectors() {
        for ((key, value) in listOf("frame" to "bad", "redirect" to "true", "gesture" to "no", "method" to JSONObject.NULL)) {
            rejects("navigation") { it.put(key, value) }
        }
        rejects("savedSelection") { it.put("restoreUrl", "unused") }
        rejects("deployment") { it.put("error", "invalid") }
        rejects("navigation") {
            it.put("only", JSONArray().put("swift")).put("reason", "other platform").put("action", "bogus")
        }
        rejects("backgroundColor") { it.remove("rgb") }
        rejects("navigation") { it.put("only", JSONArray().put("swift")).remove("reason") }
        val limits = vectors()
        limits.getJSONObject("limits").put("scenes", "32")
        assertThrows(AssertionError::class.java) { verify(limits) }
        val duplicate = vectors()
        val cases = duplicate.getJSONArray("navigation")
        cases.put(cases.getJSONObject(0))
        assertThrows(AssertionError::class.java) { verify(duplicate) }
    }
}
