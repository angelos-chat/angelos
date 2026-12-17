package tech.route.angelos.android.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.pm.PackageManager
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.animation.animateContentSize
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Edit
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.AssistChip
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedCard
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.res.vectorResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.SettingsGroupId
import tech.route.angelos.android.core.SettingsPageId
import tech.route.angelos.android.core.SettingsScope
import tech.route.angelos.android.core.p2pKeyFingerprint
import tech.route.angelos.android.designsystem.DestinationScaffold
import tech.route.angelos.android.designsystem.EmptyState
import tech.route.angelos.android.designsystem.NavigationLayout
import tech.route.angelos.android.designsystem.AngelosAlertDialog
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.designsystem.currentNavigationLayout
import tech.route.angelos.android.model.AppDestination
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ChatHeaderStatus
import tech.route.angelos.android.model.ConnectionState
import tech.route.angelos.android.model.GroupChats
import tech.route.angelos.android.model.NotificationPreferences
import tech.route.angelos.android.model.SettingsHome
import tech.route.angelos.android.model.SettingsPage
import tech.route.angelos.android.model.SettingsPaneId
import tech.route.angelos.android.model.ThemeMode
import tech.route.angelos.android.model.addressSummary
import tech.route.angelos.android.model.caFingerprintSha256
import tech.route.angelos.android.model.formatUserError
import tech.route.angelos.android.model.isP2p
import tech.route.angelos.android.model.isPassword
import tech.route.angelos.android.model.isSignedOutPassword
import tech.route.angelos.android.model.isTicket
import tech.route.angelos.android.model.p2pUnpairCommandHint
import tech.route.angelos.android.platform.CustomTabBrowser
import tech.route.angelos.android.platform.LOCAL_NETWORK_PERMISSION_NAME
import tech.route.angelos.android.platform.LocalNetworkPermissionBanner
import tech.route.angelos.android.platform.SecureWindow
import tech.route.angelos.android.platform.hasLocalNetworkPermission
import tech.route.angelos.android.platform.openAppSettings
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.launch

/** Test tag on Settings' main page: the core's groups and their rows. */
const val SETTINGS_MAIN_PAGE_TAG = "settings-main-page"

/** Test tag on the sub-page beside the main page (wide) or in its place (phone). */
const val SETTINGS_SUB_PAGE_TAG = "settings-sub-page"

/** Test tag on a main-page row: a sub-page, or Capabilities and Status & usage's screens. */
internal fun settingsRowTag(id: SettingsPageId) = "settings-row-${id.name}"

internal fun settingsRowTag(page: SettingsPage) = settingsRowTag(page.id)

/** Test tag on a main-page group's header. */
internal fun settingsGroupTag(id: SettingsGroupId) = "settings-group-${id.name}"

/** Test tag on a folding sub-page's section header. */
internal fun settingsSectionTag(pane: SettingsPaneId) = "settings-section-${pane.name}"

/** Test tag on General's "Hide Nous Research models" switch row. */
internal const val HIDE_NOUS_SWITCH_TAG = "hide-nous-models"

/** A section header's height ([CollapsibleHeader]'s least); the open pane takes what the headers leave. */
private val SectionHeaderHeight = 48.dp

/** The least an open pane is given on a short window; the page scrolls instead. */
private val MinOpenPaneHeight = 280.dp

/** A group's card (the settings sketch's `.card`). */
private val SettingsGroupShape = RoundedCornerShape(16.dp)

/** A row's icon tile (`.tile`). */
private val SettingsTileShape = RoundedCornerShape(9.dp)

/**
 * Settings, as the settings sketch draws it: a main page of the core's groups ([SettingsHome]),
 * whose rows each open a sub-page hosting the related panes ([SettingsPage]), or the Capabilities
 * and Command Center screens through [onOpen]. A phone shows one page at a time, Back stepping up
 * to the main page; a wide window keeps the main page on the left and the sub-page beside it.
 */
@Composable
fun SettingsScreen(
    model: AppModel,
    onAddGateway: () -> Unit,
    onOpen: (AppDestination) -> Unit = {},
    onEditGateway: ((GatewayConfig) -> Unit)? = null,
) {
    val layout = currentNavigationLayout()
    val isCompact = layout == NavigationLayout.BottomBar
    val settings = model.settings
    val shell by settings.shell.collectAsStateWithLifecycle()
    val page = shell.page
    // A phone shows the sub-page in place of the main page; a wide window, always beside it.
    val pageInPlace = isCompact && shell.pageOpen
    val pageShown = !isCompact || shell.pageOpen
    // The model reads where the sub-page is (`SettingsShellState.shows`): beside the main page on a wide window.
    SideEffect { settings.setPageBesideList(!isCompact) }

    var localEditingGatewayId by rememberSaveable { mutableStateOf<String?>(null) }
    val gateways by model.gateways.collectAsStateWithLifecycle()
    val editingGateway = if (onEditGateway == null) {
        localEditingGatewayId?.let { id -> gateways.firstOrNull { it.id == id } }
    } else {
        null
    }
    val openEditGateway: (GatewayConfig) -> Unit = { gw ->
        if (onEditGateway != null) onEditGateway(gw) else localEditingGatewayId = gw.id
    }
    val defaultOperator by model.defaultOperatorName.collectAsStateWithLifecycle()

    // Export goes out through the system's save picker; sign-in links open in a Custom Tab.
    BindSafFileSaver(model.chat)
    val context = LocalContext.current
    DisposableEffect(settings, context) {
        val browser = CustomTabBrowser(context)
        settings.browser = browser
        settings.handleShown()
        onDispose {
            // Closing Settings clears every pane's secret drafts (Owner Decision 3).
            settings.handleClosed()
            if (settings.browser === browser) settings.browser = null
        }
    }

    // Back closes an open item (a webhook, a job) before its page, then the page on a phone.
    if (pageInPlace || (pageShown && shell.detail != null)) {
        BackHandler { settings.back() }
    }
    // A sub-page the core marks as holding secrets (Providers & keys, the Vault, Memory & curator)
    // holds FLAG_SECURE for as long as it is shown (ANDROID-PLAN §6.8). Each secret field holds its own too.
    if (pageShown && page.holdsSecrets) SecureWindow()

    editingGateway?.let { gw ->
        GatewayEditorDialog(
            model = model,
            existing = gw,
            defaultOperatorName = defaultOperator,
            isCompact = isCompact,
            onDismiss = { localEditingGatewayId = null },
        )
    }

    // A row opens its sub-page, or its own screen (Capabilities; Command Center for Status & usage).
    val onSelect: (SettingsPageId) -> Unit = { id ->
        SettingsPage.of(id)?.let(settings::openPage) ?: SettingsHome.destination(id)?.let(onOpen)
    }
    DestinationScaffold(
        title = stringResource(if (pageInPlace) page.id.title else R.string.destination_settings),
        navigationIcon = { if (pageInPlace) BackToSettingsButton { settings.back() } },
        floatingActionButton = {
            if (pageShown && page == SettingsPage.Gateways && gateways.isNotEmpty()) {
                FloatingActionButton(onClick = onAddGateway) {
                    Icon(Icons.Filled.Add, contentDescription = stringResource(R.string.gateway_add))
                }
            }
        },
    ) { padding ->
        if (isCompact) {
            if (pageInPlace) {
                SettingsSubPage(
                    model, page, shell.openSection,
                    onAddGateway = onAddGateway,
                    onEditGateway = openEditGateway,
                    modifier = Modifier.padding(padding).fillMaxSize(),
                )
            } else {
                SettingsMainPage(model, selected = null, onSelect = onSelect, Modifier.padding(padding).fillMaxSize())
            }
        } else {
            Row(modifier = Modifier.padding(padding).fillMaxSize()) {
                SettingsMainPage(model, selected = page, onSelect = onSelect, Modifier.width(320.dp).fillMaxHeight())
                VerticalDivider()
                SettingsSubPage(
                    model, page, shell.openSection,
                    onAddGateway = onAddGateway,
                    onEditGateway = openEditGateway,
                    modifier = Modifier.weight(1f).fillMaxHeight(),
                )
            }
        }
    }
}

// MARK: - Main page

/**
 * The main page: the core's groups in order, each under its header on one rounded card, a row per
 * page Android has built (the settings sketch's `homeList`). A scoped group's header names the
 * gateway profile its pages act on. On a wide window [selected] is the sub-page shown beside it; a
 * phone passes `null` (nothing is selected).
 */
@Composable
private fun SettingsMainPage(
    model: AppModel,
    selected: SettingsPage?,
    onSelect: (SettingsPageId) -> Unit,
    modifier: Modifier = Modifier,
) {
    val scope = settingsScopeLabel(model)
    val values = settingsRowValues(model)
    Column(
        modifier.testTag(SETTINGS_MAIN_PAGE_TAG).verticalScroll(rememberScrollState())
            .padding(start = 14.dp, end = 14.dp, top = 4.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(20.dp),
    ) {
        for (group in SettingsHome.groups) {
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                if (group.hasHeader) {
                    SettingsGroupHeader(
                        title = stringResource(group.id.title),
                        scope = scope.takeIf { group.scope == SettingsScope.GATEWAY },
                        modifier = Modifier.testTag(settingsGroupTag(group.id)),
                    )
                }
                SettingsCardGroup {
                    group.pages.forEachIndexed { index, info ->
                        SettingsRow(
                            icon = ImageVector.vectorResource(info.id.icon),
                            title = stringResource(info.id.title),
                            value = values[info.id],
                            divider = index > 0,
                            onClick = { onSelect(info.id) },
                            selected = selected?.let { it.id == info.id },
                            modifier = Modifier.testTag(settingsRowTag(info.id)),
                        )
                    }
                }
            }
        }
    }
}

/** A group's header: its name, then `· gateway / profile` in a lighter weight on a scoped group. */
@Composable
private fun SettingsGroupHeader(title: String, scope: String?, modifier: Modifier = Modifier) {
    val text = buildAnnotatedString {
        append(title)
        if (scope != null) {
            withStyle(SpanStyle(fontWeight = FontWeight.Normal)) { append(ChatHeaderStatus.SEPARATOR + scope) }
        }
    }
    Text(
        text,
        style = MaterialTheme.typography.labelMedium,
        fontWeight = FontWeight.SemiBold,
        color = AngelosTheme.colors.muted,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        modifier = modifier.fillMaxWidth().padding(horizontal = 6.dp).semantics { heading() },
    )
}

/**
 * The gateway profile the scoped pages act on, as `gateway / profile`: the one their "Applies to"
 * bar shows ([SettingsScopeBar]), or `null` while no gateway is connected.
 */
@Composable
private fun settingsScopeLabel(model: AppModel): String? {
    val shell by model.settings.shell.collectAsStateWithLifecycle()
    val gateways by model.gateways.collectAsStateWithLifecycle()
    // The options follow connections and each gateway's profile list.
    model.connections.collectAsStateWithLifecycle().value
    model.chat.recent.collectAsStateWithLifecycle().value
    val options = model.settings.scopeOptions
    val scope = (options.firstOrNull { it.scope == shell.scope } ?: options.firstOrNull())?.scope ?: return null
    val gateway = gateways.firstOrNull { it.id == scope.gatewayId }?.name ?: scope.gatewayId
    return stringResource(R.string.settings_group_scope, gateway, scope.profile)
}

/**
 * The value a row shows on its right, where this device already knows it: the focused gateway (as
 * the connection indicator words it), the theme, notifications and the relay on or off, how many
 * sites are trusted, and the app's version. Rows whose value would need a gateway read show none.
 */
@Composable
private fun settingsRowValues(model: AppModel): Map<SettingsPageId, String> {
    val gateways by model.gateways.collectAsStateWithLifecycle()
    val active by model.activeGateway.collectAsStateWithLifecycle()
    val themeMode by model.themeMode.collectAsStateWithLifecycle()
    val notifications by model.notificationPreferences.collectAsStateWithLifecycle()
    val sites by model.chat.trustedLinks.sites.collectAsStateWithLifecycle()
    val groups by model.chat.groups.state.collectAsStateWithLifecycle()
    val on = stringResource(R.string.settings_value_on)
    val off = stringResource(R.string.settings_value_off)
    val gateway = active ?: gateways.firstOrNull()
    val connection = if (gateway == null) {
        stringResource(R.string.settings_gateway_none)
    } else {
        ChatHeaderStatus.idleWords(gateway.name, gateway.paused, stringResource(R.string.gateway_status_paused))
    }
    return buildMap {
        connection?.let { put(SettingsPageId.GATEWAYS, it) }
        put(SettingsPageId.GENERAL, stringResource(themeMode.label))
        put(SettingsPageId.NOTIFICATIONS, if (notifications.enabled) on else off)
        if (sites.isNotEmpty()) put(SettingsPageId.TRUSTED_SITES, sites.size.toString())
        put(SettingsPageId.BOT_RELAY, if (groups.relayEnabled) on else off)
        appVersion()?.let { put(SettingsPageId.ABOUT, it) }
    }
}

/** This build's version name, or `null` if the package manager has none. */
@Composable
private fun appVersion(): String? {
    val context = LocalContext.current
    return remember(context) {
        runCatching {
            context.packageManager.getPackageInfo(context.packageName, PackageManager.PackageInfoFlags.of(0)).versionName
        }.getOrNull()
    }
}

/** Rows grouped on one rounded card, hairlines between them. */
@Composable
private fun SettingsCardGroup(content: @Composable ColumnScope.() -> Unit) {
    Surface(shape = SettingsGroupShape, color = AngelosTheme.colors.surface, modifier = Modifier.fillMaxWidth()) {
        Column(content = content)
    }
}

/** One part of a page (a form, a few switches) on a rounded card. */
@Composable
private fun SettingsCard(content: @Composable ColumnScope.() -> Unit) {
    Surface(shape = SettingsGroupShape, color = AngelosTheme.colors.surface, modifier = Modifier.fillMaxWidth()) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp), content = content)
    }
}

/**
 * One row (the settings sketch's `.row`): the icon on a graphite tile, the title, the [value] on
 * the right and a chevron; a hairline above it after the first ([divider]), from the title's edge.
 * [selected] marks the row whose page is beside the list on a wide window; `null` where nothing is.
 */
@Composable
private fun SettingsRow(
    icon: ImageVector,
    title: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    value: String? = null,
    divider: Boolean = false,
    selected: Boolean? = null,
) {
    val colors = AngelosTheme.colors
    Box(
        modifier.fillMaxWidth()
            .background(if (selected == true) colors.selected else Color.Transparent)
            .clickable(onClick = onClick)
            .then(if (selected != null) Modifier.semantics { this.selected = selected } else Modifier),
    ) {
        if (divider) {
            HorizontalDivider(Modifier.align(Alignment.TopStart).padding(start = 56.dp), thickness = 1.dp, color = colors.border)
        }
        Row(
            Modifier.fillMaxWidth().heightIn(min = 52.dp).padding(horizontal = 14.dp, vertical = 11.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Box(
                Modifier.size(30.dp).clip(SettingsTileShape).background(colors.surfaceAlt),
                contentAlignment = Alignment.Center,
            ) {
                Icon(icon, contentDescription = null, tint = colors.text, modifier = Modifier.size(16.dp))
            }
            Text(
                title,
                style = MaterialTheme.typography.bodyLarge,
                color = colors.text,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            value?.let {
                Text(
                    it,
                    style = MaterialTheme.typography.bodyMedium,
                    color = colors.muted,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.widthIn(max = 160.dp),
                )
            }
            Icon(
                Icons.AutoMirrored.Filled.KeyboardArrowRight,
                contentDescription = null,
                tint = colors.faint,
                modifier = Modifier.size(20.dp),
            )
        }
    }
}

/** A page's name, as its row and its top bar show it: the core's tree, in the reader's language. */
@get:StringRes
internal val SettingsPageId.title: Int
    get() = when (this) {
        SettingsPageId.GATEWAYS -> R.string.settings_page_gateways
        SettingsPageId.SSH_HOST_KEYS -> R.string.settings_page_ssh_host_keys
        SettingsPageId.GENERAL -> R.string.settings_page_general
        SettingsPageId.NOTIFICATIONS -> R.string.settings_notifications
        SettingsPageId.PERMISSIONS -> R.string.settings_permissions
        SettingsPageId.TRUSTED_SITES -> R.string.settings_page_trusted_sites
        SettingsPageId.STORAGE -> R.string.settings_storage
        SettingsPageId.MODELS -> R.string.settings_page_models
        SettingsPageId.PROVIDERS_AND_KEYS -> R.string.settings_page_providers_keys
        SettingsPageId.CONFIGURATION -> R.string.settings_page_configuration
        SettingsPageId.PROFILES -> R.string.settings_page_profiles
        SettingsPageId.MEMORY_AND_CURATOR -> R.string.settings_page_memory_curator
        SettingsPageId.DELEGATION -> R.string.settings_page_delegation
        SettingsPageId.SCHEDULED_JOBS -> R.string.settings_page_scheduled_jobs
        SettingsPageId.MESSAGING -> R.string.settings_page_messaging
        SettingsPageId.WEBHOOKS -> R.string.settings_page_webhooks
        SettingsPageId.BOT_RELAY -> R.string.settings_page_bot_relay
        SettingsPageId.CAPABILITIES -> R.string.settings_page_capabilities
        SettingsPageId.STATUS_AND_USAGE -> R.string.settings_page_status_usage
        SettingsPageId.VAULT -> R.string.settings_page_vault
        SettingsPageId.BILLING -> R.string.settings_page_billing
        SettingsPageId.ABOUT -> R.string.settings_about
    }

/** A group's name, as its header shows it (About's group shows none). */
@get:StringRes
internal val SettingsGroupId.title: Int
    get() = when (this) {
        SettingsGroupId.CONNECTION -> R.string.settings_group_connection
        SettingsGroupId.THIS_DEVICE -> R.string.settings_group_this_device
        SettingsGroupId.AGENT -> R.string.settings_group_agent
        SettingsGroupId.AUTOMATION -> R.string.settings_group_automation
        SettingsGroupId.TOOLS_AND_ACCOUNT -> R.string.settings_group_tools_account
        SettingsGroupId.ABOUT -> R.string.settings_about
    }

/** A page's icon: the settings sketch's, drawn on a 24 grid. */
@get:DrawableRes
private val SettingsPageId.icon: Int
    get() = when (this) {
        SettingsPageId.GATEWAYS -> R.drawable.ic_settings_gateways
        SettingsPageId.SSH_HOST_KEYS -> R.drawable.ic_settings_ssh_host_keys
        SettingsPageId.GENERAL -> R.drawable.ic_settings_general
        SettingsPageId.NOTIFICATIONS -> R.drawable.ic_settings_notifications
        SettingsPageId.PERMISSIONS -> R.drawable.ic_settings_permissions
        SettingsPageId.TRUSTED_SITES -> R.drawable.ic_settings_trusted_sites
        SettingsPageId.STORAGE -> R.drawable.ic_settings_storage
        SettingsPageId.MODELS -> R.drawable.ic_settings_models
        SettingsPageId.PROVIDERS_AND_KEYS -> R.drawable.ic_settings_providers_and_keys
        SettingsPageId.CONFIGURATION -> R.drawable.ic_settings_configuration
        SettingsPageId.PROFILES -> R.drawable.ic_settings_profiles
        SettingsPageId.MEMORY_AND_CURATOR -> R.drawable.ic_settings_memory_and_curator
        SettingsPageId.DELEGATION -> R.drawable.ic_settings_delegation
        SettingsPageId.SCHEDULED_JOBS -> R.drawable.ic_settings_scheduled_jobs
        SettingsPageId.MESSAGING -> R.drawable.ic_settings_messaging
        SettingsPageId.WEBHOOKS -> R.drawable.ic_settings_webhooks
        SettingsPageId.BOT_RELAY -> R.drawable.ic_settings_bot_relay
        SettingsPageId.CAPABILITIES -> R.drawable.ic_settings_capabilities
        SettingsPageId.STATUS_AND_USAGE -> R.drawable.ic_settings_status_and_usage
        SettingsPageId.VAULT -> R.drawable.ic_settings_vault
        SettingsPageId.BILLING -> R.drawable.ic_settings_billing
        SettingsPageId.ABOUT -> R.drawable.ic_settings_about
    }

/** The theme's name, as General's control and its row's value show it. */
@get:StringRes
private val ThemeMode.label: Int
    get() = when (this) {
        ThemeMode.System -> R.string.settings_theme_system
        ThemeMode.Light -> R.string.settings_theme_light
        ThemeMode.Dark -> R.string.settings_theme_dark
    }

/** A pane's name, as its section header shows it. */
@get:StringRes
private val SettingsPaneId.title: Int
    get() = when (this) {
        SettingsPaneId.Gateways -> R.string.settings_page_gateways
        SettingsPaneId.SshHostKeys -> R.string.settings_page_ssh_host_keys
        SettingsPaneId.General -> R.string.settings_page_general
        SettingsPaneId.Notifications -> R.string.settings_notifications
        SettingsPaneId.Permissions -> R.string.settings_permissions
        SettingsPaneId.TrustedSites -> R.string.settings_page_trusted_sites
        SettingsPaneId.Storage -> R.string.settings_storage
        SettingsPaneId.Models -> R.string.settings_page_models
        SettingsPaneId.ConfigModel -> R.string.settings_section_model
        SettingsPaneId.ConfigChat -> R.string.settings_section_chat
        SettingsPaneId.ConfigWorkspace -> R.string.settings_section_workspace
        SettingsPaneId.ConfigSafety -> R.string.settings_section_safety
        SettingsPaneId.ConfigBrowser -> R.string.settings_section_browser
        SettingsPaneId.ConfigMemory -> R.string.settings_section_memory
        SettingsPaneId.ConfigVoice -> R.string.settings_section_voice
        SettingsPaneId.ConfigAdvanced -> R.string.settings_section_advanced_config
        SettingsPaneId.Providers -> R.string.settings_section_providers
        SettingsPaneId.Keys -> R.string.settings_section_keys
        SettingsPaneId.Profiles -> R.string.settings_page_profiles
        SettingsPaneId.Curator -> R.string.settings_section_curator
        SettingsPaneId.Delegation -> R.string.settings_page_delegation
        SettingsPaneId.Cron -> R.string.settings_page_scheduled_jobs
        SettingsPaneId.Messaging -> R.string.settings_page_messaging
        SettingsPaneId.Webhooks -> R.string.settings_page_webhooks
        SettingsPaneId.BotRelay -> R.string.settings_page_bot_relay
        SettingsPaneId.Vault -> R.string.settings_page_vault
        SettingsPaneId.Billing -> R.string.settings_page_billing
        SettingsPaneId.About -> R.string.settings_about
    }

// MARK: - Sub-pages

/**
 * The sub-page [page]: Gateways and SSH host keys as they were, General, this device's other
 * pages each on a card, and the gateway profile's pages under their scope bar, folding when they
 * host several full panes ([ScopedSettingsPage]).
 */
@Composable
private fun SettingsSubPage(
    model: AppModel,
    page: SettingsPage,
    open: SettingsPaneId?,
    onAddGateway: () -> Unit,
    onEditGateway: (GatewayConfig) -> Unit,
    modifier: Modifier = Modifier,
) {
    Box(modifier.testTag(SETTINGS_SUB_PAGE_TAG)) {
        key(page) {
            when (page) {
                SettingsPage.Gateways -> GatewaysPane(model, onAddGateway, onEditGateway, Modifier.fillMaxSize())
                SettingsPage.SshHostKeys -> SshHostKeysPane(model, Modifier.fillMaxSize())
                SettingsPage.General -> GeneralPage(model, Modifier.fillMaxSize())
                SettingsPage.Notifications, SettingsPage.Permissions, SettingsPage.TrustedSites, SettingsPage.Storage,
                SettingsPage.BotRelay, SettingsPage.About,
                -> DeviceSettingsPage(model, page, Modifier.fillMaxSize())
                SettingsPage.Models, SettingsPage.ProvidersAndKeys, SettingsPage.Configuration, SettingsPage.Profiles,
                SettingsPage.MemoryAndCurator, SettingsPage.Delegation, SettingsPage.ScheduledJobs, SettingsPage.Messaging,
                SettingsPage.Webhooks, SettingsPage.Vault, SettingsPage.Billing,
                -> ScopedSettingsPage(model, page, open, Modifier.fillMaxSize())
            }
        }
    }
}

/** One of this device's pages that holds a single part: that part on a card, as General's were. */
@Composable
private fun DeviceSettingsPage(model: AppModel, page: SettingsPage, modifier: Modifier = Modifier) {
    val notificationPreferences by model.notificationPreferences.collectAsStateWithLifecycle()
    Column(
        modifier = modifier
            .verticalScroll(rememberScrollState())
            .padding(start = 16.dp, end = 16.dp, top = 16.dp, bottom = 24.dp),
    ) {
        SettingsCard {
            when (page) {
                SettingsPage.Notifications -> NotificationSwitches(model, notificationPreferences)
                SettingsPage.Permissions -> PermissionsSection(model)
                SettingsPage.TrustedSites -> TrustedSitesSection(model.chat.trustedLinks)
                SettingsPage.Storage -> CachedChatsSection(model)
                SettingsPage.BotRelay -> BotRelaySection(model)
                SettingsPage.About -> AboutSection()
                else -> Unit
            }
        }
    }
}

/**
 * A gateway profile's page. The profile its panes read and write is chosen once, at the top
 * ([SettingsScopeBar]). One pane fills the page; several fold, one section per pane under the
 * app's [CollapsibleHeader], one open at a time. The open pane takes the height the headers leave,
 * so every header stays in view and the pane scrolls inside itself; on a short window it keeps
 * [MinOpenPaneHeight] and the page scrolls to it.
 */
@Composable
private fun ScopedSettingsPage(model: AppModel, page: SettingsPage, open: SettingsPaneId?, modifier: Modifier = Modifier) {
    val settings = model.settings
    val sections = page.sections
    Column(modifier) {
        if (page.isScoped) SettingsScopeBar(model, gatewayOnly = page.picksGatewayOnly)
        if (!page.folds) {
            HostedPane(model, sections.single(), Modifier.weight(1f).fillMaxWidth())
        } else {
            BoxWithConstraints(Modifier.weight(1f).fillMaxWidth()) {
                val paneHeight = (maxHeight - SectionHeaderHeight * sections.size).coerceAtLeast(MinOpenPaneHeight)
                val openSection = remember { BringIntoViewRequester() }
                LaunchedEffect(open) { if (open != null) openSection.bringIntoView() }
                Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState())) {
                    for (pane in sections) {
                        val isOpen = pane == open
                        Column(Modifier.animateContentSize().then(if (isOpen) Modifier.bringIntoViewRequester(openSection) else Modifier)) {
                            CollapsibleHeader(
                                title = stringResource(pane.title),
                                expanded = isOpen,
                                onToggle = { settings.toggleSection(pane) },
                                modifier = Modifier.testTag(settingsSectionTag(pane)),
                            )
                            if (isOpen) HostedPane(model, pane, Modifier.fillMaxWidth().height(paneHeight))
                        }
                    }
                }
            }
        }
    }
}

/**
 * "Hide Nous Research models": off until chosen, kept on this device and never sent to a gateway.
 * It only leaves the Nous Research provider out of the model pickers; the Nous Portal sign-in, the
 * keys, the chats' models and the gateway's config are not touched.
 */
@Composable
private fun HideNousModelsRow(model: AppModel) {
    val hidden by model.hideNousModels.collectAsStateWithLifecycle()
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 56.dp)
            .toggleable(value = hidden, role = Role.Switch, onValueChange = model::setHideNousModels)
            .padding(horizontal = 16.dp, vertical = 8.dp)
            .testTag(HIDE_NOUS_SWITCH_TAG),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(Modifier.weight(1f)) {
            Text(stringResource(R.string.settings_hide_nous_models), style = MaterialTheme.typography.bodyLarge)
            Text(
                stringResource(R.string.settings_hide_nous_models_detail),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        Switch(checked = hidden, onCheckedChange = null)
    }
}

/** One of a scoped sub-page's panes, as it is. */
@Composable
private fun HostedPane(model: AppModel, pane: SettingsPaneId, modifier: Modifier) {
    when (pane) {
        SettingsPaneId.Providers -> SettingsProvidersPane(model, modifier)
        SettingsPaneId.Keys -> SettingsKeysPane(model, modifier)
        SettingsPaneId.Vault -> SettingsVaultPane(model, modifier)
        SettingsPaneId.Curator -> SettingsCuratorPane(model, modifier)
        SettingsPaneId.Models -> SettingsModelsPane(model, modifier)
        SettingsPaneId.Profiles -> SettingsProfilesPane(model, modifier)
        SettingsPaneId.Delegation -> SettingsDelegationPane(model, modifier)
        SettingsPaneId.Cron -> SettingsCronPane(model, modifier)
        SettingsPaneId.Messaging -> SettingsMessagingPane(model, modifier)
        SettingsPaneId.Webhooks -> SettingsWebhooksPane(model, modifier)
        SettingsPaneId.Billing -> SettingsBillingPane(model, modifier)
        else -> pane.configSectionId?.let { SettingsConfigPane(model, it, modifier) }
    }
}

@Composable
private fun GatewaysPane(
    model: AppModel,
    onAddGateway: () -> Unit,
    onEditGateway: (GatewayConfig) -> Unit,
    modifier: Modifier = Modifier,
) {
    val gateways by model.gateways.collectAsStateWithLifecycle()
    val connections by model.connections.collectAsStateWithLifecycle()
    val needsLocalNetworkGateways by model.needsLocalNetworkPermission.collectAsStateWithLifecycle()
    val lastError by model.lastError.collectAsStateWithLifecycle()
    var pendingDeletion by remember { mutableStateOf<GatewayConfig?>(null) }
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    var localNetworkDenied by remember { mutableStateOf(false) }
    var localNetworkGranted by remember { mutableStateOf(hasLocalNetworkPermission(context)) }
    var resolvedLocalNetwork by remember { mutableStateOf(false) }
    LaunchedEffect(gateways, localNetworkGranted) {
        resolvedLocalNetwork = if (localNetworkGranted || hasLocalNetworkPermission(context)) {
            false
        } else {
            gateways.any { model.gatewayMayNeedLocalNetwork(it) }
        }
    }
    val localNetworkLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        localNetworkGranted = granted
        localNetworkDenied = !granted
        if (granted) {
            model.clearLocalNetworkPermissionNeeded()
            model.connectAll()
        }
    }

    pendingDeletion?.let { target ->
        val unpairCmd = target.p2pUnpairCommandHint()
        AngelosAlertDialog(
            onDismissRequest = { pendingDeletion = null },
            title = { Text("Remove “${target.name}”?") },
            text = {
                if (unpairCmd != null) {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text(stringResource(R.string.gateway_p2p_remove_message))
                        Text(
                            text = unpairCmd,
                            style = MaterialTheme.typography.bodySmall.copy(
                                fontFamily = FontFamily.Monospace,
                                textDirection = TextDirection.Ltr,
                            ),
                        )
                        OutlinedButton(
                            onClick = {
                                val clipboard = context.getSystemService(ClipboardManager::class.java)
                                clipboard?.setPrimaryClip(ClipData.newPlainText("Unpair command", unpairCmd))
                            },
                        ) {
                            Text(stringResource(R.string.gateway_p2p_copy_unpair_command))
                        }
                    }
                } else if (target.isP2p) {
                    Text(stringResource(R.string.gateway_p2p_remove_message_no_target))
                } else {
                    Text("Its address, token and operator name are deleted from this device.")
                }
            },
            confirmButton = {
                Button(
                    colors = ButtonDefaults.buttonColors(
                        containerColor = MaterialTheme.colorScheme.error,
                        contentColor = MaterialTheme.colorScheme.onError,
                    ),
                    onClick = {
                        val toDelete = target
                        pendingDeletion = null
                        scope.launch {
                            model.clearError()
                            try {
                                model.removeGateway(toDelete.id)
                            } catch (e: CancellationException) {
                                throw e
                            } catch (e: Exception) {
                                model.reportError(e)
                            }
                        }
                    },
                ) {
                    Text("Remove")
                }
            },
            dismissButton = {
                TextButton(onClick = { pendingDeletion = null }) {
                    Text("Cancel")
                }
            },
        )
    }

    if (gateways.isEmpty()) {
        EmptyState(
            icon = Icons.Filled.Settings,
            text = stringResource(R.string.gateway_no_gateways),
            modifier = modifier,
        ) {
            Button(onClick = onAddGateway) {
                Text(stringResource(R.string.gateway_add))
            }
        }
        return
    }

    val listState = rememberLazyListState()
    LaunchedEffect(lastError) {
        if (lastError != null) listState.scrollToItem(0)
    }

    LazyColumn(
        state = listState,
        modifier = modifier,
        contentPadding = PaddingValues(16.dp, 16.dp, 16.dp, 88.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        val needsLocalNetwork = (resolvedLocalNetwork || needsLocalNetworkGateways.isNotEmpty()) &&
            !localNetworkGranted && !hasLocalNetworkPermission(context)
        if (needsLocalNetwork) {
            item(key = "local-network-permission") {
                LocalNetworkPermissionBanner(
                    denied = localNetworkDenied,
                    onRequestPermission = {
                        if (!localNetworkDenied) {
                            localNetworkLauncher.launch(LOCAL_NETWORK_PERMISSION_NAME)
                        }
                    },
                    onOpenSettings = { openAppSettings(context) },
                )
            }
        }
        if (lastError != null) {
            item(key = "last-error") {
                Card(
                    colors = CardDefaults.cardColors(
                        containerColor = MaterialTheme.colorScheme.errorContainer,
                        contentColor = MaterialTheme.colorScheme.onErrorContainer,
                    ),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth().padding(12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Text(lastError!!, modifier = Modifier.weight(1f))
                        TextButton(onClick = { model.clearError() }) {
                            Text("Dismiss")
                        }
                    }
                }
            }
        }

        items(gateways, key = { it.id }) { gateway ->
            val state = connections[gateway.id] ?: ConnectionState.Disconnected
            GatewayCard(
                gateway = gateway,
                state = state,
                onFocus = { model.selectGateway(gateway.id) },
                onReconnect = { model.connect(gateway.id, interactive = true) },
                onTogglePaused = { model.launchSetGatewayPaused(gateway.id, !gateway.paused) },
                onTest = { model.testGateway(gateway) },
                onEdit = { onEditGateway(gateway) },
                onRemove = { pendingDeletion = gateway },
            )
        }
    }
}

@Composable
private fun GatewayCard(
    gateway: GatewayConfig,
    state: ConnectionState,
    onFocus: () -> Unit,
    onReconnect: () -> Unit,
    onTogglePaused: () -> Unit,
    onTest: suspend () -> Long,
    onEdit: () -> Unit,
    onRemove: () -> Unit,
) {
    var probeState by remember(gateway) { mutableStateOf<ProbeUiState>(ProbeUiState.Idle) }
    val scope = rememberCoroutineScope()

    OutlinedCard(modifier = Modifier.fillMaxWidth().testTag("gateway-card-${gateway.id}")) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth().dimIfPaused(gateway.paused),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                StatusDot(state, paused = gateway.paused)
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = gateway.name,
                        style = MaterialTheme.typography.titleMedium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        text = gateway.addressSummary,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                listOfNotNull(
                    stringResource(R.string.gateway_status_paused).takeIf { gateway.paused },
                    "P2P".takeIf { gateway.isP2p },
                    "Pending".takeIf { gateway.p2pPending },
                    "Focused".takeIf { gateway.isActive },
                ).forEach { badge ->
                    AssistChip(onClick = {}, enabled = false, label = { Text(badge) })
                }
            }

            Text(
                text = state.displayLabel(gateway.paused, gateway.isSignedOutPassword),
                style = MaterialTheme.typography.bodyMedium,
                color = if (!gateway.paused && state is ConnectionState.Failed) {
                    MaterialTheme.colorScheme.error
                } else {
                    MaterialTheme.colorScheme.onSurfaceVariant
                },
                modifier = Modifier.dimIfPaused(gateway.paused),
            )

            if (gateway.isP2p) {
                val labelPart = gateway.p2pLabel?.takeIf { it.isNotBlank() }?.let { " · Label: $it" }.orEmpty()
                Text(
                    text = "Operator: ${gateway.operatorName}$labelPart",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                val devicePubKey = gateway.p2pDevicePublicKey
                if (!devicePubKey.isNullOrBlank()) {
                    val context = LocalContext.current
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Text(
                            text = "Device key: ${p2pKeyFingerprint(devicePubKey)}",
                            style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            modifier = Modifier.weight(1f),
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        TextButton(
                            onClick = {
                                val clipboard = context.getSystemService(ClipboardManager::class.java)
                                clipboard?.setPrimaryClip(ClipData.newPlainText("P2P device public key", devicePubKey))
                            },
                        ) {
                            Text("Copy device key")
                        }
                    }
                }
                if (!gateway.p2pBootstrap.isNullOrEmpty()) {
                    Text(
                        text = "Custom bootstrap (${gateway.p2pBootstrap!!.size})",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            } else {
                val label = when {
                    gateway.isPassword -> stringResource(R.string.gateway_credential_password) + when {
                        gateway.hasAuthToken -> gateway.authUsername?.takeIf { it.isNotBlank() }?.let { " ($it)" }
                            ?: " (${stringResource(R.string.gateway_signed_in)})"
                        gateway.tokenUnreadableReason != null -> ""
                        else -> " (${stringResource(R.string.gateway_status_signed_out)})"
                    }
                    else -> (if (gateway.isTicket) "Ticket" else "Session token") + if (gateway.hasAuthToken) " (saved)" else " (none)"
                }
                Text("Operator: ${gateway.operatorName} · $label", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }

            if (gateway.pinnedCaPem != null) {
                val fp = remember(gateway.pinnedCaPem) { gateway.pinnedCaPem?.let(::caFingerprintSha256) }
                if (fp != null) {
                    Text(
                        text = "Pinned CA: $fp",
                        style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }

            if (gateway.tokenUnreadableReason != null) {
                Card(
                    colors = CardDefaults.cardColors(
                        containerColor = MaterialTheme.colorScheme.errorContainer,
                        contentColor = MaterialTheme.colorScheme.onErrorContainer,
                    ),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth().padding(10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Icon(Icons.Filled.Warning, contentDescription = null)
                        Text(
                            text = gateway.tokenUnreadableReason!!,
                            style = MaterialTheme.typography.bodySmall,
                            modifier = Modifier.weight(1f),
                        )
                    }
                }
            }

            when (val p = probeState) {
                is ProbeUiState.Idle -> Unit
                is ProbeUiState.Running -> Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    CircularProgressIndicator(modifier = Modifier.size(16.dp), strokeWidth = 2.dp)
                    Text("Testing connection…", style = MaterialTheme.typography.bodySmall)
                }
                is ProbeUiState.Succeeded -> Text(
                    text = "Reachable · ${p.millis} ms",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.primary,
                )
                is ProbeUiState.Failed -> Text(
                    text = "Test failed: ${p.message}",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                )
            }

            FlowRow(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp),
                itemVerticalAlignment = Alignment.CenterVertically,
            ) {
                if (!gateway.isActive) {
                    Button(onClick = onFocus) {
                        Text("Focus")
                    }
                }
                if (gateway.paused) {
                    Button(
                        onClick = onTogglePaused,
                        modifier = Modifier.testTag("gateway-card-resume-${gateway.id}"),
                    ) {
                        Icon(Icons.Filled.PlayArrow, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(Modifier.width(4.dp))
                        Text(stringResource(R.string.gateway_resume))
                    }
                } else {
                    OutlinedButton(
                        onClick = {
                            probeState = ProbeUiState.Idle
                            onTogglePaused()
                        },
                        modifier = Modifier.testTag("gateway-card-pause-${gateway.id}"),
                    ) {
                        Icon(painterResource(R.drawable.ic_pause), contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(Modifier.width(4.dp))
                        Text(stringResource(R.string.gateway_pause))
                    }
                    if (gateway.isSignedOutPassword) {
                        Button(onClick = onEdit, modifier = Modifier.testTag("gateway-card-sign-in-${gateway.id}")) {
                            Text(stringResource(R.string.gateway_sign_in))
                        }
                    } else {
                        OutlinedButton(onClick = onReconnect) {
                            Icon(Icons.Filled.Refresh, contentDescription = null, modifier = Modifier.size(16.dp))
                            Spacer(Modifier.width(4.dp))
                            Text("Reconnect")
                        }
                    }
                }
                OutlinedButton(
                    enabled = !gateway.paused && !gateway.isSignedOutPassword && probeState !is ProbeUiState.Running,
                    onClick = {
                        probeState = ProbeUiState.Running
                        scope.launch {
                            probeState = try {
                                ProbeUiState.Succeeded(onTest())
                            } catch (e: kotlinx.coroutines.CancellationException) {
                                throw e
                            } catch (e: Throwable) {
                                ProbeUiState.Failed(formatUserError(e))
                            }
                        }
                    },
                ) {
                    Text("Test")
                }
                Spacer(Modifier.weight(1f))
                IconButton(onClick = onEdit) {
                    Icon(Icons.Filled.Edit, contentDescription = "Edit")
                }
                IconButton(onClick = onRemove) {
                    Icon(
                        Icons.Filled.Delete,
                        contentDescription = "Remove",
                        tint = MaterialTheme.colorScheme.error,
                    )
                }
            }
        }
    }
}

@Composable
private fun SshHostKeysPane(
    model: AppModel,
    modifier: Modifier = Modifier,
) {
    var hostKeys by remember { mutableStateOf<List<tech.route.angelos.android.core.SshHostKey>>(emptyList()) }
    var loading by remember { mutableStateOf(true) }
    var error by remember { mutableStateOf<String?>(null) }
    var pendingForget by remember { mutableStateOf<tech.route.angelos.android.core.SshHostKey?>(null) }
    val scope = rememberCoroutineScope()

    suspend fun reload() {
        loading = true
        runCatching { model.listSshHostKeys() }
            .onSuccess { hostKeys = it; error = null }
            .onFailure { error = it.message ?: "Failed to load trusted host keys" }
        loading = false
    }

    LaunchedEffect(Unit) { reload() }

    pendingForget?.let { target ->
        AngelosAlertDialog(
            onDismissRequest = { pendingForget = null },
            title = { Text("Forget ${target.host}:${target.port}?") },
            text = { Text("The next connection will ask you to verify its host key again.") },
            confirmButton = {
                Button(
                    colors = ButtonDefaults.buttonColors(
                        containerColor = MaterialTheme.colorScheme.error,
                        contentColor = MaterialTheme.colorScheme.onError,
                    ),
                    onClick = {
                        val toForget = target
                        pendingForget = null
                        scope.launch {
                            runCatching { model.forgetSshHostKey(toForget.host, toForget.port) }
                                .onFailure { error = it.message ?: "Failed to forget host key" }
                            reload()
                        }
                    },
                ) {
                    Text("Forget")
                }
            },
            dismissButton = {
                TextButton(onClick = { pendingForget = null }) {
                    Text("Cancel")
                }
            },
        )
    }

    if (loading) {
        Box(modifier = modifier, contentAlignment = Alignment.Center) {
            CircularProgressIndicator()
        }
        return
    }

    if (hostKeys.isEmpty() && error == null) {
        Box(modifier = modifier, contentAlignment = Alignment.Center) {
            EmptyState(
                icon = Icons.Filled.Settings,
                text = "No trusted SSH host keys yet",
            )
        }
        return
    }

    LazyColumn(
        modifier = modifier,
        contentPadding = PaddingValues(16.dp, 16.dp, 16.dp, 32.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        if (error != null) {
            item(key = "error") {
                Card(
                    colors = CardDefaults.cardColors(
                        containerColor = MaterialTheme.colorScheme.errorContainer,
                        contentColor = MaterialTheme.colorScheme.onErrorContainer,
                    ),
                ) {
                    Text(error!!, modifier = Modifier.padding(12.dp))
                }
            }
        }
        items(hostKeys, key = { "${it.host}:${it.port}" }) { hostKey ->
            OutlinedCard(modifier = Modifier.fillMaxWidth()) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(16.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text("${hostKey.host}:${hostKey.port}", style = MaterialTheme.typography.titleSmall)
                        Text(
                            hostKey.algorithm,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Text(
                            hostKey.fingerprintSha256,
                            style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    IconButton(onClick = { pendingForget = hostKey }) {
                        Icon(
                            Icons.Filled.Delete,
                            contentDescription = "Forget",
                            tint = MaterialTheme.colorScheme.error,
                        )
                    }
                }
            }
        }
    }
}

/**
 * Settings ▸ General: this device's own choices, grouped as the settings sketch's `generalPage`.
 * Appearance (the theme, wallpaper colours), You (the default operator name, the app language) and
 * Models (Hide Nous Research models, once at the top of Models & Keys).
 */
@Composable
private fun GeneralPage(
    model: AppModel,
    modifier: Modifier = Modifier,
) {
    val defaultOperator by model.defaultOperatorName.collectAsStateWithLifecycle()
    val themeMode by model.themeMode.collectAsStateWithLifecycle()
    val useDynamicColor by model.useDynamicColor.collectAsStateWithLifecycle()

    Column(
        modifier = modifier
            .verticalScroll(rememberScrollState())
            .padding(start = 16.dp, end = 16.dp, top = 16.dp, bottom = 24.dp),
    ) {
        SectionLabel(stringResource(R.string.settings_general_appearance))
        SettingsCard {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(stringResource(R.string.settings_theme), style = MaterialTheme.typography.bodyLarge, modifier = Modifier.weight(1f))
                ThemeModeControl(themeMode, model::setThemeMode)
            }

            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Column(modifier = Modifier.weight(1f).padding(end = 12.dp)) {
                    Text("Use Wallpaper Colours", style = MaterialTheme.typography.bodyLarge)
                    Text(
                        "Off by default: the app uses the Hermes black-and-white palette.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Switch(
                    checked = useDynamicColor,
                    onCheckedChange = model::setUseDynamicColor,
                )
            }
        }

        SectionLabel(stringResource(R.string.settings_general_you))
        SettingsCard {
            OutlinedTextField(
                value = defaultOperator,
                onValueChange = model::setDefaultOperatorName,
                label = { Text("Default operator name") },
                singleLine = true,
                supportingText = {
                    Text("Pre-filled into new gateways. Each turn is attributed to this name on the gateway.")
                },
                modifier = Modifier.fillMaxWidth(),
            )
            LanguageSettingsSection(model)
        }

        SectionLabel(stringResource(R.string.settings_general_models))
        SettingsCardGroup { HideNousModelsRow(model) }
    }
}

/**
 * System, Light or Dark as one segmented control (the settings sketch's `.seg`): the chosen one
 * filled with the accent, as the chat list's tabs are.
 */
@Composable
private fun ThemeModeControl(selected: ThemeMode, onSelect: (ThemeMode) -> Unit) {
    val colors = AngelosTheme.colors
    Row(
        Modifier.selectableGroup()
            .background(colors.window, ThemeControlShape)
            .border(1.dp, colors.border, ThemeControlShape)
            .padding(3.dp)
            .testTag("settings-theme"),
        horizontalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        for (mode in ThemeMode.entries) {
            val on = mode == selected
            Text(
                stringResource(mode.label),
                style = MaterialTheme.typography.labelLarge,
                fontWeight = if (on) FontWeight.SemiBold else FontWeight.Normal,
                color = if (on) colors.onAccent else colors.muted,
                maxLines = 1,
                modifier = Modifier
                    .clip(ThemeSegmentShape)
                    .background(if (on) colors.accent else Color.Transparent)
                    .selectable(selected = on, role = Role.RadioButton, onClick = { onSelect(mode) })
                    .padding(horizontal = 11.dp, vertical = 5.dp)
                    .testTag("settings-theme-${mode.name}"),
            )
        }
    }
}

private val ThemeControlShape = RoundedCornerShape(11.dp)
private val ThemeSegmentShape = RoundedCornerShape(8.dp)

/**
 * Notifications: waiting requests on or off, new replies, staying connected while the app is
 * closed, sound, and the app icon's badge count.
 */
@Composable
private fun NotificationSwitches(model: AppModel, notificationPreferences: NotificationPreferences) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Column(modifier = Modifier.weight(1f).padding(end = 12.dp)) {
            Text("Notifications for pending requests", style = MaterialTheme.typography.bodyLarge)
            Text(
                "Notifies you when an agent pauses for approval, asks a question, or needs a password or secret.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        Switch(
            checked = notificationPreferences.enabled,
            onCheckedChange = model::setNotificationsEnabled,
        )
    }

    NotificationSwitchRow(
        title = stringResource(R.string.settings_notify_replies),
        detail = stringResource(R.string.settings_notify_replies_detail),
        checked = notificationPreferences.repliesEnabled,
        enabled = notificationPreferences.enabled,
        onCheckedChange = model::setReplyNotificationsEnabled,
        modifier = Modifier.testTag("settings-notify-replies"),
    )

    NotificationSwitchRow(
        title = stringResource(R.string.settings_stay_connected),
        detail = stringResource(R.string.settings_stay_connected_detail),
        checked = notificationPreferences.stayConnected,
        enabled = notificationPreferences.enabled,
        onCheckedChange = model::setStayConnected,
        modifier = Modifier.testTag("settings-stay-connected"),
    )

    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Column(modifier = Modifier.weight(1f).padding(end = 12.dp)) {
            Text("Play sound", style = MaterialTheme.typography.bodyLarge)
            Text(
                "Deliver waiting-request alerts with sound when enabled in system channel settings.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        Switch(
            checked = notificationPreferences.soundEnabled,
            enabled = notificationPreferences.enabled,
            onCheckedChange = model::setNotificationSoundEnabled,
        )
    }

    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Column(modifier = Modifier.weight(1f).padding(end = 12.dp)) {
            Text("Show app icon badge count", style = MaterialTheme.typography.bodyLarge)
            Text(
                "Count of outstanding waiting requests across open sessions.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        Switch(
            checked = notificationPreferences.dockBadgeEnabled,
            onCheckedChange = model::setDockBadgeEnabled,
        )
    }
}

@Composable
private fun NotificationSwitchRow(
    title: String,
    detail: String,
    checked: Boolean,
    enabled: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
) {
    Row(
        modifier = modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Column(modifier = Modifier.weight(1f).padding(end = 12.dp)) {
            Text(title, style = MaterialTheme.typography.bodyLarge)
            Text(
                detail,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        Switch(checked = checked, enabled = enabled, onCheckedChange = onCheckedChange)
    }
}

/** About: the app's full name and version, and that it is an unofficial client. */
@Composable
private fun AboutSection() {
    val context = LocalContext.current
    val version = remember(context) {
        runCatching {
            context.packageManager.getPackageInfo(context.packageName, PackageManager.PackageInfoFlags.of(0)).versionName
        }.getOrNull()
    }
    Text(stringResource(R.string.app_full_name), style = MaterialTheme.typography.bodyLarge)
    version?.let {
        Text(
            stringResource(R.string.settings_version, it),
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.testTag("settings-version"),
        )
    }
    Text(
        stringResource(R.string.app_disclaimer),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
}

/**
 * The bot-to-bot relay switch and its status line (`GatewaySettingsView.swift:290-315`): Settings ▸
 * Bot relay. While it is on, `ActiveWorkService` keeps the relay running as a
 * `specialUse` foreground service.
 */
@Composable
private fun BotRelaySection(model: AppModel) {
    val groups by model.chat.groups.state.collectAsStateWithLifecycle()
    LaunchedEffect(model) {
        while (true) {
            model.chat.groups.refreshBotRelayStatus()
            kotlinx.coroutines.delay(3_000L)
        }
    }
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Column(modifier = Modifier.weight(1f).padding(end = 12.dp)) {
            Text("Relay messages between bots on different gateways", style = MaterialTheme.typography.bodyLarge)
            Text(
                "Lets a bot on one gateway message a bot on another. While it is on, Angelos keeps relaying in " +
                    "the background and shows a notification. Leave it off while Hermes Desktop is open on the same " +
                    "gateways: two relays undo each other's work. On gateways reached without SSH tickets, only each " +
                    "gateway's default bot can send.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        Switch(
            checked = groups.relayEnabled,
            onCheckedChange = model.chat.groups::setBotRelayEnabled,
            modifier = Modifier.testTag("bot-relay-switch"),
        )
    }
    val status = groups.relayStatus
    if (groups.relayEnabled && status != null) {
        Text(
            GroupChats.relayStatusLine(status),
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.testTag("bot-relay-status"),
        )
        status.lastError?.let {
            Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.tertiary)
        }
    }
}
