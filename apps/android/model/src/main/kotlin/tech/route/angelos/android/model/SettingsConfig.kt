package tech.route.angelos.android.model

import tech.route.angelos.android.core.ConfigDocument
import tech.route.angelos.android.core.ConfigFieldSchema
import tech.route.angelos.android.core.ConfigSchema
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.configClearsEnabledToolsets
import tech.route.angelos.android.core.configDiffJson
import tech.route.angelos.android.core.configFieldOptions
import tech.route.angelos.android.core.configFieldVisible
import tech.route.angelos.android.core.configGetNestedJson
import tech.route.angelos.android.core.configSectionVisibleKeys
import tech.route.angelos.android.core.configSections
import tech.route.angelos.android.core.configSetNestedJson
import tech.route.angelos.android.core.configValidateImportJson
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

/**
 * Desktop's curated config sections (`constants.ts:710-870`). Their keys, kinds, options and
 * visibility are the core's one table ([configSections], `core/src/design/settings_config.rs`)
 * that every app shows; the words stay here.
 */
object DesktopConfigSections {
    /** The choices that also take typed text (the core table's `freeInput`). */
    val freeInputKeys: Set<String> =
        configSections().flatMap { it.fields }.filter { it.freeInput }.map { it.key }.toSet()

    val fieldLabels: Map<String, String> = mapOf(
        "model_context_length" to "Context length",
        "fallback_providers" to "Fallback models",
        "delegation.model" to "Delegation model",
        "delegation.provider" to "Delegation provider",
        "delegation.max_iterations" to "Delegation max iterations",
        "delegation.max_concurrent_children" to "Max concurrent subagents",
        "delegation.child_timeout_seconds" to "Subagent timeout (seconds)",
        "delegation.reasoning_effort" to "Delegation reasoning effort",
        "display.personality" to "Personality",
        "timezone" to "Timezone",
        "display.show_reasoning" to "Show reasoning blocks",
        "agent.image_input_mode" to "Image input mode",
        "terminal.cwd" to "Default working directory",
        "code_execution.mode" to "Code execution mode",
        "terminal.persistent_shell" to "Persistent shell",
        "terminal.env_passthrough" to "Env passthrough",
        "file_read_max_chars" to "Max file read chars",
        "approvals.mode" to "Approval mode",
        "approvals.timeout" to "Approval timeout (seconds)",
        "approvals.mcp_reload_confirm" to "Confirm MCP reloads",
        "command_allowlist" to "Command allowlist",
        "security.redact_secrets" to "Redact secrets in tool outputs",
        "security.allow_private_urls" to "Allow private URLs",
        "checkpoints.enabled" to "Checkpoints enabled",
        "browser.use_real_profile" to "Use real browser profile",
        "browser.allow_private_urls" to "Allow private URLs in browser",
        "browser.auto_local_for_private_urls" to "Auto-local browser for private URLs",
        "memory.memory_enabled" to "Agent memory (MEMORY.md)",
        "memory.user_profile_enabled" to "User profile (USER.md)",
        "memory.memory_char_limit" to "Memory character limit",
        "memory.user_char_limit" to "User profile character limit",
        "memory.provider" to "Memory provider",
        "context.engine" to "Context engine",
        "compression.enabled" to "Context compression",
        "compression.threshold" to "Compression threshold",
        "toolsets" to "Enabled toolsets",
        "terminal.backend" to "Terminal backend",
    )

    fun displayLabel(key: String): String {
        fieldLabels[key]?.let { return it }
        val leaf = key.split('.').last()
        return leaf.replace('_', ' ').split(' ').joinToString(" ") { word ->
            word.lowercase().replaceFirstChar { it.uppercaseChar() }
        }
    }

    /** A provider's own setting shows with its provider only (the core's [configFieldVisible]). */
    fun voiceFieldVisible(key: String, configJson: String): Boolean = configFieldVisible(key, configJson)

    /** The options a field offers, or null for none (the core's [configFieldOptions]). */
    fun enumOptions(field: ConfigFieldSchema, currentValue: String?, configJson: String): List<String>? =
        configFieldOptions(field.key, field.options, currentValue, configJson)

    fun decodedString(jsonFragment: String?): String? = SettingsJson.parseOrNull(jsonFragment) as? String

    /**
     * Editor rows for a `fallback_providers` value (`fallback-models-field.tsx:29-51`): a dict keeps
     * its other keys, a legacy "provider/model" string splits in two, anything else is an empty row.
     */
    fun fallbackRows(valueJson: String?): List<FallbackModelRow> {
        val items = SettingsJson.parseOrNull(valueJson) as? List<*> ?: return emptyList()
        return items.map { item ->
            when (item) {
                is Map<*, *> -> {
                    val dict = item.entries.associate { it.key.toString() to it.value }.toMutableMap()
                    val provider = fallbackText(dict.remove("provider"))
                    val model = fallbackText(dict.remove("model"))
                    FallbackModelRow(provider, model, SettingsJson.write(dict))
                }
                is String -> {
                    val slash = item.indexOf('/')
                    if (slash <= 0) FallbackModelRow(model = item)
                    else FallbackModelRow(item.substring(0, slash), item.substring(slash + 1))
                }
                else -> FallbackModelRow()
            }
        }
    }

    /** The `fallback_providers` value to save: complete rows only, so a half-filled row is never written. */
    fun fallbackValueJson(rows: List<FallbackModelRow>): String {
        val items = rows.filter { it.isComplete }.map { row ->
            val extra = (SettingsJson.parseOrNull(row.extraJson) as? Map<*, *>)
                ?.entries?.associate { it.key.toString() to it.value }.orEmpty()
            extra + mapOf("provider" to row.provider, "model" to row.model)
        }
        return SettingsJson.write(items)
    }

    private fun fallbackText(value: Any?): String = when (value) {
        is String -> value
        is Number -> SettingsJson.write(value)
        else -> ""
    }
}

/**
 * One `fallback_providers` entry (`fallback-models-field.tsx:21-24`). The editor changes only
 * `provider` and `model`; other routing keys (`base_url`, `key_env`, `api_mode`...) ride along.
 */
data class FallbackModelRow(
    val provider: String = "",
    val model: String = "",
    /** The entry's other keys, as JSON with sorted keys. */
    val extraJson: String = "{}",
) {
    /** The gateway drops entries without both (`fallback_config.py:119-122`). */
    val isComplete: Boolean get() = provider.isNotBlank() && model.isNotBlank()
}

/**
 * The config editor's confirmations (`SettingsConfirmation`, Owner Decision 2). Wording follows
 * the macOS client verbatim. [ExportConfig] is Android's own: the file leaves the app through the
 * system picker as plain text, so it asks first.
 */
sealed interface SettingsConfirmation {
    data class WipeToolsets(val nextJson: String) : SettingsConfirmation
    data object ResetToDefaults : SettingsConfirmation

    /** A validated import file; [clearsToolsets] when it empties a non-empty `toolsets` list. */
    data class ImportConfig(val json: String, val clearsToolsets: Boolean) : SettingsConfirmation
    data object ExportConfig : SettingsConfirmation

    val id: String
        get() = when (this) {
            is WipeToolsets -> "wipeToolsets"
            ResetToDefaults -> "resetToDefaults"
            is ImportConfig -> "importConfig"
            ExportConfig -> "exportConfig"
        }

    val title: String
        get() = when (this) {
            is WipeToolsets -> "Clear all enabled toolsets?"
            ResetToDefaults -> "Reset configuration to defaults?"
            is ImportConfig -> "Import configuration?"
            ExportConfig -> "Export configuration?"
        }

    val message: String
        get() = when (this) {
            is WipeToolsets ->
                "Clearing every enabled toolset disables memory, terminal, web search, delegation, and most tools on this profile."
            ResetToDefaults ->
                "This replaces customized settings on the selected profile with Hermes default values."
            is ImportConfig ->
                "Settings in the file replace the selected profile's settings, and unsaved changes are discarded." +
                    if (clearsToolsets) {
                        " The file also clears every enabled toolset, which disables memory, terminal, web search, delegation, and most tools."
                    } else {
                        ""
                    }
            ExportConfig ->
                "The file holds the selected profile's customized settings as plain text. Keep it somewhere private."
        }

    val confirmLabel: String
        get() = when (this) {
            is WipeToolsets -> "Clear Toolsets"
            ResetToDefaults -> "Reset to Defaults"
            is ImportConfig -> "Import"
            ExportConfig -> "Export"
        }

    val isDestructive: Boolean get() = this !is ExportConfig
}

/** State of the schema-driven config editor (`SettingsConfigState`). */
data class SettingsConfigState(
    val document: LoadState<ConfigDocument>? = null,
    val schema: LoadState<ConfigSchema>? = null,
    /** What the gateway last confirmed saved (`configBaselineRef`). */
    val baselineJson: String? = null,
    /** The working draft the controls edit. */
    val draftJson: String? = null,
    val saving: Boolean = false,
    val error: String? = null,
    val notice: String? = null,
    val confirmation: SettingsConfirmation? = null,
) {
    val hasUnsavedChanges: Boolean
        get() {
            val base = baselineJson ?: return false
            val draft = draftJson ?: return false
            val patch = runCatching { configDiffJson(base, draft) }.getOrNull() ?: return false
            return patch != "{}"
        }
}

/** The configuration editor (`HermesAppModel+SettingsConfig.swift`): sparse saves, import, export, reset. */
class SettingsConfigController internal constructor(private val settings: SettingsController) {
    private val client get() = settings.client
    private val _state = MutableStateFlow(SettingsConfigState())
    val state: StateFlow<SettingsConfigState> = _state.asStateFlow()
    private val current get() = _state.value

    internal fun clearForScopeSwitch() {
        _state.value = SettingsConfigState()
    }

    /** Load the document and schema for the scope (`loadSettingsConfig`, `config-settings.tsx:130-182`). */
    suspend fun load(force: Boolean = false) {
        val scope = settings.ensureScope() ?: return
        if (!force && current.document?.value != null && current.schema?.value != null && current.draftJson != null) return
        val generation = settings.tasks.generation
        _state.update {
            it.copy(
                document = if (it.document?.value == null) LoadState.Loading else it.document,
                schema = if (it.schema?.value == null) LoadState.Loading else it.schema,
                error = null,
            )
        }
        try {
            val (doc, schema) = coroutineScope {
                val read = async { client.configRead(scope.gatewayId, scope.profile, true) }
                val schema = async { client.configSchema(scope.gatewayId, scope.profile) }
                read.await() to schema.await()
            }
            if (!settings.stillScoped(scope, generation)) return
            _state.update {
                val seed = it.draftJson == null
                it.copy(
                    document = LoadState.Loaded(doc),
                    schema = LoadState.Loaded(schema),
                    baselineJson = if (seed) doc.json else it.baselineJson,
                    draftJson = if (seed) doc.json else it.draftJson,
                )
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (!settings.stillScoped(scope, generation)) return
            val msg = e.chatMessage()
            _state.update {
                it.copy(
                    document = if (it.document?.value == null) LoadState.Failed(msg) else it.document,
                    schema = if (it.schema?.value == null) LoadState.Failed(msg) else it.schema,
                    error = msg,
                )
            }
        }
    }

    fun launchLoad(force: Boolean = false) = settings.launch { load(force) }

    /** The draft's value at [key], as a JSON fragment. */
    fun valueJson(key: String): String? = current.draftJson?.let { configGetNestedJson(it, key) }

    /**
     * Edit a field in the draft (`updateConfigField`). Emptying the enabled toolsets asks first
     * and leaves the draft untouched until confirmed.
     */
    fun updateField(key: String, valueJson: String) {
        val draft = current.draftJson ?: return
        _state.update { it.copy(error = null, notice = null) }
        try {
            val next = configSetNestedJson(draft, key, valueJson)
            if (configClearsEnabledToolsets(draft, next)) {
                _state.update { it.copy(confirmation = SettingsConfirmation.WipeToolsets(next)) }
                return
            }
            _state.update { it.copy(draftJson = next) }
        } catch (e: Exception) {
            _state.update { it.copy(error = e.chatMessage()) }
        }
    }

    /** Commit the draft as a sparse diff against the baseline (`saveConfigDraft`, `PUT /api/config`). */
    suspend fun save(preserveLanguage: Boolean = false): Boolean {
        val scope = settings.writeScope() ?: return false
        val baseline = current.baselineJson ?: return false
        val draft = current.draftJson ?: return false
        if (current.saving) return false
        val generation = settings.tasks.generation
        _state.update { it.copy(saving = true, error = null, notice = null) }
        try {
            val patch = configDiffJson(baseline, draft)
            if (patch == "{}") return true
            client.configWrite(scope.gatewayId, scope.profile, patch, preserveLanguage)
            if (!settings.stillScoped(scope, generation)) return false
            _state.update { it.copy(baselineJson = draft, notice = "Saved.") }
            return true
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (!settings.stillScoped(scope, generation)) return false
            _state.update { it.copy(error = "Could not save configuration: ${e.chatMessage()}") }
            return false
        } finally {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(saving = false) }
        }
    }

    fun launchSave() = settings.launch { save() }

    fun discardChanges() = _state.update { it.copy(draftJson = it.baselineJson, error = null, notice = null) }

    fun requestResetToDefaults() = _state.update { it.copy(confirmation = SettingsConfirmation.ResetToDefaults) }

    fun requestExport() = _state.update { it.copy(confirmation = SettingsConfirmation.ExportConfig) }

    /** The dialog was dismissed: nothing is written. */
    fun cancelConfirmation() = _state.update { it.copy(confirmation = null) }

    /** Run a confirmed action. The dialog passes the confirmation in, as it clears the pending one. */
    suspend fun confirm(confirmation: SettingsConfirmation) {
        _state.update { it.copy(confirmation = null) }
        when (confirmation) {
            is SettingsConfirmation.WipeToolsets -> {
                _state.update { it.copy(draftJson = confirmation.nextJson) }
                save()
            }
            SettingsConfirmation.ResetToDefaults -> resetToDefaultsConfirmed()
            is SettingsConfirmation.ImportConfig -> importConfirmed(confirmation.json)
            SettingsConfirmation.ExportConfig -> exportConfirmed()
        }
    }

    fun launchConfirm(confirmation: SettingsConfirmation) = settings.launch { confirm(confirmation) }

    private suspend fun resetToDefaultsConfirmed() {
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(error = "Could not reset configuration: the gateway is not connected.") }
            return
        }
        val generation = settings.tasks.generation
        _state.update { it.copy(saving = true, error = null, notice = null) }
        try {
            val defaults = client.configDefaults(scope.gatewayId)
            client.configWrite(scope.gatewayId, scope.profile, defaults, false)
            if (!settings.stillScoped(scope, generation)) return
            reloadAfterWrite(scope, generation, "Configuration reset to defaults.")
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (!settings.stillScoped(scope, generation)) return
            _state.update { it.copy(error = "Could not reset configuration: ${e.chatMessage()}") }
        } finally {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(saving = false) }
        }
    }

    /**
     * Re-seed the editor after a reset or import rewrote the profile. The old document goes too, so
     * a failed reload shows its error with Retry instead of an empty form that ignores edits.
     */
    private suspend fun reloadAfterWrite(scope: ProfileScope, generation: Int, done: String) {
        _state.update { it.copy(document = null, baselineJson = null, draftJson = null) }
        load(force = true)
        if (!settings.stillScoped(scope, generation)) return
        if (current.draftJson != null) {
            _state.update { it.copy(notice = done) }
        } else {
            _state.update { it.copy(error = "$done Reloading it failed: ${it.error ?: "unknown error"}") }
        }
    }

    /** The profile's non-default settings, validated, for export (`settings/index.tsx:211-225`). */
    suspend fun exportJson(): String {
        val scope = settings.scope ?: throw HermesException.NoActiveGateway()
        val doc = client.configRead(scope.gatewayId, scope.profile, false)
        return configValidateImportJson(doc.json)
    }

    /** Export through the system's save picker (`ACTION_CREATE_DOCUMENT` on Android). */
    private suspend fun exportConfirmed() {
        val scope = settings.scope ?: return
        val generation = settings.tasks.generation
        _state.update { it.copy(error = null, notice = null) }
        try {
            val json = exportJson()
            if (!settings.stillScoped(scope, generation)) return
            val saver = settings.chat.fileSaver ?: run {
                _state.update { it.copy(error = "Could not export configuration: no file picker is available.") }
                return
            }
            when (val outcome = saver.save(json.toByteArray(Charsets.UTF_8), exportFileName(scope), "application/json")) {
                is FileSaveOutcome.Saved -> _state.update { it.copy(notice = "Exported configuration.") }
                FileSaveOutcome.Cancelled -> Unit
                is FileSaveOutcome.Failed -> _state.update { it.copy(error = "Could not export configuration: ${outcome.message}") }
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (!settings.stillScoped(scope, generation)) return
            _state.update { it.copy(error = "Could not export configuration: ${e.chatMessage()}") }
        }
    }

    /**
     * Validate a picked file (`config-settings.tsx:376-396`) and ask before writing it (Owner
     * Decision 2); the dialog also warns when the file clears the enabled toolsets.
     */
    fun importJson(rawJson: String) {
        _state.update { it.copy(notice = null) }
        try {
            val validated = configValidateImportJson(rawJson)
            val clears = current.draftJson?.let { configClearsEnabledToolsets(it, validated) } ?: false
            _state.update { it.copy(error = null, confirmation = SettingsConfirmation.ImportConfig(validated, clears)) }
        } catch (e: Exception) {
            _state.update { it.copy(error = "Could not import configuration: ${e.chatMessage()}") }
        }
    }

    /** The picked file could not be read. */
    fun importFailed(message: String) = _state.update { it.copy(error = "Could not import configuration: $message") }

    private suspend fun importConfirmed(json: String) {
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(error = "Could not import configuration: the gateway is not connected.") }
            return
        }
        val generation = settings.tasks.generation
        _state.update { it.copy(saving = true, error = null, notice = null) }
        try {
            client.configWrite(scope.gatewayId, scope.profile, json, false)
            if (!settings.stillScoped(scope, generation)) return
            reloadAfterWrite(scope, generation, "Imported configuration.")
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (!settings.stillScoped(scope, generation)) return
            _state.update { it.copy(error = "Could not import configuration: ${e.chatMessage()}") }
        } finally {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(saving = false) }
        }
    }

    /**
     * Fields a section shows: desktop's curated keys only (`visibleConfigFields`, the core's
     * [configSectionVisibleKeys]), never the rest of the schema, which holds fields desktop edits
     * elsewhere or not at all (some unredacted). A provider's own voice setting shows with its
     * provider only.
     */
    fun visibleFields(sectionId: String): List<ConfigFieldSchema> {
        val schema = current.schema?.value ?: return emptyList()
        val byKey = schema.fields.associateBy { it.key }
        val draft = current.draftJson ?: "{}"
        val q = settings.shell.value.searchQuery.trim().lowercase()
        return configSectionVisibleKeys(sectionId, draft).mapNotNull { byKey[it] }.filter { field ->
            if (q.isEmpty()) return@filter true
            val label = DesktopConfigSections.displayLabel(field.key).lowercase()
            val desc = field.description.orEmpty().lowercase()
            label.contains(q) || field.key.lowercase().contains(q) || desc.contains(q)
        }
    }

    private fun exportFileName(scope: ProfileScope): String {
        val safe = scope.profile.replace(Regex("[^A-Za-z0-9._-]"), "_")
        return "hermes-config-$safe.json"
    }
}
