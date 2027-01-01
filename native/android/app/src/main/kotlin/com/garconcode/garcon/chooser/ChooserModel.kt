package com.garconcode.garcon.chooser

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.garconcode.garcon.policy.CanonicalUrl
import com.garconcode.garcon.policy.Deployment
import com.garconcode.garcon.policy.trimInput
import com.garconcode.garcon.session.Destination
import com.garconcode.garcon.store.SavedSelection

data class ChooserDialog(
    val originalUrl: String? = null,
    val url: String = "",
    val name: String = "",
    val error: String? = null,
    val addressError: String? = null,
    val nameError: String? = null,
    val saving: Boolean = false
) {
    val insecure get() = url.trimInput().startsWith("http:", ignoreCase = true)
}

enum class ChooserStatus { OPEN, CONNECTING, FAILED, SAVED }

data class ChooserRow(val url: String, val name: String, val saved: Boolean,
    val status: ChooserStatus, val failure: String?) {
    val initial get() = name.takeIf { it.isNotEmpty() }
        ?.let { String(Character.toChars(it.codePointAt(0))).uppercase() }.orEmpty()
}

class ChooserModel {
    var saved by mutableStateOf<SavedSelection?>(null)
    var first by mutableStateOf(ChooserDialog())
    var dialog by mutableStateOf<ChooserDialog?>(null)
    var openedUrl by mutableStateOf<String?>(null)
        private set
    var pending by mutableStateOf<Destination?>(null)
        private set
    var failed by mutableStateOf<Destination?>(null)
        private set
    var failure by mutableStateOf<String?>(null)
        private set
    var storageFailure by mutableStateOf<String?>(null)
        private set
    val busy get() = pending != null
    val canSubmit get() = saved != null && !busy
    val rows get(): List<ChooserRow> {
        val selection = saved ?: return emptyList()
        val addresses = selection.recents.toMutableSet()
        val destinations = listOfNotNull(pending, failed)
        for (destination in destinations) addresses.add(destination.deployment.url.text)
        return addresses.map { address ->
            val destination = destinations.firstOrNull { it.deployment.url.text == address }
            val status = when {
                pending?.deployment?.url?.text == address -> ChooserStatus.CONNECTING
                failed?.deployment?.url?.text == address -> ChooserStatus.FAILED
                openedUrl == address -> ChooserStatus.OPEN
                else -> ChooserStatus.SAVED
            }
            ChooserRow(address, selection.names[address] ?: destination?.name ?: host(address),
                selection.recents.contains(address), status,
                if (status == ChooserStatus.FAILED && failure != null) "$failure Tap to retry." else null)
        }
    }

    private fun host(address: String) = CanonicalUrl.parse(address)?.hostText ?: address

    private fun savedName(text: String) = runCatching { Deployment.parse(text).url.text }
        .getOrNull()?.let { saved?.names?.get(it) }

    fun present(opened: Destination?, pending: Destination?, failed: Destination?, error: String?,
        storageFailure: String? = null) {
        openedUrl = opened?.deployment?.url?.text
        this.pending = pending
        this.failed = failed
        failure = error
        this.storageFailure = storageFailure
    }

    fun openAdd() {
        dialog = ChooserDialog()
    }

    fun openEdit(row: ChooserRow) {
        dialog = ChooserDialog(if (row.saved) row.url else null, row.url,
            if (row.saved) saved?.names?.get(row.url).orEmpty() else row.name)
    }

    fun editDialogAddress(text: String) {
        val current = dialog ?: return
        val previous = savedName(current.url)
        val next = savedName(text)
        dialog = current.copy(url = text, name = if (next != null || current.name == previous) next.orEmpty() else current.name,
            addressError = null, nameError = null, error = null)
    }

    fun editDialogName(text: String) {
        dialog = dialog?.copy(name = text, nameError = null, error = null)
    }
}
