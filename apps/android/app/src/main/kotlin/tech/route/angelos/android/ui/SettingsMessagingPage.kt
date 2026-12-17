package tech.route.angelos.android.ui

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.MessagingEnvVarInfo
import tech.route.angelos.android.core.MessagingPlatformInfo
import tech.route.angelos.android.core.PairingUser
import tech.route.angelos.android.core.safeExternalBrowserUrl
import tech.route.angelos.android.designsystem.NavigationLayout
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.designsystem.currentNavigationLayout
import tech.route.angelos.android.model.ActiveTelegramOnboarding
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.SettingsMessagingState
import tech.route.angelos.android.model.key
import tech.route.angelos.android.platform.QrCodeImage
import tech.route.angelos.android.platform.SecretDialog
import tech.route.angelos.android.platform.copySensitiveToClipboard
import tech.route.angelos.android.platform.copyToClipboard

/** Test tag on Telegram's QR setup dialog. */
internal const val TELEGRAM_SETUP_TAG = "settings-telegram-setup"

/** Test tag on the setup's QR code, full size. */
internal const val TELEGRAM_QR_FULL_TAG = "settings-telegram-qr-full"

/** Test tag on a platform setting's field. */
internal fun messagingEnvTag(key: String) = "settings-messaging-env-$key"

/**
 * Settings ▸ Messaging (`AdminMessagingView`): the platforms the gateway talks on (Telegram,
 * Discord, Slack…), each with its settings, a connection test, Team Relay linking and Telegram's
 * QR setup; then the people asking to message the agent (DM pairing). A platform opens over the
 * list ([tech.route.angelos.android.model.SettingsShellState.detail]). Clearing a saved value,
 * revoking, clearing requests and unlinking ask first. The page is under `FLAG_SECURE` (the core's
 * `holds_secrets`), and so is the QR setup's dialog. A change the gateway can't apply live says to
 * restart it; the app never restarts it.
 */
@Composable
internal fun SettingsMessagingPane(model: AppModel, modifier: Modifier = Modifier) {
    val settings = model.settings
    val messaging = settings.messaging
    val state by messaging.state.collectAsStateWithLifecycle()
    val shell by settings.shell.collectAsStateWithLifecycle()
    LaunchedEffect(shell.scope) { messaging.load() }
    // `platforms.changed` and `pairing.changed` each re-read their part while the page shows, keeping drafts.
    val gatewayId = shell.scope?.gatewayId
    LaunchedEffect(gatewayId) { if (gatewayId != null) messaging.followChanges(gatewayId) }

    MessagingConfirmations(model, state)
    if (state.isTelegramSetupPresented) TelegramSetupDialog(model, state)

    Column(modifier) {
        SettingsScopeHeader(state.busy || state.platforms?.isLoading == true) { messaging.launchLoad(force = true) }
        if (settings.scopeOptions.isEmpty()) {
            NoConnectedGateway(stringResource(R.string.settings_page_messaging))
            return@Column
        }
        val platform = state.platform(shell.detail)
        MonoPage(Modifier.fillMaxSize()) {
            if (platform != null) {
                PlatformDetail(model, platform, state)
            } else {
                MessagingList(model, state)
            }
        }
    }
}

/** The page's confirmations (Owner Decision 2): each clears its target as it closes, which travels with the call. */
@Composable
private fun MessagingConfirmations(model: AppModel, state: SettingsMessagingState) {
    val messaging = model.settings.messaging
    state.pendingRevokePairing?.let { user ->
        ConfirmDialog(
            title = stringResource(R.string.settings_messaging_revoke_title, user.username ?: user.displayName ?: user.userId),
            message = stringResource(R.string.settings_messaging_revoke_message, user.platform),
            confirmLabel = stringResource(R.string.settings_messaging_revoke_confirm),
            onConfirm = {
                messaging.cancelRevoke()
                messaging.launchConfirmRevoke(user)
            },
            onDismiss = messaging::cancelRevoke,
        )
    }
    state.pendingClearPendingPlatform?.let { platform ->
        ConfirmDialog(
            title = if (platform.isEmpty()) {
                stringResource(R.string.settings_messaging_clear_all_pending_title)
            } else {
                stringResource(R.string.settings_messaging_clear_pending_title, platform)
            },
            message = stringResource(R.string.settings_messaging_clear_pending_message),
            confirmLabel = stringResource(R.string.settings_messaging_clear_confirm),
            onConfirm = {
                messaging.cancelClearPending()
                messaging.launchConfirmClearPending(platform)
            },
            onDismiss = messaging::cancelClearPending,
        )
    }
    state.pendingClearEnv?.let { target ->
        ConfirmDialog(
            title = stringResource(R.string.settings_messaging_clear_env_title, target.label),
            message = stringResource(R.string.settings_messaging_clear_env_message, target.platformName),
            confirmLabel = stringResource(R.string.settings_messaging_clear_confirm),
            onConfirm = {
                messaging.cancelClearEnv()
                messaging.launchConfirmClearEnv(target)
            },
            onDismiss = messaging::cancelClearEnv,
        )
    }
    state.pendingUnlinkRelay?.let { account ->
        ConfirmDialog(
            title = stringResource(R.string.settings_messaging_unlink_title, account.username ?: account.displayName ?: account.platformUserId),
            message = stringResource(R.string.settings_messaging_unlink_message),
            confirmLabel = stringResource(R.string.settings_messaging_unlink_confirm),
            onConfirm = {
                messaging.cancelUnlinkRelay()
                messaging.launchConfirmUnlinkRelay(account)
            },
            onDismiss = messaging::cancelUnlinkRelay,
        )
    }
}

@Composable
private fun ColumnScope.MessagingList(model: AppModel, state: SettingsMessagingState) {
    val messaging = model.settings.messaging
    MonoBanner(state.error, state.notice)
    MonoGroup(header = stringResource(R.string.settings_messaging_platforms)) {
        val platforms = state.platforms?.value
        if (platforms == null) {
            MonoLoadRow(state.platforms?.error) { messaging.launchLoad(force = true) }
        } else {
            platforms.forEachIndexed { index, platform ->
                if (index > 0) MonoDivider()
                MonoRow(
                    title = platform.name,
                    subtitle = platformStateText(platform),
                    chevron = true,
                    onClick = { model.settings.openDetail(platform.id) },
                    modifier = Modifier.testTag(settingsItemTag(platform.id)),
                    trailing = { PlatformDot(platform) },
                )
            }
        }
    }
    PairingGroups(model, state)
}

/** The platform's state as a dot: red on an error, green when on and set up, amber when on but not, else faint. */
@Composable
private fun PlatformDot(platform: MessagingPlatformInfo) {
    val colors = AngelosTheme.colors
    val color = when {
        platform.errorMessage != null || platform.state == "error" -> colors.danger
        platform.enabled && platform.configured -> colors.success
        platform.enabled -> colors.warning
        else -> colors.faint
    }
    Box(Modifier.size(8.dp).background(color, CircleShape))
}

/** `AdminPlatformState.text`: off or not set up, on but missing settings, or on with the gateway's state. */
@Composable
private fun platformStateText(platform: MessagingPlatformInfo): String = when {
    !platform.enabled -> stringResource(if (platform.configured) R.string.settings_value_off else R.string.settings_messaging_not_set_up)
    !platform.configured -> stringResource(R.string.settings_messaging_needs_settings)
    platform.state.isEmpty() -> stringResource(R.string.settings_value_on)
    else -> stringResource(R.string.settings_messaging_on_state, platform.state.replace('_', ' '))
}

/** DM pairing: people who asked to message the agent, and those let in. */
@Composable
private fun PairingGroups(model: AppModel, state: SettingsMessagingState) {
    val messaging = model.settings.messaging
    val pairing = state.pairing?.value
    if (pairing == null) {
        state.pairing?.error?.let { error ->
            MonoGroup(header = stringResource(R.string.settings_messaging_pairing)) { MonoTextRow(error, muted = true) }
        }
        return
    }
    MonoGroup(header = stringResource(R.string.settings_messaging_pairing_requests), note = stringResource(R.string.settings_messaging_pairing_note)) {
        if (pairing.pending.isEmpty()) MonoTextRow(stringResource(R.string.settings_messaging_no_one_waiting), muted = true)
        pairing.pending.forEachIndexed { index, user ->
            if (index > 0) MonoDivider()
            PairingRow(user, user.createdAt) {
                TextButton(
                    onClick = { messaging.launchApprove(user) },
                    enabled = state.pairingBusyKey != user.key,
                    modifier = Modifier.testTag("settings-pairing-approve-${user.key}"),
                ) { Text(stringResource(R.string.settings_messaging_approve)) }
            }
        }
        if (pairing.pending.isNotEmpty()) {
            MonoDivider()
            MonoActionRow(
                stringResource(R.string.settings_messaging_clear_pending),
                onClick = { messaging.requestClearPending() },
                destructive = true,
                enabled = !state.busy,
                modifier = Modifier.testTag("settings-pairing-clear-pending"),
            )
        }
    }
    MonoGroup(header = stringResource(R.string.settings_messaging_paired)) {
        if (pairing.approved.isEmpty()) MonoTextRow(stringResource(R.string.settings_messaging_no_one_yet), muted = true)
        pairing.approved.forEachIndexed { index, user ->
            if (index > 0) MonoDivider()
            PairingRow(user, user.approvedAt) {
                TextButton(
                    onClick = { messaging.requestRevoke(user) },
                    enabled = state.pairingBusyKey != user.key,
                    modifier = Modifier.testTag("settings-pairing-revoke-${user.key}"),
                ) { Text(stringResource(R.string.settings_messaging_revoke), color = AngelosTheme.colors.danger) }
            }
        }
    }
}

/** A person: their name, then `@username · platform · date`. */
@Composable
private fun PairingRow(user: PairingUser, date: String?, action: @Composable () -> Unit) {
    MonoRow(
        title = user.displayName ?: user.username ?: user.userId,
        subtitle = listOfNotNull(user.username?.let { "@$it" }, user.platform, settingsDate(date)).joinToString(" · "),
        trailing = action,
    )
}

/** The open platform: on or off, its state, its settings, a test, Team Relay or Telegram's QR setup where they apply. */
@Composable
private fun ColumnScope.PlatformDetail(model: AppModel, platform: MessagingPlatformInfo, state: SettingsMessagingState) {
    val settings = model.settings
    val messaging = settings.messaging
    val context = LocalContext.current
    val saving = state.savingPlatformId == platform.id
    if (currentNavigationLayout() != NavigationLayout.BottomBar) {
        MonoBackRow(stringResource(R.string.settings_page_messaging), settings::closeDetail)
    }
    Text(
        platform.name,
        style = MaterialTheme.typography.titleLarge,
        color = AngelosTheme.colors.text,
        modifier = Modifier.padding(horizontal = 6.dp).testTag(SETTINGS_DETAIL_TAG),
    )
    MonoBanner(state.error, state.notice)
    MonoGroup {
        MonoSwitchRow(
            title = stringResource(R.string.settings_value_on),
            checked = platform.enabled,
            onCheckedChange = { messaging.launchSetEnabled(platform, it) },
            enabled = !saving,
            modifier = Modifier.testTag("settings-messaging-enabled"),
        )
        MonoDivider()
        MonoRow(stringResource(R.string.settings_messaging_state), value = platformStateText(platform))
        platform.errorMessage?.takeIf { it.isNotEmpty() }?.let {
            MonoDivider()
            MonoTextRow(it, color = AngelosTheme.colors.danger)
        }
        if (platform.description.isNotEmpty()) {
            MonoDivider()
            MonoTextRow(platform.description, muted = true)
        }
        platform.ingressUrl?.takeIf { it.isNotEmpty() }?.let { ingress ->
            val label = stringResource(R.string.settings_messaging_address)
            MonoDivider()
            MonoRow(label)
            MonoTextRow(ingress, mono = true, selectable = true)
            MonoActionRow(
                stringResource(R.string.settings_messaging_copy_address),
                onClick = { copyToClipboard(context, label, ingress) },
            )
        }
        platform.docsUrl?.let { docs ->
            MonoDivider()
            MonoActionRow(stringResource(R.string.settings_messaging_setup_guide), onClick = { settings.openValidatedExternalUrl(docs) })
        }
    }
    if (platform.id == "telegram") {
        MonoGroup(note = stringResource(R.string.settings_messaging_telegram_qr_note)) {
            MonoActionRow(
                stringResource(R.string.settings_messaging_telegram_qr),
                onClick = messaging::presentTelegramSetup,
                modifier = Modifier.testTag("settings-telegram-setup-open"),
            )
        }
    }
    if (platform.relayFronted) RelayGroup(model, platform, state)
    val basic = platform.envVars.filter { !it.advanced }
    val advanced = platform.envVars.filter { it.advanced }
    for ((header, vars) in listOf(R.string.settings_messaging_settings to basic, R.string.settings_messaging_advanced to advanced)) {
        if (vars.isEmpty()) continue
        MonoGroup(header = stringResource(header)) {
            vars.forEachIndexed { index, envVar ->
                if (index > 0) MonoDivider()
                PlatformEnvRow(model, platform, envVar, state)
            }
        }
    }
    MonoGroup(note = stringResource(R.string.settings_messaging_save_note)) {
        MonoActionRow(
            stringResource(if (saving) R.string.settings_messaging_saving else R.string.settings_messaging_save),
            onClick = { messaging.launchSave(platform) },
            enabled = !saving,
            modifier = Modifier.testTag("settings-messaging-save"),
        )
        MonoDivider()
        MonoActionRow(
            stringResource(if (state.testingPlatformId == platform.id) R.string.settings_messaging_testing else R.string.settings_messaging_test),
            onClick = { messaging.launchTest(platform) },
            enabled = state.testingPlatformId == null,
            modifier = Modifier.testTag("settings-messaging-test"),
        )
        state.platformTestResults[platform.id]?.let { result ->
            val colors = AngelosTheme.colors
            val tint = if (result.ok) colors.success else colors.danger
            MonoDivider()
            Row(
                Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Icon(if (result.ok) Icons.Filled.CheckCircle else Icons.Filled.Warning, contentDescription = null, tint = tint, modifier = Modifier.size(18.dp))
                Text(result.message, style = MaterialTheme.typography.bodyMedium, color = tint)
            }
            result.authPosture?.let { posture ->
                MonoDivider()
                MonoRow(stringResource(R.string.settings_messaging_who_can_message), value = posture.replace('_', ' '))
            }
        }
    }
}

/** One platform setting: a password (write-only, with Clear), an allowlist (entries to add and remove), or plain text. */
@Composable
private fun PlatformEnvRow(model: AppModel, platform: MessagingPlatformInfo, envVar: MessagingEnvVarInfo, state: SettingsMessagingState) {
    val settings = model.settings
    val messaging = settings.messaging
    val colors = AngelosTheme.colors
    val label = envVar.label.ifEmpty { envVar.key }
    val edit = state.editedValue(platform.id, envVar.key)
    Column(
        Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 10.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                if (envVar.required) stringResource(R.string.settings_messaging_required, label) else label,
                style = MaterialTheme.typography.bodyLarge,
                color = colors.text,
                modifier = Modifier.weight(1f),
            )
            if (envVar.isPassword && envVar.isSet) {
                TextButton(
                    onClick = { messaging.requestClearEnv(platform, envVar) },
                    modifier = Modifier.testTag("settings-messaging-clear-${envVar.key}"),
                ) { Text(stringResource(R.string.settings_messaging_clear_value), color = colors.danger) }
            }
        }
        when {
            // The field shows what is saved (iOS's prompt); the row's title above names the setting.
            envVar.isPassword -> Box(Modifier.testTag(messagingEnvTag(envVar.key))) {
                SecretTextField(
                    value = edit.orEmpty(),
                    onValueChange = { messaging.setEdit(platform.id, envVar.key, it) },
                    label = when {
                        !envVar.isSet -> stringResource(R.string.settings_messaging_not_set)
                        !envVar.redactedPreview.isNullOrEmpty() -> stringResource(R.string.settings_messaging_saved_preview, envVar.redactedPreview.orEmpty())
                        else -> stringResource(R.string.settings_messaging_saved)
                    },
                    modifier = Modifier.fillMaxWidth(),
                )
            }
            envVar.isList -> AllowlistEditor(model, platform.id, envVar.key, state)
            else -> OutlinedTextField(
                edit ?: envVar.value,
                { messaging.setEdit(platform.id, envVar.key, it) },
                placeholder = { Text(stringResource(R.string.settings_messaging_not_set)) },
                singleLine = true,
                keyboardOptions = KeyboardOptions(autoCorrectEnabled = false),
                modifier = Modifier.fillMaxWidth().testTag(messagingEnvTag(envVar.key)),
            )
        }
        if (envVar.description.isNotEmpty()) {
            Text(envVar.description, style = MaterialTheme.typography.bodySmall, color = colors.muted)
        }
        envVar.url?.let { url ->
            TextButton(onClick = { settings.openValidatedExternalUrl(url) }) {
                Text(stringResource(R.string.settings_messaging_where_to_find), style = MaterialTheme.typography.bodySmall)
            }
        }
    }
}

/** An allowlist: its entries, each removable, and a field adding one or more (comma or space separated). */
@Composable
private fun AllowlistEditor(model: AppModel, platformId: String, key: String, state: SettingsMessagingState) {
    val messaging = model.settings.messaging
    var newEntry by rememberSaveable(platformId, key) { mutableStateOf("") }
    // Read through the state so the list follows each edit and each reload.
    val entries = remember(state.edits, state.platforms) { messaging.allowlistEntries(platformId, key) }
    val add = {
        messaging.addAllowlistEntry(platformId, key, newEntry)
        newEntry = ""
    }
    for (entry in entries) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(entry, style = MaterialTheme.typography.bodyMedium, fontFamily = FontFamily.Monospace, modifier = Modifier.weight(1f))
            IconButton(onClick = { messaging.removeAllowlistEntry(platformId, key, entry) }) {
                Icon(
                    Icons.Filled.Close,
                    contentDescription = stringResource(R.string.settings_messaging_remove_entry, entry),
                    tint = AngelosTheme.colors.danger,
                    modifier = Modifier.size(18.dp),
                )
            }
        }
    }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        OutlinedTextField(
            newEntry, { newEntry = it },
            placeholder = { Text(stringResource(R.string.settings_messaging_add_entry)) },
            singleLine = true,
            keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, imeAction = ImeAction.Done),
            keyboardActions = KeyboardActions(onDone = { if (newEntry.isNotBlank()) add() }),
            modifier = Modifier.weight(1f).testTag("settings-messaging-add-$key"),
        )
        TextButton(onClick = add, enabled = newEntry.isNotBlank(), modifier = Modifier.testTag("settings-messaging-add-$key-button")) {
            Text(stringResource(R.string.settings_messaging_add))
        }
    }
}

/**
 * Team Relay (`relay-link.tsx`): this platform reaches the agent through Team Relay's shared bot.
 * Linking gives a code to send the bot; the account shows here once the bot has it. The code is a
 * secret: it doesn't select, and it copies as sensitive.
 */
@Composable
private fun RelayGroup(model: AppModel, platform: MessagingPlatformInfo, state: SettingsMessagingState) {
    val settings = model.settings
    val messaging = settings.messaging
    val context = LocalContext.current
    MonoGroup(
        header = stringResource(R.string.settings_messaging_team_relay),
        note = stringResource(R.string.settings_messaging_relay_note, platform.name),
    ) {
        val links = state.relayLinks?.value
        if (links == null) {
            MonoLoadRow(state.relayLinks?.error) { messaging.launchLoad(force = true) }
            return@MonoGroup
        }
        if (links.managedBy == "portal") {
            MonoTextRow(stringResource(R.string.settings_messaging_relay_portal))
            links.portalUrl?.let { portal ->
                MonoDivider()
                MonoActionRow(stringResource(R.string.settings_messaging_open_portal), onClick = { settings.openValidatedExternalUrl(portal) })
            }
            return@MonoGroup
        }
        val accounts = links.platforms.filter { it.platform == platform.id }.flatMap { it.accounts }
        accounts.forEach { account ->
            MonoRow(
                title = account.displayName ?: account.username ?: account.platformUserId,
                subtitle = settingsDate(account.linkedAt)?.let { stringResource(R.string.settings_messaging_linked, it) },
                trailing = {
                    TextButton(
                        onClick = { messaging.requestUnlinkRelay(account) },
                        enabled = !state.relayBusy,
                        modifier = Modifier.testTag("settings-relay-unlink-${account.platformUserId}"),
                    ) { Text(stringResource(R.string.settings_messaging_unlink), color = AngelosTheme.colors.danger) }
                },
            )
            MonoDivider()
        }
        val active = state.activeRelayLink?.takeIf { it.platform == platform.id }
        if (active == null) {
            MonoActionRow(
                stringResource(if (state.relayBusy) R.string.settings_messaging_getting_code else R.string.settings_messaging_link_account),
                onClick = { messaging.launchStartRelayLink(platform.id) },
                enabled = !state.relayBusy,
                modifier = Modifier.testTag("settings-relay-link"),
            )
            return@MonoGroup
        }
        val messageLabel = stringResource(R.string.settings_messaging_copy_message)
        MonoRow(stringResource(R.string.settings_messaging_code), value = active.code.code, mono = true, modifier = Modifier.testTag("settings-relay-code"))
        MonoTextRow(active.code.command, mono = true)
        MonoActionRow(messageLabel, onClick = { copySensitiveToClipboard(context, messageLabel, active.code.command) })
        active.code.botUrl?.let(::safeExternalBrowserUrl)?.let { bot ->
            MonoDivider()
            MonoActionRow(stringResource(R.string.settings_messaging_open_bot), onClick = { openExternalLink(context, bot) })
        }
        settingsDate(active.code.expiresAt)?.let { expires ->
            MonoTextRow(stringResource(R.string.settings_messaging_waiting_for_bot, expires), muted = true)
        }
        MonoDivider()
        MonoActionRow(stringResource(R.string.settings_messaging_stop_waiting), onClick = messaging::dismissActiveRelayLink, destructive = true)
    }
}

/**
 * Telegram's QR setup (`AdminTelegramSetupSheet`, `telegram-qr-setup.tsx`): the gateway asks
 * BotFather for a new bot, Telegram confirms it, and Connect writes it into the gateway with the
 * people allowed to message it. A phone can't scan its own screen: Open in Telegram does it here.
 * Its window is `FLAG_SECURE` (the code is a pairing secret). Closing it, however it closes,
 * cancels the setup.
 */
@Composable
private fun TelegramSetupDialog(model: AppModel, state: SettingsMessagingState) {
    val messaging = model.settings.messaging
    val active = state.activeTelegramOnboarding
    var fullScreen by remember { mutableStateOf(false) }
    SecretDialog(onDismissRequest = messaging::launchCancelTelegramOnboarding, usePlatformDefaultWidth = false) {
        Surface(
            shape = MaterialTheme.shapes.large,
            color = AngelosTheme.colors.window,
            modifier = Modifier.fillMaxWidth(0.95f).testTag(TELEGRAM_SETUP_TAG),
        ) {
            Column(
                Modifier.verticalScroll(rememberScrollState()).padding(vertical = 20.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp),
            ) {
                Row(Modifier.padding(horizontal = 20.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text(stringResource(R.string.settings_messaging_telegram_setup), style = MaterialTheme.typography.titleLarge, modifier = Modifier.weight(1f))
                    TextButton(onClick = messaging::launchCancelTelegramOnboarding, modifier = Modifier.testTag("settings-telegram-cancel")) {
                        Text(stringResource(R.string.chat_cancel))
                    }
                }
                Column(Modifier.padding(horizontal = 6.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                    if (active != null) {
                        TelegramSetupActive(model, active, state, onFullScreen = { fullScreen = true })
                    } else {
                        TelegramSetupStart(model, state)
                    }
                }
            }
        }
    }
    if (fullScreen && active != null) {
        TelegramQrFullScreen(active.start.qrPayload) { fullScreen = false }
    }
}

/** Before a code: an optional bot name, and Get a QR Code. */
@Composable
private fun TelegramSetupStart(model: AppModel, state: SettingsMessagingState) {
    val messaging = model.settings.messaging
    var botName by rememberSaveable { mutableStateOf("") }
    MonoGroup(note = stringResource(R.string.settings_messaging_start_note)) {
        MonoField {
            OutlinedTextField(
                botName, { botName = it },
                label = { Text(stringResource(R.string.settings_messaging_bot_name)) },
                placeholder = { Text(stringResource(R.string.settings_optional)) },
                singleLine = true,
                modifier = Modifier.fillMaxWidth().testTag("settings-telegram-bot-name"),
            )
        }
        MonoDivider()
        MonoActionRow(
            stringResource(if (state.telegramOnboardingBusy) R.string.settings_messaging_starting else R.string.settings_messaging_get_qr),
            onClick = { messaging.launchStartTelegramOnboarding(botName) },
            enabled = !state.telegramOnboardingBusy,
            modifier = Modifier.testTag("settings-telegram-start"),
        )
    }
    state.error?.let { MonoBanner(it, null) }
}

/** A code under way: the QR, Telegram's status, who may message the bot, and Connect once Telegram confirms. */
@Composable
private fun TelegramSetupActive(model: AppModel, active: ActiveTelegramOnboarding, state: SettingsMessagingState, onFullScreen: () -> Unit) {
    val messaging = model.settings.messaging
    val context = LocalContext.current
    val colors = AngelosTheme.colors
    var userId by rememberSaveable { mutableStateOf("") }
    MonoGroup(note = stringResource(R.string.settings_messaging_scan_note)) {
        val description = stringResource(R.string.settings_messaging_qr_full_screen)
        Box(Modifier.fillMaxWidth().padding(16.dp), contentAlignment = Alignment.Center) {
            QrCodeImage(
                active.start.qrPayload,
                contentDescription = description,
                modifier = Modifier
                    .widthIn(max = 260.dp)
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(12.dp))
                    .background(Color.White)
                    .clickable(role = Role.Button, onClickLabel = description, onClick = onFullScreen)
                    .padding(10.dp)
                    .testTag("settings-telegram-qr"),
            )
        }
        // The gateway's link goes only to Telegram (its app or https), nothing else.
        telegramLink(active.start.deepLink)?.let { link ->
            MonoDivider()
            MonoActionRow(
                stringResource(R.string.settings_messaging_open_in_telegram),
                onClick = { openExternalLink(context, link) },
                icon = Icons.AutoMirrored.Filled.Send,
            )
        }
        settingsDate(active.start.expiresAt)?.let {
            MonoDivider()
            MonoTextRow(stringResource(R.string.settings_messaging_expires, it), muted = true)
        }
    }
    MonoGroup(header = stringResource(R.string.settings_messaging_status)) {
        MonoRow(
            stringResource(R.string.settings_messaging_telegram),
            value = when (active.status.status) {
                "waiting" -> stringResource(R.string.settings_messaging_status_waiting)
                "ready" -> stringResource(R.string.settings_messaging_status_ready)
                "expired" -> stringResource(R.string.settings_messaging_status_expired)
                else -> active.status.status.replaceFirstChar { it.uppercase() }
            },
            modifier = Modifier.testTag("settings-telegram-status"),
        )
        active.status.botUsername?.let {
            MonoDivider()
            MonoRow(stringResource(R.string.settings_messaging_bot), value = "@$it")
        }
        active.status.errorMessage?.takeIf { it.isNotEmpty() }?.let {
            MonoDivider()
            MonoTextRow(it, muted = true)
        }
        if (active.status.status == "expired") {
            MonoDivider()
            MonoActionRow(
                stringResource(R.string.settings_messaging_new_code),
                onClick = { messaging.launchStartTelegramOnboarding(active.botName) },
                enabled = !state.telegramOnboardingBusy,
                modifier = Modifier.testTag("settings-telegram-new-code"),
            )
        }
    }
    MonoGroup(header = stringResource(R.string.settings_messaging_who_can_message_it), note = stringResource(R.string.settings_messaging_user_ids_note)) {
        for (id in active.allowedUserIds) {
            Row(Modifier.padding(start = 14.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                Text(id, style = MaterialTheme.typography.bodyMedium, fontFamily = FontFamily.Monospace, modifier = Modifier.weight(1f))
                IconButton(onClick = { messaging.removeTelegramAllowedUserId(id) }) {
                    Icon(
                        Icons.Filled.Close,
                        contentDescription = stringResource(R.string.settings_messaging_remove_entry, id),
                        tint = colors.danger,
                        modifier = Modifier.size(18.dp),
                    )
                }
            }
            MonoDivider()
        }
        val add = {
            messaging.addTelegramAllowedUserId(userId)
            if (messaging.state.value.activeTelegramOnboarding?.validationError == null) userId = ""
        }
        MonoField {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(
                    userId, { userId = it },
                    placeholder = { Text(stringResource(R.string.settings_messaging_user_id)) },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number, imeAction = ImeAction.Done),
                    keyboardActions = KeyboardActions(onDone = { if (userId.isNotBlank()) add() }),
                    modifier = Modifier.weight(1f).testTag("settings-telegram-user-id"),
                )
                TextButton(onClick = add, enabled = userId.isNotBlank(), modifier = Modifier.testTag("settings-telegram-user-id-add")) {
                    Text(stringResource(R.string.settings_messaging_add))
                }
            }
        }
        active.validationError?.let { MonoTextRow(it, color = colors.danger) }
    }
    MonoGroup(note = stringResource(R.string.settings_messaging_connect_note)) {
        MonoActionRow(
            stringResource(if (active.busy) R.string.settings_messaging_connecting else R.string.settings_messaging_connect),
            onClick = messaging::launchApplyTelegramOnboarding,
            enabled = active.canApply,
            modifier = Modifier.testTag("settings-telegram-connect"),
        )
    }
}

/** The QR code alone, as large as the screen allows, on white, for another device to scan. Its window is `FLAG_SECURE`. */
@Composable
private fun TelegramQrFullScreen(payload: String, onDone: () -> Unit) {
    SecretDialog(onDismissRequest = onDone, usePlatformDefaultWidth = false) {
        Box(Modifier.fillMaxSize().background(Color.White).testTag(TELEGRAM_QR_FULL_TAG)) {
            QrCodeImage(
                payload,
                contentDescription = stringResource(R.string.settings_messaging_qr),
                modifier = Modifier.align(Alignment.Center).fillMaxWidth().padding(24.dp),
            )
            Button(onClick = onDone, modifier = Modifier.align(Alignment.TopEnd).padding(16.dp)) {
                Text(stringResource(R.string.action_done))
            }
        }
    }
}

/** The setup's deep link when it goes to Telegram (`tg:` or `https:`), else `null`. */
internal fun telegramLink(raw: String?): String? {
    val uri = raw?.let { runCatching { Uri.parse(it) }.getOrNull() } ?: return null
    return raw.takeIf { uri.scheme?.lowercase() in setOf("https", "tg") }
}

/** Opens a Telegram or validated web link in the app that handles it (Telegram, if installed), as iOS's `openURL`. */
private fun openExternalLink(context: Context, link: String) {
    val intent = Intent(Intent.ACTION_VIEW, Uri.parse(link)).addCategory(Intent.CATEGORY_BROWSABLE)
    if (context !is android.app.Activity) intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    try {
        context.startActivity(intent)
    } catch (_: ActivityNotFoundException) {
        // No app takes it: nothing to open.
    }
}
