package com.garconcode.garcon.store

import com.garconcode.garcon.policy.Deployment
import java.io.File
import java.io.IOException
import java.nio.charset.CharacterCodingException

class SelectionStore(private val dataDir: File) {
    private val file = File(dataDir, "servers.json")
    private val temporary = File(dataDir, "servers.json.new")

    init {
        check(dataDir.isDirectory || dataDir.mkdirs()) { "Unable to create the app settings directory." }
    }

    var saved = read()
        private set

    private fun read(): SavedSelection = try {
        if (!file.exists()) SavedSelection()
        else SavedSelection.decode(file.readBytes().decodeToString(throwOnInvalidSequence = true))
    } catch (_: CharacterCodingException) {
        throw IllegalArgumentException(SavedSelection.INVALID)
    } catch (_: IOException) {
        error("Unable to read saved server settings.")
    }

    @Synchronized
    fun select(deployment: Deployment, name: String?) = persist(saved.select(deployment, name))

    @Synchronized
    fun edit(originalUrl: String, deployment: Deployment, name: String?) = persist(saved.edit(originalUrl, deployment, name))

    @Synchronized
    fun removeRecent(url: String) = persist(saved.removeRecent(url))

    private fun persist(next: SavedSelection): SavedSelection {
        val bytes = try {
            next.encode().encodeToByteArray(throwOnInvalidSequence = true)
        } catch (_: CharacterCodingException) {
            error("Unable to encode server settings.")
        }
        try {
            temporary.outputStream().use {
                it.write(bytes)
                it.fd.sync()
            }
            check(temporary.renameTo(file)) { "Unable to publish server settings." }
        } catch (_: IOException) {
            error("Unable to save server settings.")
        } finally {
            if (temporary.isFile) temporary.delete()
        }
        saved = next
        return next
    }
}
