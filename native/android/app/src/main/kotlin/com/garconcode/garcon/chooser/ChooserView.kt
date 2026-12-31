package com.garconcode.garcon.chooser

import android.content.Context
import android.view.inputmethod.InputMethodManager
import android.widget.FrameLayout
import androidx.compose.animation.Crossfade
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.LocalTextSelectionColors
import androidx.compose.foundation.text.selection.TextSelectionColors
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.garconcode.garcon.R
import com.garconcode.garcon.session.Destination

private val LightColors = lightColorScheme(
    primary = Color(0xff096b4b), onPrimary = Color.White,
    primaryContainer = Color(0xffb7e9d5), onPrimaryContainer = Color(0xff0b3b2c),
    secondary = Color(0xff48685a), onSecondary = Color.White,
    secondaryContainer = Color(0xffd3e8dd), onSecondaryContainer = Color(0xff19382b),
    tertiary = Color(0xff096b4b), onTertiary = Color.White,
    tertiaryContainer = Color(0xffb7e9d5), onTertiaryContainer = Color(0xff0b3b2c),
    background = Color(0xfff4f6f9), onBackground = Color(0xff20262d),
    surface = Color(0xfff4f6f9), onSurface = Color(0xff20262d), surfaceVariant = Color(0xffd9e0e3),
    surfaceDim = Color(0xffd6dbde), surfaceBright = Color(0xfff4f6f9),
    surfaceContainerLowest = Color.White, surfaceContainerLow = Color(0xffeff2f4),
    surfaceContainer = Color(0xffe8edef), surfaceContainerHigh = Color(0xffe1e7e9),
    surfaceContainerHighest = Color(0xffd9e0e3), onSurfaceVariant = Color(0xff52605b),
    outline = Color(0xff7a8982), outlineVariant = Color(0xffb6c0ba),
    error = Color(0xffae2838), onError = Color.White,
    errorContainer = Color(0xfff5c9cf), onErrorContainer = Color(0xff4e1019),
    inverseSurface = Color(0xff20262d), inverseOnSurface = Color(0xffedf0f3), inversePrimary = Color(0xff82d8b0)
)
private val DarkColors = darkColorScheme(
    primary = Color(0xff82d8b0), onPrimary = Color(0xff10271e),
    primaryContainer = Color(0xff175e46), onPrimaryContainer = Color(0xffbaf0d8),
    secondary = Color(0xffa1c8b5), onSecondary = Color(0xff10271e),
    secondaryContainer = Color(0xff23483a), onSecondaryContainer = Color(0xffc6ead8),
    tertiary = Color(0xff82d8b0), onTertiary = Color(0xff10271e),
    tertiaryContainer = Color(0xff175e46), onTertiaryContainer = Color(0xffbaf0d8),
    background = Color(0xff141719), onBackground = Color(0xffedf0f3),
    surface = Color(0xff141719), onSurface = Color(0xffedf0f3), surfaceVariant = Color(0xff30383c),
    surfaceDim = Color(0xff141719), surfaceBright = Color(0xff3a4144),
    surfaceContainerLowest = Color(0xff101314), surfaceContainerLow = Color(0xff191d1f),
    surfaceContainer = Color(0xff20262a), surfaceContainerHigh = Color(0xff262e31),
    surfaceContainerHighest = Color(0xff30383c), onSurfaceVariant = Color(0xffaebbb4),
    outline = Color(0xff84968c), outlineVariant = Color(0xff3e5147),
    error = Color(0xffff9ca8), onError = Color(0xff4e1019),
    errorContainer = Color(0xff6b1f2b), onErrorContainer = Color(0xffffd9de),
    inverseSurface = Color(0xffedf0f3), inverseOnSurface = Color(0xff20262d), inversePrimary = Color(0xff096b4b)
)

class ChooserView(context: Context, private val model: ChooserModel,
    private val connect: (String, String?) -> Unit, private val retry: () -> Unit,
    private val cancel: () -> Unit, private val edit: (String, String, String?) -> Unit,
    private val remove: (String) -> Unit, private val changed: () -> Unit) : FrameLayout(context) {
    private val content = ComposeView(context)

    init {
        addView(content, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
        content.setContent {
            ChooserScreen(model, connect, retry, cancel, edit, remove, changed)
        }
    }

    fun fill(text: String, draftName: String? = null) = model.fill(text, draftName)

    fun render(opened: Destination?, pending: Destination?, failed: Destination?, error: String?, canCancel: Boolean) =
        model.present(opened, pending, failed, error, canCancel)

    fun dismissKeyboard() {
        content.clearFocus()
        context.getSystemService(InputMethodManager::class.java)?.hideSoftInputFromWindow(windowToken, 0)
    }
}

@Composable
internal fun ChooserScreen(model: ChooserModel, connect: (String, String?) -> Unit, retry: () -> Unit,
    cancel: () -> Unit, edit: (String, String, String?) -> Unit, remove: (String) -> Unit, changed: () -> Unit) {
    ChooserTheme {
        Surface(modifier = Modifier.fillMaxSize().semantics { testTagsAsResourceId = true }) {
            if (model.rows.isEmpty()) FirstLaunch(model, connect, cancel, changed)
            else SavedServers(model, connect, retry, cancel, remove)
            model.dialog?.let { ServerDialog(model, it, connect, edit, changed) }
        }
    }
}

@Composable
private fun ChooserTheme(content: @Composable () -> Unit) {
    val colors = if (isSystemInDarkTheme()) DarkColors else LightColors
    MaterialTheme(colorScheme = colors) {
        CompositionLocalProvider(
            LocalTextSelectionColors provides TextSelectionColors(colors.primary, colors.primary.copy(alpha = 0.35f)),
            content = content
        )
    }
}

@Composable
private fun dialogContainerColor() = if (isSystemInDarkTheme()) MaterialTheme.colorScheme.surfaceContainerHigh
    else MaterialTheme.colorScheme.surfaceContainerLowest

@Composable
private fun GarconLogo(height: Dp) {
    Image(
        painterResource(if (isSystemInDarkTheme()) R.drawable.garcon_logo_dark else R.drawable.garcon_logo_light),
        contentDescription = "Garcon", modifier = Modifier.height(height)
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ChooserTopBar(opened: Boolean, cancel: () -> Unit) {
    CenterAlignedTopAppBar(
        title = { GarconLogo(28.dp) },
        navigationIcon = {
            if (opened) {
                IconButton(onClick = cancel, modifier = Modifier.testTag("back")) {
                    Icon(Icons.Default.Close, contentDescription = "Close")
                }
            }
        },
        windowInsets = WindowInsets(0, 0, 0, 0),
        colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.surface)
    )
}

@Composable
private fun FirstLaunch(model: ChooserModel, connect: (String, String?) -> Unit, cancel: () -> Unit, changed: () -> Unit) {
    Scaffold(contentWindowInsets = WindowInsets(0, 0, 0, 0), topBar = {
        if (model.openedUrl != null) ChooserTopBar(true, cancel)
    }) { padding ->
        Box(
            modifier = Modifier.fillMaxSize().padding(padding).padding(bottom = 48.dp),
            contentAlignment = Alignment.Center
        ) {
            Column(
                modifier = Modifier.widthIn(max = 480.dp).fillMaxWidth().verticalScroll(rememberScrollState()).padding(24.dp),
                horizontalAlignment = Alignment.CenterHorizontally
            ) {
                if (model.openedUrl == null) {
                    GarconLogo(48.dp)
                    Spacer(Modifier.height(24.dp))
                }
                Text("Connect to your Garcon server", style = MaterialTheme.typography.headlineSmall,
                    textAlign = TextAlign.Center, modifier = Modifier.fillMaxWidth())
                Spacer(Modifier.height(32.dp))
                ServerFields(model.url, null, model.insecure, model.fieldError, model.canSubmit,
                    { model.edit(it); changed() }, {}, { connect(model.url, model.name) })
                Spacer(Modifier.height(16.dp))
                Button(
                    onClick = { connect(model.url, model.name) }, enabled = model.canSubmit,
                    modifier = Modifier.fillMaxWidth().height(56.dp).testTag("connect")
                ) { Text("Connect") }
            }
        }
    }
}

@Composable
private fun SavedServers(model: ChooserModel, connect: (String, String?) -> Unit, retry: () -> Unit,
    cancel: () -> Unit, remove: (String) -> Unit) {
    Scaffold(
        contentWindowInsets = WindowInsets(0, 0, 0, 0),
        topBar = { ChooserTopBar(model.openedUrl != null, cancel) },
        floatingActionButton = {
            Box(modifier = Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, bottom = 16.dp),
                contentAlignment = Alignment.Center) {
                Box(modifier = Modifier.widthIn(max = 600.dp).fillMaxWidth(), contentAlignment = Alignment.CenterEnd) {
                    ExtendedFloatingActionButton(
                        onClick = { if (model.canSubmit) model.openAdd() },
                        icon = { Icon(Icons.Default.Add, contentDescription = null) },
                        text = { Text("Add server") },
                        containerColor = if (model.canSubmit) MaterialTheme.colorScheme.primary
                            else MaterialTheme.colorScheme.surfaceContainerHighest,
                        contentColor = if (model.canSubmit) MaterialTheme.colorScheme.onPrimary
                            else MaterialTheme.colorScheme.onSurface.copy(alpha = 0.38f),
                        modifier = Modifier.testTag("add_server")
                            .semantics { if (!model.canSubmit) disabled() }
                    )
                }
            }
        },
        snackbarHost = {
            if (model.failed == null && model.failure != null) {
                model.failure?.let { failure -> Snackbar(modifier = Modifier.padding(16.dp)) { Text(failure) } }
            }
        }
    ) { padding ->
        Box(modifier = Modifier.fillMaxSize().padding(padding), contentAlignment = Alignment.TopCenter) {
            LazyColumn(
                modifier = Modifier.widthIn(max = 600.dp).fillMaxWidth().padding(horizontal = 16.dp),
                contentPadding = PaddingValues(bottom = 120.dp)
            ) {
                item {
                    Text(
                        "Your servers", style = MaterialTheme.typography.titleSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(start = 16.dp, top = 24.dp, bottom = 8.dp)
                    )
                }
                itemsIndexed(model.rows, key = { _, row -> row.url }) { index, row ->
                    val shape = RoundedCornerShape(
                        topStart = if (index == 0) 20.dp else 4.dp, topEnd = if (index == 0) 20.dp else 4.dp,
                        bottomStart = if (index == model.rows.lastIndex) 20.dp else 4.dp,
                        bottomEnd = if (index == model.rows.lastIndex) 20.dp else 4.dp
                    )
                    Surface(
                        modifier = Modifier.fillMaxWidth().padding(bottom = 2.dp).animateItem(),
                        shape = shape, color = if (isSystemInDarkTheme()) MaterialTheme.colorScheme.surfaceContainer
                            else MaterialTheme.colorScheme.surfaceContainerLowest
                    ) {
                        ServerRow(model, row, connect, retry, cancel, remove)
                    }
                }
            }
        }
    }
}

private enum class AvatarState { OPEN, CONNECTING, FAILED, SAVED }

@Composable
private fun ServerAvatar(row: ChooserRow) {
    val state = when {
        row.connecting -> AvatarState.CONNECTING
        row.failure != null -> AvatarState.FAILED
        row.opened -> AvatarState.OPEN
        else -> AvatarState.SAVED
    }
    Crossfade(targetState = state) { current ->
        val colors = MaterialTheme.colorScheme
        val background = when (current) {
            AvatarState.OPEN -> colors.primary
            AvatarState.FAILED -> colors.errorContainer
            else -> colors.primaryContainer
        }
        Box(
            modifier = Modifier.size(40.dp).clip(CircleShape).background(background),
            contentAlignment = Alignment.Center
        ) {
            when (current) {
                AvatarState.OPEN -> Icon(Icons.Default.Check, contentDescription = "Current server",
                    tint = colors.onPrimary)
                AvatarState.CONNECTING -> CircularProgressIndicator(modifier = Modifier.size(40.dp), strokeWidth = 3.dp)
                AvatarState.FAILED -> Icon(Icons.Default.Warning, contentDescription = "Connection failed",
                    tint = colors.onErrorContainer)
                AvatarState.SAVED -> Text(row.name.take(1).uppercase(), color = colors.onPrimaryContainer,
                    style = MaterialTheme.typography.titleMedium)
            }
        }
    }
}

@Composable
private fun ServerRow(model: ChooserModel, row: ChooserRow, connect: (String, String?) -> Unit,
    retry: () -> Unit, cancel: () -> Unit, remove: (String) -> Unit) {
    val enabled = !model.busy
    Box {
        ListItem(
            modifier = Modifier.fillMaxWidth().heightIn(min = 72.dp).testTag("row:" + row.url)
                .semantics {
                    if (row.connecting) {
                        stateDescription = "Connecting"
                        liveRegion = LiveRegionMode.Polite
                    } else if (row.failure != null) {
                        stateDescription = row.failure
                        liveRegion = LiveRegionMode.Assertive
                    }
                }
                .combinedClickable(
                    enabled = enabled,
                    onClick = {
                        model.menuUrl = null
                        when {
                            row.connecting -> Unit
                            row.failure != null -> retry()
                            row.opened -> cancel()
                            else -> connect(row.url, if (row.saved) model.saved?.names?.get(row.url) else null)
                        }
                    },
                    onLongClick = { model.menuUrl = row.url }
                ),
            colors = ListItemDefaults.colors(containerColor = Color.Transparent),
            leadingContent = { ServerAvatar(row) },
            headlineContent = { Text(row.name, style = MaterialTheme.typography.titleMedium,
                maxLines = 1, overflow = TextOverflow.Ellipsis) },
            supportingContent = {
                when {
                    row.connecting -> Text("Connecting", style = MaterialTheme.typography.bodyMedium)
                    row.failure != null -> Text(row.failure, style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.error, maxLines = 2, overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.testTag("retry"))
                    else -> Row(verticalAlignment = Alignment.CenterVertically) {
                        if (row.url.startsWith("http:", ignoreCase = true)) {
                            Icon(Icons.Default.LockOpen, contentDescription = "Unencrypted server",
                                tint = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.size(18.dp))
                            Spacer(Modifier.width(4.dp))
                        }
                        Text(row.url, style = MaterialTheme.typography.bodyMedium,
                            maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                }
            },
            trailingContent = {
                IconButton(onClick = { model.menuUrl = row.url }, enabled = enabled,
                    modifier = Modifier.size(48.dp).testTag("overflow:" + row.url)) {
                    Icon(Icons.Default.MoreVert, contentDescription = "Actions for " + row.name)
                }
            }
        )
        DropdownMenu(
            expanded = model.menuUrl == row.url, onDismissRequest = { model.menuUrl = null },
            shape = RoundedCornerShape(20.dp), containerColor = dialogContainerColor()
        ) {
            DropdownMenuItem(text = { Text("Edit") }, modifier = Modifier.height(48.dp).testTag("edit"),
                leadingIcon = { Icon(Icons.Default.Edit, contentDescription = null) },
                onClick = { model.openEdit(row) })
            DropdownMenuItem(text = { Text("Remove", color = MaterialTheme.colorScheme.error) },
                modifier = Modifier.height(48.dp).testTag("remove"),
                leadingIcon = { Icon(Icons.Default.Delete, contentDescription = null,
                    tint = MaterialTheme.colorScheme.error) }, onClick = {
                    model.menuUrl = null
                    remove(row.url)
                })
        }
    }
}

@Composable
private fun ServerDialog(model: ChooserModel, draft: ChooserDialog, connect: (String, String?) -> Unit,
    edit: (String, String, String?) -> Unit, changed: () -> Unit) {
    val submit = {
        val original = draft.originalUrl
        if (original == null) connect(draft.url, draft.name) else edit(original, draft.url, draft.name)
    }
    AlertDialog(
        onDismissRequest = { if (!draft.saving) model.dialog = null },
        modifier = Modifier.widthIn(max = 600.dp).testTag("dialog").imePadding(),
        shape = RoundedCornerShape(20.dp), containerColor = dialogContainerColor(),
        title = {
            Text(if (draft.originalUrl == null) "Add server" else "Edit server",
                style = MaterialTheme.typography.titleLarge)
        },
        textContentColor = MaterialTheme.colorScheme.onSurface,
        confirmButton = {
            Button(onClick = submit, enabled = !draft.saving, modifier = Modifier.testTag("connect")) {
                Text(if (draft.originalUrl == null) "Connect" else "Save")
            }
        },
        dismissButton = {
            TextButton(onClick = { model.dialog = null }, enabled = !draft.saving,
                modifier = Modifier.testTag("dismiss")) { Text("Cancel") }
        },
        text = {
            Column(modifier = Modifier.verticalScroll(rememberScrollState())) {
                ServerFields(draft.url, draft.name, draft.url.startsWith("http:", ignoreCase = true), draft.error,
                    !draft.saving, { model.editDialogAddress(it); changed() }, { model.editDialogName(it); changed() }, submit)
            }
        }
    )
}

@Composable
private fun ServerFields(address: String, name: String?, insecure: Boolean, error: String?, enabled: Boolean,
    onAddress: (String) -> Unit, onName: (String) -> Unit, onSubmit: () -> Unit) {
    OutlinedTextField(
        value = address, onValueChange = onAddress, enabled = enabled,
        label = { Text("Address") }, singleLine = true, isError = error != null,
        supportingText = when {
            error != null -> ({ FieldMessage(error, false) })
            insecure -> ({ FieldMessage("This endpoint is unencrypted. Use HTTPS, or connect only over a trusted network or VPN.", true) })
            else -> null
        },
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Go),
        keyboardActions = KeyboardActions(onGo = { if (enabled) onSubmit() }),
        modifier = Modifier.fillMaxWidth().testTag("address")
    )
    if (name != null) {
        Spacer(Modifier.height(16.dp))
        OutlinedTextField(
            value = name, onValueChange = onName, enabled = enabled,
            label = { Text("Name (optional)") }, singleLine = true,
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Go),
            keyboardActions = KeyboardActions(onGo = { if (enabled) onSubmit() }),
            modifier = Modifier.fillMaxWidth().testTag("name")
        )
    }
}

@Composable
private fun FieldMessage(message: String, lock: Boolean) {
    Row(modifier = if (lock) Modifier.testTag("insecure") else Modifier) {
        if (lock) {
            Icon(Icons.Default.LockOpen, contentDescription = null,
                tint = MaterialTheme.colorScheme.error, modifier = Modifier.size(16.dp))
            Spacer(Modifier.width(4.dp))
        }
        Text(message, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
    }
}
