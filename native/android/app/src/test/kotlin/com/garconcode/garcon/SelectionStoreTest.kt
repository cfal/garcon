package com.garconcode.garcon

import com.garconcode.garcon.policy.Deployment
import com.garconcode.garcon.store.SavedSelection
import com.garconcode.garcon.store.SelectionStore
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File

class SelectionStoreTest {
    @get:Rule val folder = TemporaryFolder()
    private val a = Deployment.parse("https://a.test/m/")
    private val b = Deployment.parse("http://b.test/")
    private val c = Deployment.parse("https://c.test/")

    @Test fun atomicRoundTripAndRemovalKeepMountHistory() {
        val store = SelectionStore(folder.root)
        store.select(a, " A \"quoted\" \\ name ")
        store.select(b, "B")
        store.select(b, " ")
        val loaded = SelectionStore(folder.root)
        assertEquals(store.saved, loaded.saved)
        assertEquals(listOf(b.url.text, a.url.text), loaded.saved.recents)
        assertEquals(mapOf(a.url.text to "A \"quoted\" \\ name"), loaded.saved.names)
        loaded.removeRecent(b.url.text)
        assertEquals(a.url.text, loaded.saved.lastUrl)
        loaded.removeRecent(a.url.text)
        assertNull(loaded.saved.lastUrl)
        assertThrows(IllegalArgumentException::class.java) {
            SelectionStore(folder.root).select(Deployment.parse("https://a.test/other/"), null)
        }
        assertFalse(File(folder.root, "servers.json.new").exists())
        assertFalse(File(folder.root, "servers.json").readText().contains("scenes"))
    }

    @Test fun editingPreservesPositionAndRejectsDuplicateAddresses() {
        val store = SelectionStore(folder.root)
        store.select(a, "A")
        store.select(b, "B")
        val before = store.saved
        assertThrows(IllegalArgumentException::class.java) { store.edit(a.url.text, b, "Duplicate") }
        assertEquals(before, store.saved)
        assertThrows(IllegalArgumentException::class.java) { store.edit(a.url.text, Deployment.parse("https://a.test/other/"), null) }
        assertEquals(before, store.saved)
        store.edit(a.url.text, c, "Edited")
        assertEquals(listOf(b.url.text, c.url.text), store.saved.recents)
        assertEquals("Edited", store.saved.names[c.url.text])
        assertFalse(store.saved.names.containsKey(a.url.text))
        store.edit(b.url.text, a, null)
        assertEquals(listOf(a.url.text, c.url.text), store.saved.recents)
        assertEquals(a.url.text, store.saved.lastUrl)
        assertFalse(store.saved.names.containsKey(b.url.text))
        assertThrows(IllegalArgumentException::class.java) { store.edit("https://missing.test/", c, null) }
    }

    @Test fun blankEditDropsPreviousNameAndOriginLimitIsEnforced() {
        val store = SelectionStore(folder.root)
        store.select(a, "Old")
        store.select(b, "B")
        store.removeRecent(b.url.text)
        store.edit(a.url.text, b, "")
        assertFalse(store.saved.names.containsKey(b.url.text))
        val mounts = (0 until SavedSelection.MAX_ORIGINS).associate { "https://$it.test/" to "/" }
        val full = SavedSelection(mounts = mounts, recents = listOf(a.url.text))
        assertThrows(IllegalArgumentException::class.java) {
            full.edit(a.url.text, Deployment.parse("https://new.test/"), null)
        }
    }

    @Test fun corruptionIsNeverOverwritten() {
        val file = File(folder.root, "servers.json")
        val bad = listOf("{}", """{"mounts":{},"scenes":[]}""", """{"mounts":{},"names":null}""",
            """{"mounts":{},"last_url":42}""", """{"mounts":{"x":true}}""", """{"mounts":{},"recents":[null]}""",
            """{"mounts":{},"mounts":{}}""", """{"mounts":{},"last_url":"\ud800"}""",
            """{"mounts":{},"names":{"x":5}}""", """{"mounts":{},}""", """{"mounts":{}}null""")
        for (bytes in bad.map { it.toByteArray() } + listOf(byteArrayOf(-1))) {
            file.writeBytes(bytes)
            val error = assertThrows(IllegalArgumentException::class.java) { SelectionStore(folder.root) }
            assertEquals("Saved server settings are invalid.", error.message)
            assertArrayEquals(bytes, file.readBytes())
        }
    }

    @Test fun failedWritesNeverPublishInMemory() {
        val store = SelectionStore(folder.root)
        val before = store.select(a, null)
        folder.newFolder("servers.json.new")
        val error = assertThrows(IllegalStateException::class.java) { store.select(b, null) }
        assertEquals("Unable to save server settings.", error.message)
        assertEquals(before, store.saved)
        assertEquals(before, SelectionStore(folder.root).saved)
    }

    @Test fun namesCountScalarsAndRejectControls() {
        val name = "\uD800\uDC00".repeat(SavedSelection.MAX_NAME)
        assertEquals(name, SavedSelection.serverName(name))
        for (invalid in listOf(name + "x", "\u001cx", "x\u007f")) {
            assertThrows(IllegalArgumentException::class.java) { SavedSelection.serverName(invalid) }
        }
        val escaped = SavedSelection.decode("""{"mounts":{},"last_url":"a\u002fb\nc"}""")
        assertEquals("a/b\nc", escaped.lastUrl)
        assertEquals(escaped, SavedSelection.decode(escaped.encode()))
    }
}
