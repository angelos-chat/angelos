package tech.route.angelos.android.ui

import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ArrowDropDown
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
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
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.ConfigFieldSchema
import tech.route.angelos.android.core.EnvVarEntry
import tech.route.angelos.android.core.OAuthProviderInfo
import tech.route.angelos.android.core.configEffectiveShowReasoning
import tech.route.angelos.android.core.configGetNestedJson
import tech.route.angelos.android.designsystem.EmptyState
import tech.route.angelos.android.designsystem.AngelosAlertDialog
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.CustomEndpointDraft
import tech.route.angelos.android.model.DesktopConfigSections
import tech.route.angelos.android.model.FallbackModelRow
import tech.route.angelos.android.model.LoadState
import tech.route.angelos.android.model.SettingsConfirmation
import tech.route.angelos.android.model.SettingsCuratorState
import tech.route.angelos.android.model.SettingsJson
import tech.route.angelos.android.model.VaultAddDraft
import tech.route.angelos.android.platform.SecretAlertDialog
import tech.route.angelos.android.platform.SecretDialog
import tech.route.angelos.android.platform.SecureWindow
import tech.route.angelos.android.platform.copySensitiveToClipboard
import tech.route.angelos.android.platform.copyToClipboard
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** Test tag on every field that takes a secret; each one holds `FLAG_SECURE` on its window. */
const val SECRET_FIELD_TAG = "settings-secret-field"

/** Test tag on a revealed secret value. */
const val REVEALED_SECRET_TAG = "settings-revealed-secret"

/** The largest config file import reads (a config is a few KiB). */
private const val MAX_IMPORT_BYTES = 1 shl 20

// MARK: - Shared pieces

/**
 * A secret input: masked, no suggestions or autocorrect, and `FLAG_SECURE` on the activity window
 * while it is shown (in a dialog, the [SecretDialog]'s own `SecureOn` covers it). Its value lives in the model's draft, which clears on submit, cancel, pane leave,
 * scope switch and closing Settings.
 */
@Composable
fun SecretTextField(
    value: String,
    onValueChange: (String) -> Unit,
    label: String,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    onDone: (() -> Unit)? = null,
) {
    SecureWindow()
    NoPersonalizedLearning {
        OutlinedTextField(
            value = value,
            onValueChange = onValueChange,
            label = { Text(label) },
            singleLine = true,
            enabled = enabled,
            visualTransformation = PasswordVisualTransformation(),
            keyboardOptions = KeyboardOptions(
                keyboardType = KeyboardType.Password,
                autoCorrectEnabled = false,
                imeAction = if (onDone != null) ImeAction.Done else ImeAction.Default,
            ),
            keyboardActions = KeyboardActions(onDone = { onDone?.invoke() }),
            modifier = modifier.testTag(SECRET_FIELD_TAG),
        )
    }
}

/**
 * "Applies to": the gateway profile a scoped sub-page's panes read and write, chosen once at the
 * top of the page (`SettingsScopeHeaderBar`). Nothing shows until a gateway is connected.
 */
@Composable
internal fun SettingsScopeBar(model: AppModel, modifier: Modifier = Modifier, gatewayOnly: Boolean = false) {
    val settings = model.settings
    val shell by settings.shell.collectAsStateWithLifecycle()
    // The options follow connections and each gateway's profile list.
    model.connections.collectAsStateWithLifecycle().value
    model.chat.recent.collectAsStateWithLifecycle().value
    val options = settings.scopeOptions
    if (options.isEmpty()) return
    if (gatewayOnly) {
        // A page over every profile of one gateway (Profiles) picks only the gateway (`AdminGatewaySection`).
        val gateways = settings.gatewayOptions
        SelectorField(
            label = stringResource(R.string.settings_scope_gateway),
            options = gateways,
            selected = gateways.firstOrNull { it.first == shell.scope?.gatewayId } ?: gateways.first(),
            optionLabel = { it.second },
            onSelect = { settings.selectGateway(it.first) },
            modifier = modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
            fieldTag = "settings-scope-picker",
        )
        return
    }
    // Build 6's selector, as Capabilities' "Profile".
    SelectorField(
        label = "Applies to",
        options = options,
        selected = options.firstOrNull { it.scope == shell.scope } ?: options.first(),
        optionLabel = { it.label },
        onSelect = { settings.selectScope(it.scope) },
        modifier = modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
        fieldTag = "settings-scope-picker",
    )
}

/**
 * A scoped pane's own header, hosted in a sub-page section: its refresh, or a spinner while it
 * reads. The section header above names the pane, and [SettingsScopeBar] picks the profile.
 */
@Composable
internal fun SettingsScopeHeader(busy: Boolean, onRefresh: () -> Unit) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.End,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp),
    ) {
        if (busy) {
            CircularProgressIndicator(modifier = Modifier.padding(14.dp).size(20.dp), strokeWidth = 2.dp)
        } else {
            IconButton(onClick = onRefresh) { Icon(Icons.Filled.Refresh, contentDescription = "Refresh") }
        }
    }
}

@Composable
private fun SettingsBanner(error: String?, notice: String?) {
    if (error != null) {
        Text(
            error,
            color = MaterialTheme.colorScheme.error,
            style = MaterialTheme.typography.bodyMedium,
            modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 6.dp),
        )
    } else if (notice != null) {
        Text(
            notice,
            color = MaterialTheme.colorScheme.primary,
            style = MaterialTheme.typography.bodyMedium,
            modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 6.dp),
        )
    }
}

@Composable
internal fun NoConnectedGateway(what: String, modifier: Modifier = Modifier) {
    Box(modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        EmptyState(icon = Icons.Filled.Warning, text = "No connected gateway. Connect one under Gateways to manage $what.")
    }
}

@Composable
internal fun ConfirmDialog(
    title: String,
    message: String?,
    confirmLabel: String,
    destructive: Boolean = true,
    onConfirm: () -> Unit,
    onDismiss: () -> Unit,
) {
    AngelosAlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(title) },
        text = message?.let { { Text(it) } },
        confirmButton = {
            Button(
                onClick = onConfirm,
                colors = if (destructive) {
                    ButtonDefaults.buttonColors(
                        containerColor = MaterialTheme.colorScheme.error,
                        contentColor = MaterialTheme.colorScheme.onError,
                    )
                } else {
                    ButtonDefaults.buttonColors()
                },
            ) { Text(confirmLabel) }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Cancel") } },
    )
}

@Composable
private fun SectionCard(title: String, content: @Composable ColumnScope.() -> Unit) {
    OutlinedCard(modifier = Modifier.fillMaxWidth()) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(title, style = MaterialTheme.typography.titleSmall)
            content()
        }
    }
}

/**
 * One value of a fixed list (an enum setting, the API mode, a vault item's kind): Build 6's
 * selector. A value outside the list still shows as it is.
 */
@Composable
private fun OptionPicker(
    label: String,
    selected: String,
    options: List<Pair<String, String>>,
    onSelect: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val labels = remember(options) { options.toMap() }
    SelectorField(
        label = label,
        options = options.map { it.first },
        selected = selected,
        optionLabel = { labels[it] ?: it },
        onSelect = onSelect,
        modifier = modifier.fillMaxWidth(),
    )
}

/** "Pick": a suggestion for the free-text field beside it, from a menu (a different pattern than a selector). */
@Composable
private fun SuggestionPicker(
    label: String,
    selected: String,
    options: List<Pair<String, String>>,
    onSelect: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    var expanded by remember { mutableStateOf(false) }
    Box(modifier) {
        OutlinedButton(onClick = { expanded = true }) {
            Text("$label: ${options.firstOrNull { it.first == selected }?.second ?: selected}")
            Icon(Icons.Filled.ArrowDropDown, contentDescription = null)
        }
        DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
            for ((value, text) in options) {
                DropdownMenuItem(text = { Text(text) }, onClick = {
                    expanded = false
                    onSelect(value)
                })
            }
        }
    }
}

// MARK: - Configuration editor

@Composable
internal fun SettingsConfigPane(model: AppModel, sectionId: String, modifier: Modifier = Modifier) {
    val settings = model.settings
    val config = settings.config
    val state by config.state.collectAsStateWithLifecycle()
    val shell by settings.shell.collectAsStateWithLifecycle()
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    LaunchedEffect(shell.scope, sectionId) { config.load() }

    val importPicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri: Uri? ->
        if (uri == null) return@rememberLauncherForActivityResult
        scope.launch {
            val text = withContext(Dispatchers.IO) {
                runCatching {
                    context.contentResolver.openInputStream(uri)?.use { stream ->
                        val bytes = stream.readNBytes(MAX_IMPORT_BYTES + 1)
                        if (bytes.size > MAX_IMPORT_BYTES) error("The file is larger than a configuration can be.")
                        String(bytes, Charsets.UTF_8)
                    } ?: error("The file could not be opened.")
                }
            }
            text.fold(onSuccess = config::importJson, onFailure = { config.importFailed(it.message ?: "unreadable file") })
        }
    }

    state.confirmation?.let { pending ->
        ConfirmDialog(
            title = pending.title,
            message = pending.message,
            confirmLabel = pending.confirmLabel,
            destructive = pending.isDestructive,
            onConfirm = { config.launchConfirm(pending) },
            onDismiss = config::cancelConfirmation,
        )
    }

    Column(modifier) {
        SettingsScopeHeader(state.saving || state.document?.isLoading == true) { config.launchLoad(force = true) }
        if (settings.scopeOptions.isEmpty()) {
            NoConnectedGateway("its configuration")
            return@Column
        }
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp),
        ) {
            OutlinedTextField(
                value = shell.searchQuery,
                onValueChange = settings::setSearchQuery,
                label = { Text("Filter settings") },
                singleLine = true,
                modifier = Modifier.weight(1f),
            )
            if (state.hasUnsavedChanges) {
                TextButton(onClick = config::discardChanges, enabled = !state.saving) { Text("Discard") }
                Button(onClick = { config.launchSave() }, enabled = !state.saving) { Text(if (state.saving) "Saving…" else "Save") }
            }
            var menu by remember { mutableStateOf(false) }
            Box {
                IconButton(onClick = { menu = true }) { Icon(Icons.Filled.MoreVert, contentDescription = "Configuration actions") }
                DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                    DropdownMenuItem(text = { Text("Export Configuration…") }, enabled = shell.scope != null, onClick = {
                        menu = false
                        config.requestExport()
                    })
                    DropdownMenuItem(text = { Text("Import Configuration…") }, enabled = shell.scope != null, onClick = {
                        menu = false
                        importPicker.launch(arrayOf("application/json", "text/plain", "*/*"))
                    })
                    DropdownMenuItem(text = { Text("Reset to Defaults…") }, enabled = shell.scope != null, onClick = {
                        menu = false
                        config.requestResetToDefaults()
                    })
                }
            }
        }
        SettingsBanner(state.error.takeIf { state.document?.value != null }, state.notice)
        when {
            state.document?.value == null && state.error != null -> Column(
                Modifier.fillMaxWidth().padding(24.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text("Configuration Unavailable", style = MaterialTheme.typography.titleMedium)
                Text(state.error.orEmpty(), color = MaterialTheme.colorScheme.error)
                Button(onClick = { config.launchLoad(force = true) }) { Text("Retry") }
            }
            state.draftJson == null -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
            else -> {
                val fields = config.visibleFields(sectionId)
                Column(
                    Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    if (fields.isEmpty()) {
                        Text("No settings in this section match.", color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                    val draft = state.draftJson.orEmpty()
                    for (field in fields) {
                        ConfigFieldRow(field, draft, shell.scope?.id.orEmpty(), config::updateField)
                    }
                }
            }
        }
    }
}

@Composable
private fun ConfigFieldRow(field: ConfigFieldSchema, draftJson: String, scopeId: String, update: (String, String) -> Unit) {
    val label = DesktopConfigSections.displayLabel(field.key)
    val raw = configGetNestedJson(draftJson, field.key)
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        val options = DesktopConfigSections.enumOptions(field, DesktopConfigSections.decodedString(raw), draftJson)
        when {
            field.key == "fallback_providers" -> FallbackModelsEditor(raw, scopeId) { update(field.key, it) }
            field.fieldType == "boolean" -> Row(verticalAlignment = Alignment.CenterVertically) {
                Text(label, modifier = Modifier.weight(1f))
                val checked = if (field.key == "display.show_reasoning") {
                    configEffectiveShowReasoning(draftJson)
                } else {
                    SettingsJson.parseOrNull(raw) as? Boolean ?: false
                }
                Switch(checked = checked, onCheckedChange = { update(field.key, SettingsJson.write(it)) })
            }
            options != null -> {
                val current = DesktopConfigSections.decodedString(raw).orEmpty()
                val labelled = options.map { it to optionDisplayLabel(field.key, it) }
                if (field.key in DesktopConfigSections.freeInputKeys || field.searchable) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        OutlinedTextField(
                            value = current,
                            onValueChange = { update(field.key, SettingsJson.string(it)) },
                            label = { Text(label) },
                            placeholder = { Text("Not set") },
                            singleLine = true,
                            modifier = Modifier.weight(1f),
                        )
                        if (options.isNotEmpty()) {
                            SuggestionPicker("Pick", current, labelled, { update(field.key, SettingsJson.string(it)) })
                        }
                    }
                } else {
                    OptionPicker(label, current, labelled, { update(field.key, SettingsJson.string(it)) })
                }
            }
            field.fieldType == "number" -> CommitOnLeaveField(label, raw?.trim().orEmpty(), KeyboardType.Decimal) { text ->
                val trimmed = text.trim()
                val json = when {
                    trimmed.isEmpty() -> "0"
                    trimmed.toLongOrNull() != null -> trimmed.toLong().toString()
                    trimmed.toDoubleOrNull()?.isFinite() == true -> trimmed.toDouble().toString()
                    else -> null
                }
                json?.let { update(field.key, it) }
            }
            field.fieldType == "list" -> {
                val stored = (SettingsJson.parseOrNull(raw) as? List<*>)?.joinToString(", ") { it?.toString().orEmpty() }.orEmpty()
                CommitOnLeaveField("$label (comma-separated)", stored, KeyboardType.Text) { text ->
                    update(field.key, SettingsJson.write(text.split(',').map { it.trim() }.filter { it.isNotEmpty() }))
                }
            }
            else -> OutlinedTextField(
                value = DesktopConfigSections.decodedString(raw).orEmpty(),
                onValueChange = { update(field.key, SettingsJson.string(it)) },
                label = { Text(label) },
                singleLine = true,
                modifier = Modifier.fillMaxWidth(),
            )
        }
        field.description?.takeIf { it.isNotEmpty() }?.let {
            Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

private fun optionDisplayLabel(key: String, option: String): String = if (option.isNotEmpty()) {
    option
} else {
    when (key) {
        "display.personality" -> "None"
        "memory.provider" -> "Built-in only"
        "timezone" -> "System default"
        else -> "(none)"
    }
}

/** A field that keeps what is typed until it loses focus or Done is pressed (numbers, lists). */
@Composable
private fun CommitOnLeaveField(label: String, stored: String, keyboard: KeyboardType, apply: (String) -> Unit) {
    var text by remember(stored) { mutableStateOf(stored) }
    var focused by remember { mutableStateOf(false) }
    OutlinedTextField(
        value = text,
        onValueChange = { text = it },
        label = { Text(label) },
        singleLine = true,
        keyboardOptions = KeyboardOptions(keyboardType = keyboard, imeAction = ImeAction.Done),
        keyboardActions = KeyboardActions(onDone = { if (text != stored) apply(text) }),
        modifier = Modifier.fillMaxWidth().onFocusChanged {
            if (focused && !it.isFocused && text != stored) apply(text)
            focused = it.isFocused
        },
    )
}

/** `fallback-models-field.tsx`: provider/model rows; only complete rows are written. */
@Composable
private fun FallbackModelsEditor(valueJson: String?, scopeId: String, save: (String) -> Unit) {
    var rows by remember(scopeId) { mutableStateOf(DesktopConfigSections.fallbackRows(valueJson)) }
    LaunchedEffect(valueJson) {
        // Follow outside changes (discard, reload); the draft's own echo leaves half-filled rows alone.
        val echoed = DesktopConfigSections.fallbackRows(valueJson)
        if (DesktopConfigSections.fallbackValueJson(echoed) != DesktopConfigSections.fallbackValueJson(rows)) rows = echoed
    }
    fun change(next: List<FallbackModelRow>) {
        rows = next
        save(DesktopConfigSections.fallbackValueJson(next))
    }
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(DesktopConfigSections.displayLabel("fallback_providers"))
        rows.forEachIndexed { index, row ->
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
                OutlinedTextField(
                    value = row.provider,
                    onValueChange = { v -> change(rows.mapIndexed { i, r -> if (i == index) r.copy(provider = v) else r }) },
                    label = { Text("Provider") },
                    singleLine = true,
                    modifier = Modifier.weight(1f),
                )
                OutlinedTextField(
                    value = row.model,
                    onValueChange = { v -> change(rows.mapIndexed { i, r -> if (i == index) r.copy(model = v) else r }) },
                    label = { Text("Model") },
                    singleLine = true,
                    modifier = Modifier.weight(1f),
                )
                TextButton(onClick = { change(rows.filterIndexed { i, _ -> i != index }) }) { Text("Remove") }
            }
        }
        TextButton(onClick = { rows = rows + FallbackModelRow() }) { Text("Add Fallback Model") }
    }
}

// MARK: - Providers & OAuth, Custom Endpoints

@Composable
internal fun SettingsProvidersPane(model: AppModel, modifier: Modifier = Modifier) {
    SecureWindow()
    val settings = model.settings
    val providers = settings.providers
    val state by providers.state.collectAsStateWithLifecycle()
    val shell by settings.shell.collectAsStateWithLifecycle()
    val context = LocalContext.current
    LaunchedEffect(shell.scope) { providers.loadProviders(force = true) }

    state.pendingOAuthDisconnect?.let { provider ->
        ConfirmDialog(
            title = "Disconnect ${provider.name}?",
            message = "Remove stored Hermes OAuth credentials for ${provider.name}?",
            confirmLabel = "Disconnect",
            onConfirm = { providers.launchConfirmDisconnectOAuth(provider) },
            onDismiss = providers::cancelDisconnectOAuth,
        )
    }
    state.manualOAuthDisconnect?.let { manual ->
        AngelosAlertDialog(
            onDismissRequest = providers::dismissManualDisconnect,
            title = { Text("Disconnect ${manual.providerName}") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text("This sign-in is managed outside Hermes, so the app can't remove it. Run this on the gateway's host:")
                    manual.command?.let { Text(it, fontFamily = FontFamily.Monospace, fontWeight = FontWeight.SemiBold) }
                    manual.hint?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
                }
            },
            confirmButton = {
                manual.command?.let { command ->
                    TextButton(onClick = { copyToClipboard(context, "Command", command) }) { Text("Copy Command") }
                }
            },
            dismissButton = { TextButton(onClick = providers::dismissManualDisconnect) { Text("Done") } },
        )
    }
    state.pendingEndpointDelete?.let { endpoint ->
        ConfirmDialog(
            title = "Delete custom endpoint '${endpoint.name}'?",
            message = null,
            confirmLabel = "Delete Endpoint",
            onConfirm = { providers.launchConfirmDeleteCustomEndpoint(endpoint) },
            onDismiss = providers::cancelDeleteCustomEndpoint,
        )
    }

    Column(modifier) {
        SettingsScopeHeader(state.busy) { providers.launchLoadProviders(force = true) }
        if (settings.scopeOptions.isEmpty()) {
            NoConnectedGateway("providers and OAuth")
            return@Column
        }
        SettingsBanner(state.error, state.notice)
        Column(
            Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            SectionCard("OAuth & External Accounts") {
                state.activeOAuth?.let { active ->
                    Card(Modifier.fillMaxWidth()) {
                        Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text("Signing in to ${active.providerName} (${active.status})", fontWeight = FontWeight.Medium)
                            active.session.userCode?.takeIf { it.isNotEmpty() }?.let { code ->
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    Text("Verification code: $code", fontFamily = FontFamily.Monospace, modifier = Modifier.weight(1f))
                                    TextButton(onClick = { copyToClipboard(context, "Verification code", code) }) { Text("Copy") }
                                }
                            }
                            if (active.session.flow == "pkce") {
                                SecretTextField(
                                    value = state.pkceCode,
                                    onValueChange = providers::setPkceCode,
                                    label = "Paste authorization code",
                                    enabled = !active.submittingCode,
                                    onDone = { providers.launchSubmitPkceCode() },
                                    modifier = Modifier.fillMaxWidth(),
                                )
                            }
                            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                if (active.session.authUrl != null || active.session.verificationUrl != null) {
                                    OutlinedButton(onClick = { providers.reopenOAuthBrowser() }) { Text("Open Sign-In Page") }
                                }
                                if (active.session.flow == "pkce") {
                                    Button(
                                        onClick = { providers.launchSubmitPkceCode() },
                                        enabled = state.pkceCode.isNotBlank() && !active.submittingCode,
                                    ) { Text("Submit Code") }
                                }
                                TextButton(onClick = { providers.launchCancelActiveOAuth() }) { Text("Stop Waiting") }
                            }
                        }
                    }
                }
                if (providers.nousFreeTier == true) {
                    Text("Nous Portal: free-tier account.", style = MaterialTheme.typography.bodySmall)
                }
                val list = state.oauthProviders
                when {
                    list?.value != null -> for (provider in list.value.orEmpty()) {
                        OAuthProviderRow(provider, busy = state.busy || state.activeOAuth != null, settings = model.settings)
                        HorizontalDivider()
                    }
                    list?.error != null -> Text(list.error.orEmpty(), color = MaterialTheme.colorScheme.error)
                    else -> CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                }
            }
            CustomEndpointsSection(model, state.endpointDraft)
        }
    }
}

@Composable
private fun OAuthProviderRow(provider: OAuthProviderInfo, busy: Boolean, settings: tech.route.angelos.android.model.SettingsController) {
    val providers = settings.providers
    Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth()) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(provider.name, fontWeight = FontWeight.Medium)
                Text(
                    if (provider.status.loggedIn) "Connected" else "Not signed in",
                    style = MaterialTheme.typography.labelSmall,
                    color = if (provider.status.loggedIn) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            provider.status.tokenPreview?.takeIf { it.isNotEmpty() }?.let {
                Text("Token: $it", fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodySmall)
            }
            if (provider.flow == "external" && provider.cliCommand.isNotEmpty()) {
                Text("CLI managed: ${provider.cliCommand}", style = MaterialTheme.typography.bodySmall)
            } else if (!provider.disconnectable) {
                provider.disconnectHint?.takeIf { it.isNotEmpty() }?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
            }
        }
        provider.docsUrl?.let { docs -> TextButton(onClick = { settings.openValidatedExternalUrl(docs) }) { Text("Docs") } }
        when {
            provider.status.loggedIn && (provider.disconnectable || provider.disconnectCommand != null || provider.flow == "external") ->
                TextButton(onClick = { providers.requestDisconnectOAuth(provider) }, enabled = !busy) { Text("Disconnect…") }
            provider.flow != "external" ->
                Button(onClick = { providers.launchStartOAuthSignIn(provider) }, enabled = !busy) { Text("Sign In") }
        }
    }
}

@Composable
private fun CustomEndpointsSection(model: AppModel, draft: CustomEndpointDraft) {
    val providers = model.settings.providers
    val state by providers.state.collectAsStateWithLifecycle()
    SectionCard("Custom Endpoints") {
        val endpoints = state.customEndpoints?.value
        if (endpoints.isNullOrEmpty()) {
            Text("No custom endpoints configured.", color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        for (endpoint in endpoints.orEmpty()) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text(endpoint.name, fontWeight = FontWeight.Medium)
                        if (endpoint.isCurrent) Text("Current", color = MaterialTheme.colorScheme.primary, style = MaterialTheme.typography.labelSmall)
                    }
                    Text("${endpoint.baseUrl} • ${endpoint.model}", style = MaterialTheme.typography.bodySmall)
                    endpoint.apiKeyPreview?.let { Text("Key: $it", fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodySmall) }
                }
                if (!endpoint.isCurrent) {
                    TextButton(onClick = { providers.launchActivateCustomEndpoint(endpoint.id) }, enabled = !state.busy) { Text("Activate") }
                }
                TextButton(onClick = { providers.editCustomEndpoint(endpoint) }) { Text("Edit") }
                TextButton(onClick = { providers.requestDeleteCustomEndpoint(endpoint) }, enabled = !state.busy) { Text("Delete") }
            }
            HorizontalDivider()
        }
        Text(if (draft.id.isEmpty()) "Add Endpoint" else "Edit '${draft.name}'", style = MaterialTheme.typography.labelLarge)
        OutlinedTextField(draft.name, { v -> providers.updateEndpointDraft { it.copy(name = v) } }, label = { Text("Name") }, singleLine = true, modifier = Modifier.fillMaxWidth())
        OutlinedTextField(
            draft.baseUrl, { v -> providers.updateEndpointDraft { it.copy(baseUrl = v) } },
            label = { Text("Base URL") }, singleLine = true,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri), modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(draft.model, { v -> providers.updateEndpointDraft { it.copy(model = v) } }, label = { Text("Model") }, singleLine = true, modifier = Modifier.fillMaxWidth())
        SecretTextField(
            value = draft.apiKey,
            onValueChange = { v -> providers.updateEndpointDraft { it.copy(apiKey = v) } },
            label = if (draft.id.isEmpty()) "API key" else "API key (leave blank to keep existing)",
            modifier = Modifier.fillMaxWidth(),
        )
        OptionPicker("API mode", draft.apiMode, CustomEndpointDraft.apiModes, { v -> providers.updateEndpointDraft { it.copy(apiMode = v) } })
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text("Make default", modifier = Modifier.weight(1f))
            Switch(checked = draft.makeDefault, onCheckedChange = { v -> providers.updateEndpointDraft { it.copy(makeDefault = v) } })
        }
        state.endpointValidation?.let {
            Text(it.message, color = if (it.ok) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
        }
        val canSubmit = draft.name.isNotBlank() && draft.baseUrl.isNotBlank() && !state.busy
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            OutlinedButton(onClick = { providers.launchValidateEndpointDraft() }, enabled = canSubmit) { Text("Probe") }
            Button(onClick = { providers.launchSaveCustomEndpointDraft() }, enabled = canSubmit) { Text("Save") }
            TextButton(onClick = providers::cancelEndpointDraft) { Text("Cancel") }
        }
    }
}

// MARK: - API Keys & Env

@Composable
internal fun SettingsKeysPane(model: AppModel, modifier: Modifier = Modifier) {
    SecureWindow()
    val settings = model.settings
    val providers = settings.providers
    val state by providers.state.collectAsStateWithLifecycle()
    val shell by settings.shell.collectAsStateWithLifecycle()
    LaunchedEffect(shell.scope) { providers.loadKeys(force = true) }
    var search by remember { mutableStateOf("") }

    state.pendingEnvDelete?.let { entry ->
        ConfirmDialog(
            title = "Remove ${entry.key}?",
            message = "Removes the credential from this profile's .env file on the gateway.",
            confirmLabel = "Remove",
            onConfirm = { providers.launchConfirmDeleteEnvVar(entry) },
            onDismiss = providers::cancelDeleteEnvVar,
        )
    }

    Column(modifier) {
        SettingsScopeHeader(state.busy || state.envEntries?.isLoading == true) {
            providers.launchLoadKeys(force = true)
        }
        if (settings.scopeOptions.isEmpty()) {
            NoConnectedGateway("API keys")
            return@Column
        }
        SettingsBanner(state.error, state.notice)
        Column(
            Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            OutlinedTextField(search, { search = it }, label = { Text("Search environment keys") }, singleLine = true, modifier = Modifier.fillMaxWidth())
            state.providerValidation?.let {
                Text(it.message, color = if (it.ok) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
            }
            val entries = state.envEntries
            when {
                entries?.value != null -> {
                    val q = search.trim().lowercase()
                    val filtered = entries.value.orEmpty().filter {
                        q.isEmpty() || it.key.lowercase().contains(q) || it.description.lowercase().contains(q)
                    }
                    for (entry in filtered) {
                        EnvRow(model, entry)
                        HorizontalDivider()
                    }
                }
                entries?.error != null -> Text(entries.error.orEmpty(), color = MaterialTheme.colorScheme.error)
                else -> CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
            }
            SectionCard("Add Custom Environment Variable") {
                OutlinedTextField(
                    state.customEnvKey, providers::setCustomEnvKey, label = { Text("KEY_NAME") }, singleLine = true,
                    keyboardOptions = KeyboardOptions(autoCorrectEnabled = false), modifier = Modifier.fillMaxWidth(),
                )
                SecretTextField(state.customEnvValue, providers::setCustomEnvValue, "Secret value", Modifier.fillMaxWidth())
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Button(
                        onClick = { providers.launchSubmitCustomEnv() },
                        enabled = state.customEnvKey.isNotBlank() && state.customEnvValue.isNotEmpty() && !state.busy,
                    ) { Text("Save Key") }
                    TextButton(onClick = providers::cancelCustomEnv) { Text("Clear") }
                }
            }
        }
    }
}

@Composable
private fun EnvRow(model: AppModel, entry: EnvVarEntry) {
    val providers = model.settings.providers
    val state by providers.state.collectAsStateWithLifecycle()
    val context = LocalContext.current
    val editing = state.editingEnvKey == entry.key
    val revealed = state.revealedSecrets[entry.key]
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Row(verticalAlignment = Alignment.Top) {
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(entry.key, fontFamily = FontFamily.Monospace, fontWeight = FontWeight.Medium)
                    Text(
                        if (entry.isSet) "Set" else "Unset",
                        style = MaterialTheme.typography.labelSmall,
                        color = if (entry.isSet) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    if (entry.channelManaged) Text("Messaging-managed", style = MaterialTheme.typography.labelSmall)
                }
                if (entry.description.isNotEmpty()) Text(entry.description, style = MaterialTheme.typography.bodySmall)
                if (revealed != null) {
                    Text(revealed, fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodySmall, modifier = Modifier.testTag(REVEALED_SECRET_TAG))
                } else {
                    entry.redactedValue?.takeIf { it.isNotEmpty() }?.let {
                        Text(it, fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
            }
        }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            if (revealed != null) {
                TextButton(onClick = { providers.hideEnvSecret(entry.key) }) { Text("Hide") }
                TextButton(onClick = { copySensitiveToClipboard(context, entry.key, revealed) }) { Text("Copy") }
            } else if (entry.isSet) {
                TextButton(onClick = { providers.launchRevealEnvSecret(entry.key) }, enabled = state.revealBusyKey != entry.key) { Text("Reveal") }
            }
            TextButton(onClick = { providers.toggleEditingEnv(entry.key) }) { Text(if (editing) "Close" else "Update") }
            if (entry.isSet && !entry.channelManaged) {
                TextButton(onClick = { providers.requestDeleteEnvVar(entry) }, enabled = !state.busy) { Text("Clear") }
            }
        }
        if (editing) {
            if (entry.isPassword) {
                SecretTextField(state.editingEnvValue, providers::setEditingEnvValue, "Enter new value for ${entry.key}", Modifier.fillMaxWidth())
            } else {
                OutlinedTextField(
                    state.editingEnvValue, providers::setEditingEnvValue, label = { Text("Enter value for ${entry.key}") },
                    singleLine = true, modifier = Modifier.fillMaxWidth(),
                )
            }
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedButton(onClick = { providers.launchValidateEditingEnv(entry.key) }, enabled = state.editingEnvValue.isNotEmpty() && !state.busy) {
                    Text("Verify")
                }
                Button(onClick = { providers.launchSubmitEditingEnv(entry) }, enabled = state.editingEnvValue.isNotEmpty() && !state.busy) { Text("Save") }
                TextButton(onClick = providers::cancelEditingEnv) { Text("Cancel") }
            }
        }
    }
}

// MARK: - Vault

@Composable
internal fun SettingsVaultPane(model: AppModel, modifier: Modifier = Modifier) {
    SecureWindow()
    val settings = model.settings
    val vault = settings.vault
    val state by vault.state.collectAsStateWithLifecycle()
    val shell by settings.shell.collectAsStateWithLifecycle()
    LaunchedEffect(shell.scope) { vault.load() }

    state.removeConfirmationTarget?.let { item ->
        ConfirmDialog(
            title = "Remove Vault Credential?",
            message = "Remove \"${item.label}\" (${item.kind}) from the gateway's vault? This cannot be undone.",
            confirmLabel = "Remove",
            onConfirm = { vault.launchExecuteRemove(item) },
            onDismiss = vault::cancelRemove,
        )
    }
    state.unlockTargetName?.let { target ->
        val source = state.sources.firstOrNull { it.name == target }
        SecretAlertDialog(
            onDismissRequest = vault::cancelUnlock,
            title = { Text("Unlock ${source?.displayName ?: target}") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    SecretTextField(state.unlockPassword, vault::setUnlockPassword, "Master password", Modifier.fillMaxWidth(), onDone = { vault.launchSubmitUnlock() })
                    state.unlockError?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                }
            },
            confirmButton = { Button(onClick = { vault.launchSubmitUnlock() }, enabled = !state.busy) { Text("Unlock") } },
            dismissButton = { TextButton(onClick = vault::cancelUnlock) { Text("Cancel") } },
        )
    }
    if (state.isAddFormPresented) VaultAddDialog(model)

    Column(modifier) {
        SettingsScopeHeader(state.busy || state.items?.isLoading == true) { vault.launchLoad() }
        if (settings.scopeOptions.isEmpty()) {
            NoConnectedGateway("the credential vault")
            return@Column
        }
        SettingsBanner(state.error, state.notice)
        Column(
            Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            SectionCard("Credential Sources") {
                if (state.sources.isEmpty()) Text("No credential vault sources reported by this gateway.", style = MaterialTheme.typography.bodySmall)
                for (source in state.sources) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Column(Modifier.weight(1f)) {
                            Text(source.displayName, fontWeight = FontWeight.Medium)
                            Text(
                                when {
                                    !source.installed -> "Not installed"
                                    source.needsUnlock && source.unlocked -> "Unlocked"
                                    source.needsUnlock -> "Locked"
                                    else -> source.name
                                },
                                style = MaterialTheme.typography.bodySmall,
                            )
                        }
                        if (source.installed && source.needsUnlock && source.enabled) {
                            if (source.unlocked) {
                                TextButton(onClick = { vault.launchLockSource(source.name) }, enabled = !state.busy) { Text("Lock") }
                            } else {
                                TextButton(onClick = { vault.beginUnlock(source) }, enabled = !state.busy) { Text("Unlock…") }
                            }
                        }
                        Switch(
                            checked = source.enabled,
                            onCheckedChange = { vault.launchToggleSource(source, it) },
                            enabled = !state.busy && (source.installed || source.enabled),
                        )
                    }
                }
                if (state.sources.any { it.needsUnlock && it.unlocked }) {
                    TextButton(onClick = { vault.launchLockSource(null) }, enabled = !state.busy) { Text("Lock All") }
                }
            }
            SectionCard("Stored Items") {
                val items = state.items
                when {
                    items?.value != null -> {
                        if (items.value.orEmpty().isEmpty()) Text("No stored credentials.", style = MaterialTheme.typography.bodySmall)
                        for (item in items.value.orEmpty()) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Column(Modifier.weight(1f)) {
                                    Text(item.label, fontWeight = FontWeight.Medium)
                                    Text(
                                        listOfNotNull(item.kind, item.identifier, item.origin, if (item.hasOtp) "OTP" else null).joinToString(" · "),
                                        style = MaterialTheme.typography.bodySmall,
                                    )
                                }
                                TextButton(onClick = { vault.requestRemove(item) }, enabled = !state.busy) { Text("Remove") }
                            }
                        }
                    }
                    items?.error != null -> Text(items.error.orEmpty(), color = MaterialTheme.colorScheme.error)
                    else -> CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                }
                Button(onClick = vault::presentAddForm, enabled = !state.busy) { Text("Add Item…") }
            }
        }
    }
}

@Composable
private fun VaultAddDialog(model: AppModel) {
    val vault = model.settings.vault
    val state by vault.state.collectAsStateWithLifecycle()
    val add = state.add
    fun set(change: (VaultAddDraft) -> VaultAddDraft) = vault.updateAdd(change)
    // The whole form sits under FLAG_SECURE: it holds passwords, card numbers and OTP secrets.
    SecretDialog(onDismissRequest = vault::cancelAdd, usePlatformDefaultWidth = false) {
        Surface(shape = MaterialTheme.shapes.large, modifier = Modifier.fillMaxWidth(0.95f)) {
            Column(
                Modifier.verticalScroll(rememberScrollState()).padding(20.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text("Add Vault Item", style = MaterialTheme.typography.titleLarge)
                OptionPicker("Kind", add.kind, VaultAddDraft.kinds, { k -> set { it.copy(kind = k) } })
                OutlinedTextField(add.label, { v -> set { it.copy(label = v) } }, label = { Text("Label") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                when (add.kind) {
                    "payment" -> {
                        SecretTextField(add.cardNumber, { v -> set { it.copy(cardNumber = v) } }, "Card number", Modifier.fillMaxWidth())
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            OutlinedTextField(add.expMonth, { v -> set { it.copy(expMonth = v) } }, label = { Text("MM") }, singleLine = true, modifier = Modifier.width(90.dp))
                            OutlinedTextField(add.expYear, { v -> set { it.copy(expYear = v) } }, label = { Text("YYYY") }, singleLine = true, modifier = Modifier.width(110.dp))
                            SecretTextField(add.cvc, { v -> set { it.copy(cvc = v) } }, "CVC", Modifier.weight(1f))
                        }
                        OutlinedTextField(add.cardholderName, { v -> set { it.copy(cardholderName = v) } }, label = { Text("Cardholder name") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                        OutlinedTextField(add.billingZip, { v -> set { it.copy(billingZip = v) } }, label = { Text("Billing ZIP") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                    }
                    "address" -> {
                        OutlinedTextField(add.fullName, { v -> set { it.copy(fullName = v) } }, label = { Text("Full name") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                        OutlinedTextField(add.addressLine1, { v -> set { it.copy(addressLine1 = v) } }, label = { Text("Address line 1") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                        OutlinedTextField(add.addressLine2, { v -> set { it.copy(addressLine2 = v) } }, label = { Text("Address line 2") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                        OutlinedTextField(add.city, { v -> set { it.copy(city = v) } }, label = { Text("City") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                        OutlinedTextField(add.state, { v -> set { it.copy(state = v) } }, label = { Text("State / region") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                        OutlinedTextField(add.postalCode, { v -> set { it.copy(postalCode = v) } }, label = { Text("Postal code") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                        OutlinedTextField(add.country, { v -> set { it.copy(country = v) } }, label = { Text("Country") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                        OutlinedTextField(add.phone, { v -> set { it.copy(phone = v) } }, label = { Text("Phone") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                        OutlinedTextField(add.email, { v -> set { it.copy(email = v) } }, label = { Text("Email") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                    }
                    else -> {
                        OutlinedTextField(
                            add.origin, { v -> set { it.copy(origin = v) } }, label = { Text("Website (https://…)") }, singleLine = true,
                            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri), modifier = Modifier.fillMaxWidth(),
                        )
                        OptionPicker(
                            "Sign-in with", add.identifierType,
                            listOf("username" to "Username", "email" to "Email", "phone" to "Phone"),
                            { t -> set { it.copy(identifierType = t) } },
                        )
                        OutlinedTextField(add.identifier, { v -> set { it.copy(identifier = v) } }, label = { Text("Username, email or phone") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                        SecretTextField(add.password, { v -> set { it.copy(password = v) } }, "Password", Modifier.fillMaxWidth())
                        SecretTextField(add.otpSecret, { v -> set { it.copy(otpSecret = v) } }, "One-time code secret (optional)", Modifier.fillMaxWidth())
                    }
                }
                state.error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.align(Alignment.End)) {
                    TextButton(onClick = vault::cancelAdd) { Text("Cancel") }
                    Spacer(Modifier.width(4.dp))
                    Button(onClick = { vault.launchSubmitAdd() }, enabled = !state.busy && add.label.isNotBlank()) { Text("Save") }
                }
            }
        }
    }
}

// MARK: - Curator

/**
 * Settings ▸ Memory & curator: the scope's skill curator (once the Command Center's Curator tab),
 * its state and last run, Pause/Resume and Run Now. The memory provider is not built on Android.
 */
@Composable
internal fun SettingsCuratorPane(model: AppModel, modifier: Modifier = Modifier) {
    val settings = model.settings
    val curator = settings.curator
    val state by curator.state.collectAsStateWithLifecycle()
    val shell by settings.shell.collectAsStateWithLifecycle()
    LaunchedEffect(shell.scope) { curator.load() }

    Column(modifier) {
        // The Command Center's Refresh, now on the pane: the curator's last run moves on its own.
        SettingsScopeHeader(busy = state.status == LoadState.Loading || state.busy) { curator.launchLoad(force = true) }
        SettingsCuratorStatus(model, state, Modifier.weight(1f))
    }
}

@Composable
private fun SettingsCuratorStatus(model: AppModel, state: SettingsCuratorState, modifier: Modifier) {
    val curator = model.settings.curator
    Column(modifier.verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        when (val status = state.status) {
            null, LoadState.Loading -> Box(Modifier.fillMaxWidth().padding(24.dp), contentAlignment = Alignment.Center) {
                CircularProgressIndicator()
            }
            is LoadState.Failed -> Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally) {
                Text(status.message, color = MaterialTheme.colorScheme.error)
                TextButton(onClick = { curator.launchLoad(force = true) }) { Text(stringResource(R.string.chat_retry)) }
            }
            is LoadState.Loaded -> Card(Modifier.fillMaxWidth()) {
                val value = status.value
                Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text(stringResource(R.string.settings_section_curator), style = MaterialTheme.typography.titleSmall)
                    Text(
                        when {
                            value.paused -> "Paused"
                            value.enabled -> "Active"
                            else -> "Disabled"
                        },
                        style = MaterialTheme.typography.titleMedium,
                        modifier = Modifier.testTag("settings-curator-state"),
                    )
                    value.lastRunAt?.let { Text("Last run: $it", style = MaterialTheme.typography.bodySmall) }
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        OutlinedButton(
                            onClick = { curator.launchSetPaused(!value.paused) },
                            enabled = !state.busy,
                            modifier = Modifier.testTag("settings-curator-pause"),
                        ) { Text(if (value.paused) "Resume Curator" else "Pause Curator") }
                        Button(onClick = { curator.launchRun() }, enabled = !state.busy, modifier = Modifier.testTag("settings-curator-run")) {
                            Text("Run Now")
                        }
                    }
                }
            }
        }
        state.notice?.let { Text(it, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.testTag("settings-curator-notice")) }
    }
}
