package tech.route.angelos.android.ui

import android.content.res.Configuration
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.automirrored.filled.List
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.AddCircle
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Done
import androidx.compose.material.icons.filled.Edit
import androidx.compose.material.icons.filled.Home
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Share
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TextField
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEvent
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.isAltPressed
import androidx.compose.ui.input.key.isCtrlPressed
import androidx.compose.ui.input.key.isMetaPressed
import androidx.compose.ui.input.key.isShiftPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.res.vectorResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.designsystem.generated.MonoTokens
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ConnectionState
import tech.route.angelos.android.model.HardwareShortcut
import tech.route.angelos.android.model.PaletteIcon
import tech.route.angelos.android.model.PaletteItem
import tech.route.angelos.android.model.addressSummary
import tech.route.angelos.android.model.isP2p
import tech.route.angelos.android.model.isSsh

/** How many palette rows are shown at once (`items.prefix(60)`). */
private const val PALETTE_ROW_LIMIT = 60

/**
 * The §4.6 shortcut a hardware key press stands for, with exactly its modifiers held (as the macOS
 * menus bind them, `HermesApp.swift:109-232`); `null` for anything else, so typing is untouched.
 */
internal fun hardwareShortcut(event: KeyEvent): HardwareShortcut? {
    if (event.type != KeyEventType.KeyDown || !event.isCtrlPressed || event.isMetaPressed) return null
    val shift = event.isShiftPressed
    val alt = event.isAltPressed
    return when {
        alt -> if (event.key == Key.I && !shift) HardwareShortcut.ToggleRail else null
        shift -> when (event.key) {
            Key.K -> HardwareShortcut.GatewaySwitcher
            Key.R -> HardwareShortcut.Reconnect
            else -> null
        }
        else -> when (event.key) {
            Key.N -> HardwareShortcut.NewSession
            Key.W -> HardwareShortcut.CloseCurrent
            Key.K -> HardwareShortcut.CommandPalette
            Key.Period -> HardwareShortcut.Stop
            Key.R -> HardwareShortcut.Refresh
            Key.Comma -> HardwareShortcut.Settings
            Key.Backslash -> HardwareShortcut.ToggleSplit
            else -> null
        }
    }
}

/**
 * A full hardware keyboard is attached and not slid away: only then are key hints shown (§4.6).
 * Without one the system reports `KEYBOARD_NOKEYS`; an undefined `hardKeyboardHidden` is not hidden.
 */
@Composable
internal fun hardwareKeyboardAttached(): Boolean {
    val configuration = LocalConfiguration.current
    return configuration.keyboard == Configuration.KEYBOARD_QWERTY &&
        configuration.hardKeyboardHidden != Configuration.HARDKEYBOARDHIDDEN_YES
}

/**
 * The Ctrl+K palette (`CommandPaletteView.swift`): type to filter sessions on the listed gateways,
 * gateways, slash commands and app actions; ↑/↓ move, Enter runs, Esc closes. Full screen on a
 * compact window, a docked panel on wider ones.
 */
@Composable
internal fun CommandPaletteOverlay(model: AppModel) {
    // Everything the rows are read from, so they follow live changes while the palette is open.
    val gateways by model.gateways.collectAsStateWithLifecycle()
    val activeGateway by model.activeGateway.collectAsStateWithLifecycle()
    val connections by model.connections.collectAsStateWithLifecycle()
    val recent by model.chat.recent.collectAsStateWithLifecycle()
    val commands by model.chat.commands.collectAsStateWithLifecycle()
    val selected by model.chat.selected.collectAsStateWithLifecycle()
    val sessions by model.chat.sessions.collectAsStateWithLifecycle()
    val showAllGateways = model.chat.listLayout.collectAsStateWithLifecycle().value.showAllGateways
    val addGatewayTitle = stringResource(R.string.gateway_add)
    val all = remember(gateways, activeGateway, connections, recent, commands, selected, sessions, showAllGateways, addGatewayTitle) {
        model.palette.items(addGatewayTitle)
    }
    var query by remember { mutableStateOf("") }
    val items = remember(all, query) { PaletteItem.filter(all, query).take(PALETTE_ROW_LIMIT) }
    var highlighted by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(query) { highlighted = items.firstOrNull()?.id }
    val close = { model.chat.presentCommandPalette(false) }
    val run = { item: PaletteItem? -> if (item != null) model.palette.perform(item.action) }
    val listState = rememberLazyListState()
    LaunchedEffect(highlighted) {
        val index = items.indexOfFirst { it.id == highlighted }
        if (index >= 0) listState.animateScrollToItem(index)
    }

    QuickSwitchPanel(
        tag = "command-palette",
        placeholder = "Search sessions, gateways and commands…",
        shortcutHint = "Ctrl+K",
        leadingIcon = Icons.AutoMirrored.Filled.KeyboardArrowRight,
        query = query,
        onQuery = { query = it },
        onMove = { delta -> highlighted = moved(items.map { it.id }, highlighted, delta) },
        onSubmit = { run(items.firstOrNull { it.id == highlighted } ?: items.firstOrNull()) },
        onClose = close,
        hints = listOf("↑↓" to "navigate", "Enter" to "run", "Esc" to "close", "Ctrl+Shift+K" to "switch gateway"),
    ) {
        if (items.isEmpty()) {
            Text(
                "Nothing matches “$query”",
                Modifier.fillMaxWidth().padding(vertical = 48.dp),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                textAlign = TextAlign.Center,
            )
        } else {
            LazyColumn(state = listState, modifier = Modifier.fillMaxWidth().testTag("command-palette-rows")) {
                items(items, key = { it.id }) { item ->
                    QuickSwitchRow(
                        icon = item.icon.vector(),
                        title = item.title,
                        subtitle = item.subtitle,
                        highlighted = item.id == highlighted,
                        onClick = { run(item) },
                    )
                }
            }
        }
    }
}

/**
 * The gateway switcher (Ctrl+Shift+K, `GatewaySwitcherView.swift`): every gateway with its own
 * connection state (all are connected at once); Enter focuses one, and new sessions go there.
 */
@Composable
internal fun GatewaySwitcherOverlay(model: AppModel) {
    val gateways by model.gateways.collectAsStateWithLifecycle()
    val activeGateway by model.activeGateway.collectAsStateWithLifecycle()
    val connections by model.connections.collectAsStateWithLifecycle()
    var query by remember { mutableStateOf("") }
    val filtered = remember(gateways, query) {
        val q = query.trim()
        if (q.isEmpty()) {
            gateways
        } else {
            gateways.filter {
                it.name.contains(q, ignoreCase = true) ||
                    it.addressSummary.contains(q, ignoreCase = true) ||
                    it.operatorName.contains(q, ignoreCase = true)
            }
        }
    }
    var highlighted by remember { mutableStateOf(activeGateway?.id ?: gateways.firstOrNull()?.id) }
    var first by remember { mutableStateOf(true) }
    LaunchedEffect(query) {
        if (!first) highlighted = filtered.firstOrNull()?.id
        first = false
    }
    val close = { model.chat.presentGatewaySwitcher(false) }

    QuickSwitchPanel(
        tag = "gateway-switcher",
        placeholder = "Focus gateway…",
        shortcutHint = "Ctrl+Shift+K",
        leadingIcon = Icons.Filled.Search,
        query = query,
        onQuery = { query = it },
        onMove = { delta -> highlighted = moved(filtered.map { it.id }, highlighted, delta) },
        onSubmit = { (highlighted ?: filtered.firstOrNull()?.id)?.let(model.palette::focusGateway) },
        onClose = close,
        hints = listOf("↑↓" to "navigate", "Enter" to "focus", "Esc" to "close"),
        trailingAction = {
            TextButton(onClick = { model.palette.perform(HardwareShortcut.Settings) }) { Text("Manage Gateways…") }
        },
    ) {
        if (filtered.isEmpty()) {
            Text(
                if (gateways.isEmpty()) "No gateways configured" else "No gateways match “$query”",
                Modifier.fillMaxWidth().padding(vertical = 48.dp),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                textAlign = TextAlign.Center,
            )
        } else {
            LazyColumn(Modifier.fillMaxWidth()) {
                items(filtered, key = { it.id }) { gateway ->
                    GatewaySwitcherRow(
                        gateway = gateway,
                        state = connections[gateway.id] ?: ConnectionState.Disconnected,
                        highlighted = gateway.id == highlighted,
                        onClick = { model.palette.focusGateway(gateway.id) },
                        onResume = { model.launchSetGatewayPaused(gateway.id, false) },
                    )
                }
            }
        }
    }
}

@Composable
internal fun GatewaySwitcherRow(
    gateway: GatewayConfig,
    state: ConnectionState,
    highlighted: Boolean,
    onClick: () -> Unit,
    onResume: () -> Unit,
) {
    QuickSwitchRow(
        icon = when {
            gateway.isP2p -> Icons.Filled.Share
            gateway.isSsh -> Icons.Filled.Lock
            else -> Icons.Filled.Home
        },
        title = gateway.name,
        subtitle = "${gateway.addressSummary} · ${gateway.operatorName} · ${state.displayLabel(gateway.paused)}",
        highlighted = highlighted,
        onClick = onClick,
        modifier = Modifier
            .dimIfPaused(gateway.paused && !highlighted)
            .testTag("gateway-row-${gateway.id}"),
        leading = { StatusDot(state, paused = gateway.paused) },
        trailing = if (gateway.paused || gateway.isActive) {
            {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    if (gateway.paused) {
                        TextButton(
                            onClick = onResume,
                            modifier = Modifier.testTag("gateway-row-resume-${gateway.id}"),
                        ) {
                            Text(
                                text = stringResource(R.string.gateway_resume),
                                // The accent on the window and on the SELECTED row alike (no accent fill now).
                                color = MaterialTheme.colorScheme.primary,
                            )
                        }
                    }
                    if (gateway.isActive) {
                        Text("focused", style = MaterialTheme.typography.labelSmall)
                        Icon(Icons.Filled.Check, contentDescription = null, modifier = Modifier.size(18.dp))
                    }
                }
            }
        } else {
            null
        },
    )
}

/** The search field, list and key-hint footer the palette and the switcher share. */
@Composable
private fun QuickSwitchPanel(
    tag: String,
    placeholder: String,
    shortcutHint: String,
    leadingIcon: ImageVector,
    query: String,
    onQuery: (String) -> Unit,
    onMove: (Int) -> Unit,
    onSubmit: () -> Unit,
    onClose: () -> Unit,
    hints: List<Pair<String, String>>,
    trailingAction: (@Composable () -> Unit)? = null,
    content: @Composable () -> Unit,
) {
    val keyboard = hardwareKeyboardAttached()
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { runCatching { focus.requestFocus() } }
    BackHandler(onBack = onClose)
    BoxWithConstraints(
        Modifier
            .fillMaxSize()
            .background(Color.Black.copy(alpha = 0.32f))
            .clickable(interactionSource = remember { MutableInteractionSource() }, indication = null, onClick = onClose),
    ) {
        val compact = maxWidth < 600.dp
        Surface(
            modifier = (
                if (compact) {
                    Modifier.fillMaxSize()
                } else {
                    Modifier.align(Alignment.TopCenter).padding(top = 72.dp).width(600.dp).heightIn(max = 520.dp)
                }
                )
                .statusBarsPadding()
                .imePadding()
                // Taps inside the panel must not reach the scrim's close.
                .clickable(interactionSource = remember { MutableInteractionSource() }, indication = null) {}
                .testTag(tag),
            shape = if (compact) MaterialTheme.shapes.extraSmall else MaterialTheme.shapes.large,
            tonalElevation = 6.dp,
            shadowElevation = 12.dp,
        ) {
            Column {
                TextField(
                    value = query,
                    onValueChange = onQuery,
                    modifier = Modifier
                        .fillMaxWidth()
                        .focusRequester(focus)
                        .onPreviewKeyEvent { event ->
                            if (event.type != KeyEventType.KeyDown) return@onPreviewKeyEvent false
                            when (event.key) {
                                Key.DirectionDown -> { onMove(1); true }
                                Key.DirectionUp -> { onMove(-1); true }
                                Key.Enter, Key.NumPadEnter -> { onSubmit(); true }
                                Key.Escape -> { onClose(); true }
                                else -> false
                            }
                        }
                        .testTag("$tag-search"),
                    placeholder = { Text(placeholder) },
                    leadingIcon = { Icon(leadingIcon, contentDescription = null) },
                    trailingIcon = if (keyboard) {
                        { KeyHint(shortcutHint) }
                    } else {
                        {
                            IconButton(onClick = onClose) {
                                Icon(Icons.Filled.Close, contentDescription = "Close")
                            }
                        }
                    },
                    singleLine = true,
                    keyboardActions = KeyboardActions(onDone = { onSubmit() }),
                    keyboardOptions = KeyboardOptions(
                        imeAction = ImeAction.Done,
                    ),
                    colors = TextFieldDefaults.colors(
                        focusedContainerColor = Color.Transparent,
                        unfocusedContainerColor = Color.Transparent,
                    ),
                )
                HorizontalDivider()
                Box(Modifier.weight(1f, fill = false).padding(6.dp)) { content() }
                if (keyboard || trailingAction != null) {
                    HorizontalDivider()
                    Row(
                        Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 4.dp),
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        if (keyboard) {
                            hints.dropLast(if (hints.size > 3) 1 else 0).forEach { (key, label) -> KeyHint(key, label) }
                        }
                        Box(Modifier.weight(1f))
                        if (keyboard && hints.size > 3) hints.last().let { (key, label) -> KeyHint(key, label) }
                        trailingAction?.invoke()
                    }
                }
            }
        }
    }
}

/** A selected list row's corners (spec §7.8). */
private val SelectedRowShape = RoundedCornerShape(MonoTokens.ROW_RADIUS.dp)

@Composable
private fun QuickSwitchRow(
    icon: ImageVector,
    title: String,
    subtitle: String?,
    highlighted: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    leading: (@Composable () -> Unit)? = null,
    trailing: (@Composable () -> Unit)? = null,
) {
    val colors = MaterialTheme.colorScheme
    // The highlighted row is the solid SELECTED layer with the text colour (spec §7.8), not an accent fill.
    val foreground = if (highlighted) AngelosTheme.colors.text else colors.onSurface
    Row(
        modifier
            .fillMaxWidth()
            .heightIn(min = 48.dp)
            .background(if (highlighted) AngelosTheme.colors.selected else Color.Transparent, SelectedRowShape)
            .clickable(role = Role.Button, onClick = onClick)
            .semantics { selected = highlighted }
            .padding(horizontal = 10.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        leading?.invoke()
        Icon(icon, contentDescription = null, tint = if (highlighted) foreground else colors.onSurfaceVariant)
        Column(Modifier.weight(1f)) {
            Text(title, color = foreground, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (subtitle != null) {
                Text(
                    subtitle,
                    color = colors.onSurfaceVariant,
                    style = MaterialTheme.typography.bodySmall,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        trailing?.invoke()
    }
}

/** A key and what it does, shown only with a hardware keyboard attached. */
@Composable
internal fun KeyHint(key: String, label: String? = null) {
    Row(horizontalArrangement = Arrangement.spacedBy(4.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(
            key,
            style = MaterialTheme.typography.labelSmall,
            fontWeight = FontWeight.SemiBold,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        if (label != null) {
            Text(label, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

/** The id [delta] rows from [current], clamped to the list (`move(_:in:)`). */
private fun moved(ids: List<String>, current: String?, delta: Int): String? {
    if (ids.isEmpty()) return current
    val index = ids.indexOf(current).takeIf { it >= 0 } ?: if (delta > 0) -1 else ids.size
    return ids[(index + delta).coerceIn(0, ids.size - 1)]
}

@Composable
private fun PaletteIcon.vector(): ImageVector = when (this) {
    PaletteIcon.NewSession -> Icons.Filled.Add
    PaletteIcon.Gateway -> Icons.Filled.Home
    PaletteIcon.SshGateway -> Icons.Filled.Lock
    PaletteIcon.Stop -> Icons.Filled.Close
    PaletteIcon.Rename -> Icons.Filled.Edit
    PaletteIcon.Branch -> Icons.Filled.Share
    PaletteIcon.Compress -> Icons.AutoMirrored.Filled.List
    PaletteIcon.Undo -> Icons.AutoMirrored.Filled.ArrowBack
    PaletteIcon.Archive -> Icons.Filled.Done
    PaletteIcon.Delete -> Icons.Filled.Delete
    PaletteIcon.NewProject -> Icons.Filled.AddCircle
    PaletteIcon.Reconnect -> Icons.Filled.Refresh
    PaletteIcon.Pause -> ImageVector.vectorResource(R.drawable.ic_pause)
    PaletteIcon.Resume -> Icons.Filled.PlayArrow
    PaletteIcon.Session -> TopLevelChatsIcon()
    PaletteIcon.Command -> Icons.AutoMirrored.Filled.KeyboardArrowRight
    PaletteIcon.NewBot -> Icons.Filled.AddCircle
    PaletteIcon.Capabilities -> ImageVector.vectorResource(R.drawable.ic_destination_capabilities)
    PaletteIcon.CommandCenter -> ImageVector.vectorResource(R.drawable.ic_destination_command_center)
    PaletteIcon.Settings -> Icons.Filled.Settings
    PaletteIcon.SessionImport -> Icons.Filled.KeyboardArrowDown
}
