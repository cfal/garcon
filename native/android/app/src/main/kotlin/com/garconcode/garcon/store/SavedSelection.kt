package com.garconcode.garcon.store

import com.garconcode.garcon.policy.Deployment
import com.garconcode.garcon.policy.trimInput

data class SavedSelection(
    val lastUrl: String? = null,
    val mounts: Map<String, String> = emptyMap(),
    val recents: List<String> = emptyList(),
    val names: Map<String, String> = emptyMap()
) {
    companion object {
        const val MAX_ORIGINS = 32
        const val MAX_NAME = 120
        const val INVALID = "Saved server settings are invalid."

        fun serverName(input: String?): String? {
            val name = input?.trimInput()?.takeIf { it.isNotEmpty() } ?: return null
            require(name.codePointCount(0, name.length) <= MAX_NAME && name.none { it.isISOControl() }) {
                "Use a server name of at most 120 characters without control characters."
            }
            return name
        }

        fun decode(text: String): SavedSelection = try {
            SelectionJson.decode(text).also { require(it.mounts.size <= MAX_ORIGINS) }
        } catch (_: Exception) {
            throw IllegalArgumentException(INVALID)
        }
    }

    fun encode() = SelectionJson.encode(this)

    private fun admit(deployment: Deployment) {
        val origin = deployment.origin
        val mount = mounts[origin]
        require(mount == null || mount == deployment.mount) {
            "This origin was used with another mount: $origin$mount. Use that base URL or a different hostname to keep credentials and drafts separate."
        }
        require(mount != null || mounts.size < MAX_ORIGINS) {
            "The server-origin limit has been reached. Clear the app's data before adding another origin."
        }
    }

    fun select(deployment: Deployment, input: String?): SavedSelection {
        val name = serverName(input)
        admit(deployment)
        val url = deployment.url.text
        return SavedSelection(url, mounts + (deployment.origin to deployment.mount), listOf(url) + recents.filterNot { it == url },
            if (name == null) names - url else names + (url to name))
    }

    fun edit(originalUrl: String, deployment: Deployment, input: String?): SavedSelection {
        val index = recents.indexOf(originalUrl)
        require(index >= 0) { "This server is no longer saved." }
        val url = deployment.url.text
        require(url == originalUrl || url !in recents) { "This server is already saved." }
        val name = serverName(input)
        admit(deployment)
        val updatedNames = names - originalUrl - url
        return copy(lastUrl = if (lastUrl == originalUrl) url else lastUrl,
            mounts = mounts + (deployment.origin to deployment.mount),
            recents = recents.toMutableList().also { it[index] = url },
            names = if (name == null) updatedNames else updatedNames + (url to name))
    }

    fun removeRecent(url: String): SavedSelection {
        val remaining = recents.filterNot { it == url }
        return copy(lastUrl = if (lastUrl == url) remaining.firstOrNull() else lastUrl, recents = remaining)
    }
}
