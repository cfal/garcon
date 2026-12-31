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
    val saving: Boolean = false
)

data class ChooserRow(
    val url: String,
    val name: String,
    val saved: Boolean,
    val opened: Boolean,
    val connecting: Boolean,
    val failure: String?
)

class ChooserModel {
    var saved by mutableStateOf<SavedSelection?>(null)
    var url by mutableStateOf("")
        private set
    var name by mutableStateOf("")
    var busy by mutableStateOf(false)
    var fieldError by mutableStateOf<String?>(null)
    var openedUrl by mutableStateOf<String?>(null)
        private set
    var pending by mutableStateOf<Destination?>(null)
        private set
    var failed by mutableStateOf<Destination?>(null)
        private set
    var failure by mutableStateOf<String?>(null)
        private set
    var canCancel by mutableStateOf(false)
        private set
    var dialog by mutableStateOf<ChooserDialog?>(null)
    var menuUrl by mutableStateOf<String?>(null)

    val canSubmit get() = saved != null && !busy
    val insecure get() = url.trimInput().startsWith("http:", ignoreCase = true)
    val rows get(): List<ChooserRow> {
        val selection = saved ?: return emptyList()
        val addresses = selection.recents + listOfNotNull(pending, failed)
            .map { it.deployment.url.text }.filterNot(selection.recents::contains)
        return addresses.map { address ->
            val destination = listOfNotNull(pending, failed).firstOrNull { it.deployment.url.text == address }
            ChooserRow(address, selection.names[address] ?: destination?.name ?: host(address),
                selection.recents.contains(address), openedUrl == address,
                pending?.deployment?.url?.text == address,
                if (failed?.deployment?.url?.text == address && failure != null) "$failure Tap to retry." else null)
        }
    }

    private fun host(address: String) = CanonicalUrl.parse(address)?.hostText ?: address

    private fun savedName(text: String) = runCatching { Deployment.parse(text).url.text }
        .getOrNull()?.let { saved?.names?.get(it) }

    fun present(opened: Destination?, pending: Destination?, failed: Destination?, error: String?, canCancel: Boolean) {
        openedUrl = opened?.deployment?.url?.text
        this.pending = pending
        this.failed = failed
        failure = error
        busy = pending != null
        this.canCancel = canCancel
    }

    fun edit(text: String) {
        val previous = savedName(url)
        url = text
        fieldError = null
        val next = savedName(text)
        if (next != null || name == previous) name = next.orEmpty()
    }

    fun fill(text: String, draftName: String? = null) {
        url = text
        name = draftName ?: savedName(text).orEmpty()
        fieldError = null
    }

    fun openAdd() {
        dialog = ChooserDialog()
        menuUrl = null
    }

    fun openEdit(row: ChooserRow) {
        dialog = ChooserDialog(if (row.saved) row.url else null, row.url,
            if (row.saved) saved?.names?.get(row.url).orEmpty() else row.name)
        menuUrl = null
    }

    fun editDialogAddress(text: String) {
        val current = dialog ?: return
        val previous = savedName(current.url)
        val next = savedName(text)
        dialog = current.copy(url = text, name = if (next != null || current.name == previous) next.orEmpty() else current.name,
            error = null)
    }

    fun editDialogName(text: String) {
        dialog = dialog?.copy(name = text, error = null)
    }
}
