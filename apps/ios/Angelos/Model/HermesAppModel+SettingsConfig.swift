import Foundation
import HermesCore

/// Desktop's curated config sections (`constants.ts:710-870`). Their keys, kinds, options and
/// visibility are the core's one table (`config_sections`, `core/src/design/settings_config.rs`)
/// that every app shows; the words stay here.
enum DesktopConfigSections {
    /// The choices that also take typed text (the core table's `freeInput`).
    static let freeInputKeys: Set<String> = Set(configSections().flatMap(\.fields).filter(\.freeInput).map(\.key))

    static let fieldLabels: [String: String] = [
        "model_context_length": "Context length",
        "fallback_providers": "Fallback models",
        "delegation.model": "Delegation model",
        "delegation.provider": "Delegation provider",
        "delegation.max_iterations": "Delegation max iterations",
        "delegation.max_concurrent_children": "Max concurrent subagents",
        "delegation.child_timeout_seconds": "Subagent timeout (seconds)",
        "delegation.reasoning_effort": "Delegation reasoning effort",
        "display.personality": "Personality",
        "timezone": "Timezone",
        "display.show_reasoning": "Show reasoning blocks",
        "agent.image_input_mode": "Image input mode",
        "terminal.cwd": "Default working directory",
        "code_execution.mode": "Code execution mode",
        "terminal.persistent_shell": "Persistent shell",
        "terminal.env_passthrough": "Env passthrough",
        "file_read_max_chars": "Max file read chars",
        "approvals.mode": "Approval mode",
        "approvals.timeout": "Approval timeout (seconds)",
        "approvals.mcp_reload_confirm": "Confirm MCP reloads",
        "command_allowlist": "Command allowlist",
        "security.redact_secrets": "Redact secrets in tool outputs",
        "security.allow_private_urls": "Allow private URLs",
        "checkpoints.enabled": "Checkpoints enabled",
        "browser.use_real_profile": "Use real browser profile",
        "browser.allow_private_urls": "Allow private URLs in browser",
        "browser.auto_local_for_private_urls": "Auto-local browser for private URLs",
        "memory.memory_enabled": "Agent memory (MEMORY.md)",
        "memory.user_profile_enabled": "User profile (USER.md)",
        "memory.memory_char_limit": "Memory character limit",
        "memory.user_char_limit": "User profile character limit",
        "memory.provider": "Memory provider",
        "context.engine": "Context engine",
        "compression.enabled": "Context compression",
        "compression.threshold": "Compression threshold",
        "toolsets": "Enabled toolsets",
        "terminal.backend": "Terminal backend",
    ]

    static func displayLabel(for key: String) -> String {
        if let known = fieldLabels[key] { return known }
        let leaf = key.split(separator: ".").last.map(String.init) ?? key
        return leaf.replacingOccurrences(of: "_", with: " ").capitalized
    }

    /// A provider's own setting shows with its provider only (the core's `config_field_visible`).
    static func voiceFieldVisible(key: String, configJson: String) -> Bool {
        configFieldVisible(key: key, configJson: configJson)
    }

    /// The options a field offers, or `nil` for none (the core's `config_field_options`).
    static func enumOptions(for field: ConfigFieldSchema, currentValue: String?, configJson: String) -> [String]? {
        configFieldOptions(key: field.key, schemaOptions: field.options, currentValue: currentValue, configJson: configJson)
    }

    static func decodedString(_ jsonFragment: String?) -> String? {
        guard let jsonFragment, let data = jsonFragment.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(String.self, from: data)
    }

    /// Editor rows for a `fallback_providers` value (`fallback-models-field.tsx:29-51`): a dict keeps
    /// its other keys, a legacy "provider/model" string splits in two, anything else is an empty row.
    static func fallbackRows(_ valueJson: String?) -> [FallbackModelRow] {
        guard let valueJson,
              let items = (try? JSONSerialization.jsonObject(with: Data(valueJson.utf8))) as? [Any]
        else { return [] }
        return items.map { item in
            if var dict = item as? [String: Any] {
                let provider = fallbackText(dict.removeValue(forKey: "provider"))
                let model = fallbackText(dict.removeValue(forKey: "model"))
                let extra = (try? JSONSerialization.data(withJSONObject: dict, options: [.sortedKeys, .withoutEscapingSlashes]))
                    .flatMap { String(data: $0, encoding: .utf8) } ?? "{}"
                return FallbackModelRow(provider: provider, model: model, extraJson: extra)
            }
            if let text = item as? String {
                guard let slash = text.firstIndex(of: "/"), slash != text.startIndex else {
                    return FallbackModelRow(model: text)
                }
                return FallbackModelRow(provider: String(text[..<slash]), model: String(text[text.index(after: slash)...]))
            }
            return FallbackModelRow()
        }
    }

    /// The `fallback_providers` value to save: complete rows only (`completeEntries`), so a
    /// half-filled row is never written.
    static func fallbackValueJson(_ rows: [FallbackModelRow]) -> String? {
        let items: [[String: Any]] = rows.filter(\.isComplete).map { row in
            var item = (try? JSONSerialization.jsonObject(with: Data(row.extraJson.utf8))) as? [String: Any] ?? [:]
            item["provider"] = row.provider
            item["model"] = row.model
            return item
        }
        guard let data = try? JSONSerialization.data(withJSONObject: items, options: [.sortedKeys, .withoutEscapingSlashes]) else {
            return nil
        }
        return String(data: data, encoding: .utf8)
    }

    private static func fallbackText(_ value: Any?) -> String {
        switch value {
        case let text as String: text
        case let number as NSNumber: number.stringValue
        default: ""
        }
    }
}

/// One `fallback_providers` entry (`fallback-models-field.tsx:21-24`). The editor changes only
/// `provider` and `model`; other routing keys (`base_url`, `key_env`, `api_mode`...) ride along (#89184).
struct FallbackModelRow: Equatable {
    var provider = ""
    var model = ""
    /// The entry's other keys, as JSON with sorted keys.
    var extraJson = "{}"

    /// The gateway drops entries without both (`fallback_config.py:119-122`).
    var isComplete: Bool {
        !provider.trimmingCharacters(in: .whitespaces).isEmpty && !model.trimmingCharacters(in: .whitespaces).isEmpty
    }
}

extension HermesAppModel {
    /// Load configuration document and schema for `settings.scope` (`config-settings.tsx:130-182`).
    func loadSettingsConfig(force: Bool = false) async {
        guard let scope = ensureSettingsScope() else { return }
        if !force, settings.config.document?.value != nil, settings.config.schema?.value != nil,
           settings.config.draftJson != nil
        {
            return
        }
        let generation = settingsTasks.generation
        if settings.config.document?.value == nil { settings.config.document = .loading }
        if settings.config.schema?.value == nil { settings.config.schema = .loading }
        settings.config.error = nil

        do {
            async let readTask = client.configRead(gatewayId: scope.gatewayId, profile: scope.profile, includeDefaults: true)
            async let schemaTask = client.configSchema(gatewayId: scope.gatewayId, profile: scope.profile)
            let (doc, schema) = try await (readTask, schemaTask)
            guard stillSettingsScoped(scope, generation) else { return }
            settings.config.document = .loaded(doc)
            settings.config.schema = .loaded(schema)
            if settings.config.draftJson == nil {
                settings.config.baselineJson = doc.json
                settings.config.draftJson = doc.json
            }
        } catch {
            guard stillSettingsScoped(scope, generation) else { return }
            let msg = error.hermesMessage
            if settings.config.document?.value == nil { settings.config.document = .failed(msg) }
            if settings.config.schema?.value == nil { settings.config.schema = .failed(msg) }
            settings.config.error = msg
        }
    }

    /// Edit a config field in the local draft (`helpers.ts:280-284`, `config-settings.tsx:294-311`).
    /// Destructive `toolsets` wipes prompt for confirmation before modifying the draft.
    func updateConfigField(key: String, valueJson: String) {
        guard let current = settings.config.draftJson else { return }
        settings.config.error = nil
        settings.config.notice = nil
        do {
            let next = try configSetNestedJson(configJson: current, dottedPath: key, valueJson: valueJson)
            if configClearsEnabledToolsets(prevJson: current, nextJson: next) {
                settings.config.confirmation = .wipeToolsets(nextJson: next)
                return
            }
            settings.config.draftJson = next
        } catch {
            settings.config.error = error.hermesMessage
        }
    }

    /// Commit any pending changes in `settings.config.draftJson` as a sparse diff to `PUT /api/config`.
    @discardableResult
    func saveConfigDraft(preserveLanguage: Bool = false) async -> Bool {
        guard let scope = settingsWriteScope(),
              let baseline = settings.config.baselineJson,
              let draft = settings.config.draftJson,
              !settings.config.saving
        else { return false }

        let generation = settingsTasks.generation
        settings.config.saving = true
        settings.config.error = nil
        settings.config.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) { settings.config.saving = false }
        }

        do {
            let patch = try configDiffJson(baseJson: baseline, nextJson: draft)
            if patch == "{}" { return true }
            try await client.configWrite(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                patchJson: patch,
                preserveLanguage: preserveLanguage
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.config.baselineJson = draft
            settings.config.notice = "Saved."
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.config.error = "Could not save configuration: \(error.hermesMessage)"
            return false
        }
    }

    func discardConfigDraftChanges() {
        settings.config.draftJson = settings.config.baselineJson
        settings.config.error = nil
        settings.config.notice = nil
    }

    func requestResetConfigToDefaults() {
        settings.config.confirmation = .resetToDefaults
    }

    func confirmSettingsConfig(_ confirmation: SettingsConfirmation) async {
        settings.config.confirmation = nil
        switch confirmation {
        case .wipeToolsets(let nextJson):
            settings.config.draftJson = nextJson
            _ = await saveConfigDraft()
        case .resetToDefaults:
            await resetConfigToDefaultsConfirmed()
        case .importConfig(let json, _):
            await importConfigConfirmed(json)
        }
    }

    private func resetConfigToDefaultsConfirmed() async {
        guard let scope = settingsWriteScope() else {
            settings.config.error = "Could not reset configuration: the gateway is not connected."
            return
        }
        let generation = settingsTasks.generation
        settings.config.saving = true
        settings.config.error = nil
        settings.config.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) { settings.config.saving = false }
        }

        do {
            let defaultsJson = try await client.configDefaults(gatewayId: scope.gatewayId)
            // The fetch took time: the user may have switched profile, or the gateway dropped.
            // Nothing is written unless this is still the profile the user confirmed for.
            guard stillSettingsScoped(scope, generation) else { return }
            guard settingsWriteScope() == scope else {
                settings.config.error = "Could not reset configuration: the gateway is not connected."
                return
            }
            try await client.configWrite(gatewayId: scope.gatewayId, profile: scope.profile, patchJson: defaultsJson, preserveLanguage: false)
            guard stillSettingsScoped(scope, generation) else { return }
            await reloadConfigAfterWrite(scope, generation, done: "Configuration reset to defaults.")
        } catch {
            guard stillSettingsScoped(scope, generation) else { return }
            settings.config.error = "Could not reset configuration: \(error.hermesMessage)"
        }
    }

    /// Re-seed the editor after a reset or import rewrote the profile. The old document goes too,
    /// so a failed reload shows its error with Retry instead of an empty form that ignores edits.
    private func reloadConfigAfterWrite(_ scope: ProfileScope, _ generation: Int, done: String) async {
        settings.config.document = nil
        settings.config.baselineJson = nil
        settings.config.draftJson = nil
        await loadSettingsConfig(force: true)
        guard stillSettingsScoped(scope, generation) else { return }
        if settings.config.draftJson != nil {
            settings.config.notice = done
        } else {
            settings.config.error = "\(done) Reloading it failed: \(settings.config.error ?? "unknown error")"
        }
    }

    /// Fetch non-defaulted sparse config for export (`settings/index.tsx:211-225`).
    func exportConfigJson() async throws -> String {
        guard let scope = settings.scope else {
            throw HermesError.NoActiveGateway
        }
        let doc = try await client.configRead(gatewayId: scope.gatewayId, profile: scope.profile, includeDefaults: false)
        return try configValidateImportJson(rawJson: doc.json)
    }

    /// Validate an imported JSON config file (`config-settings.tsx:376-396`) and ask before writing it
    /// (Owner Decision 2); the dialog also warns when the file clears the enabled toolsets.
    func importConfigJson(_ rawJson: String) {
        settings.config.notice = nil
        do {
            let validated = try configValidateImportJson(rawJson: rawJson)
            let clearsToolsets = settings.config.draftJson
                .map { configClearsEnabledToolsets(prevJson: $0, nextJson: validated) } ?? false
            settings.config.error = nil
            settings.config.confirmation = .importConfig(json: validated, clearsToolsets: clearsToolsets)
        } catch {
            settings.config.error = "Could not import configuration: \(error.hermesMessage)"
        }
    }

    private func importConfigConfirmed(_ json: String) async {
        guard let scope = settingsWriteScope() else {
            settings.config.error = "Could not import configuration: the gateway is not connected."
            return
        }
        let generation = settingsTasks.generation
        settings.config.saving = true
        settings.config.error = nil
        settings.config.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) { settings.config.saving = false }
        }

        do {
            try await client.configWrite(gatewayId: scope.gatewayId, profile: scope.profile, patchJson: json, preserveLanguage: false)
            guard stillSettingsScoped(scope, generation) else { return }
            await reloadConfigAfterWrite(scope, generation, done: "Imported configuration.")
        } catch {
            guard stillSettingsScoped(scope, generation) else { return }
            settings.config.error = "Could not import configuration: \(error.hermesMessage)"
        }
    }

    /// Fields visible in a config section: desktop's curated keys only (`constants.ts:710-870`
    /// `SECTIONS`, `helpers.ts:217-232`, the core's `config_section_visible_keys`), never the rest of
    /// the schema. That rest holds fields desktop edits elsewhere or not at all: `model`
    /// (expensive-model check), `telemetry.shared_metrics.*` (`shared_metrics.set` consent),
    /// `dashboard.basic_auth.*` (unredacted in `GET /api/config`). A provider's own voice setting
    /// shows with its provider only.
    func visibleConfigFields(for sectionId: String) -> [ConfigFieldSchema] {
        guard let schema = settings.config.schema?.value else { return [] }
        let byKey = Dictionary(uniqueKeysWithValues: schema.fields.map { ($0.key, $0) })
        let draft = settings.config.draftJson ?? "{}"
        let q = settings.searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()

        let rows = configSectionVisibleKeys(slug: sectionId, configJson: draft).compactMap { byKey[$0] }
        return rows.filter { field in
            guard !q.isEmpty else { return true }
            let label = DesktopConfigSections.displayLabel(for: field.key).lowercased()
            let desc = (field.description ?? "").lowercased()
            return label.contains(q) || field.key.lowercased().contains(q) || desc.contains(q)
        }
    }
}
