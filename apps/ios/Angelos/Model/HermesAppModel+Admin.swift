import Foundation
import HermesCore

// MARK: - Secret panes

extension SettingsPaneId {
    /// Panes that take or show a secret (a key, a token, a password, a one-time secret): those on
    /// a page the core marks as holding secrets, the same list every app covers. The phone covers
    /// them while the app is not in front, so the app switcher's picture of the screen holds none
    /// (Android shows them under `FLAG_SECURE`).
    var holdsSecrets: Bool {
        page?.info.holdsSecrets ?? false
    }
}

/// A connected gateway, for the Profiles pane: it manages a gateway's profiles, not one profile's
/// settings.
struct AdminGatewayOption: Identifiable, Hashable, Sendable {
    let id: String
    let name: String
}

/// A value of a fixed list and the words that name it.
struct AdminOption: Hashable, Sendable {
    let value: String
    let label: String
}

/// The fixed lists the admin forms offer.
enum AdminChoices {
    /// The API modes upstream accepts for a custom endpoint (`web_models.py:52-54`).
    static let endpointApiModes = [
        AdminOption(value: "", label: "Auto-detect"),
        AdminOption(value: "chat_completions", label: "Chat Completions"),
        AdminOption(value: "codex_responses", label: "Responses API"),
        AdminOption(value: "anthropic_messages", label: "Anthropic Messages"),
    ]

    /// The kinds `vault.add` takes (`vault.rs` `validate_vault_add`).
    static let vaultKinds = [
        AdminOption(value: "login", label: "Login"),
        AdminOption(value: "payment", label: "Payment Card"),
        AdminOption(value: "address", label: "Address"),
    ]

    static let vaultIdentifierTypes = [
        AdminOption(value: "username", label: "Username"),
        AdminOption(value: "email", label: "Email"),
        AdminOption(value: "phone", label: "Phone"),
    ]

    /// Reasoning levels an auxiliary task or a delegation route can pin (`models.py:413`).
    static let reasoningLevels = ["none", "minimal", "low", "medium", "high", "xhigh"]
}

/// How long things last on the admin screens.
enum AdminTiming {
    /// A revealed key shows this long, then is masked again (Android's 30 s).
    static let revealTimeout: Duration = .seconds(30)
    /// The job list's poll while a cron run is live or stopping (desktop's `run-control.ts`).
    static let cronLivePoll: Duration = .milliseconds(1500)
}

/// Timers the admin screens keep, out of observation.
final class AdminSettingsTasks {
    /// Each revealed key's timer, which masks it again.
    var revealTimeouts: [String: Task<Void, Never>] = [:]
    var revealGeneration = 0
    /// Reference-counted active admin panes on screen: a detail screen pushed over a list (or shown
    /// side-by-side on iPad) keeps the pane alive until the last view leaves.
    var activePaneCounts: [SettingsPaneId: Int] = [:]
    var totalActivePanes: Int { activePaneCounts.values.reduce(0, +) }
    /// Cron screens on screen (the list, a job): on a phone a job's screen comes before the list
    /// leaves, so a count, not a flag, says when the last one went.
    var cronScreens = 0
    /// The job list's poll while a run is live, and the token of the one running.
    var cronLivePoll: Task<Void, Never>?
    var cronLivePollToken: UUID?
}

// MARK: - Shell: scope and secret hygiene

struct AdminSettingsTarget: Equatable {
    let scope: ProfileScope
    let generation: Int
}

extension HermesAppModel {
    var adminSettingsTarget: AdminSettingsTarget? {
        settings.scope.map { AdminSettingsTarget(scope: $0, generation: settingsTasks.generation) }
    }

    /// Validate the selection that presented an action, including a switch away and back.
    func isCurrentAdminTarget(_ target: AdminSettingsTarget?) -> Bool {
        guard let target else { return false }
        return stillSettingsScoped(target.scope, target.generation) && settingsWriteScope() == target.scope
    }

    /// Every connected gateway, the active one first.
    var settingsGatewayOptions: [AdminGatewayOption] {
        var seen = Set<String>()
        return settingsScopeOptions.compactMap { option in
            let id = option.scope.gatewayId
            guard seen.insert(id).inserted else { return nil }
            return AdminGatewayOption(id: id, name: gateway(id)?.name ?? id)
        }
    }

    /// Point Settings at another gateway: at the profile of the same name when it has one, else
    /// at its first.
    func selectSettingsGateway(_ gatewayId: String) {
        guard settings.scope?.gatewayId != gatewayId else { return }
        let scopes = settingsScopeOptions.map(\.scope).filter { $0.gatewayId == gatewayId }
        guard let first = scopes.first else { return }
        let sameName = settings.scope.map { ProfileScope(gatewayId: gatewayId, profile: $0.profile) }
        selectSettingsScope(scopes.first { $0 == sameName } ?? first)
    }

    /// Labels of the current scope's unsaved edits that switching "Applies to" would drop, so the
    /// picker can ask first and name what would be lost (`review P2`).
    func settingsUnsavedEditLabels(forGatewayId targetGatewayId: String? = nil) -> [String] {
        var labels: [String] = []
        if settings.config.hasUnsavedChanges { labels.append("Configuration") }
        if let draft = settings.models.moaDraft, draft != settings.models.moa?.value {
            labels.append("Mixture of Agents")
        }
        if settings.delegation.profileRoutesDirty || settings.delegation.editingRoute != nil {
            labels.append("Delegation")
        }
        if !settings.memory.editedProviderValues().isEmpty {
            labels.append("Memory")
        }
        if settings.messaging.edits.values.contains(where: { !$0.isEmpty }) {
            labels.append("Messaging")
        }
        if let targetGatewayId, targetGatewayId != settings.scope?.gatewayId, !profileUnsavedEditLabels().isEmpty {
            labels.append("Profiles")
        }
        return labels
    }

    /// Labels of the selected profile's unsaved edits that choosing another profile in the Profiles
    /// pane would drop (`review P2`).
    func profileUnsavedEditLabels() -> [String] {
        let selected = settings.profiles.selectedProfile
        var labels: [String] = []
        if settings.profiles.descriptionDraft != (selected?.description ?? "") {
            labels.append("description")
        }
        if settings.profiles.modelDraft != (selected?.model ?? "") {
            labels.append("default model")
        }
        if settings.profiles.providerDraft != (selected?.provider ?? "") {
            labels.append("provider")
        }
        if settings.profiles.isSoulDirty { labels.append("SOUL.md") }
        return labels
    }

    /// A pane came on screen: its scope settles on a connected profile, and the other panes'
    /// secrets go (`openSettingsPane`, Owner Decision 3). Reference-counted so pushing a detail
    /// screen over its list does not wipe the pane's secrets when the list disappears underneath.
    func adminPaneShown(_ pane: SettingsPaneId) {
        adminTasks.activePaneCounts[pane, default: 0] += 1
        ensureSettingsScope()
        openSettingsPane(pane)
        if pane != .delegation { dismissDelegationModelRouteEditor() }
    }

    /// A pane left the screen (back to the list, another tab, a screen pushed over it): when `pane`
    /// is given, only clears secrets and sign-in polls once the last admin screen has left; passing
    /// `nil` forces immediate cleanup (the gateway dropped).
    func adminPaneLeft(_ pane: SettingsPaneId? = nil) {
        if let pane {
            if let current = adminTasks.activePaneCounts[pane] {
                if current <= 1 {
                    adminTasks.activePaneCounts.removeValue(forKey: pane)
                } else {
                    adminTasks.activePaneCounts[pane] = current - 1
                }
            }
            guard adminTasks.totalActivePanes == 0 else {
                // Billing can leave under another admin pane (a palette row pushed over it); its
                // step-up goes with it all the same.
                if pane == .billing, adminTasks.activePaneCounts[.billing] == nil { billingPaneLeft() }
                return
            }
        }
        // `nil` (the gateway dropped) cleans up now but keeps the counts: the screens are still
        // mounted and each still sends its own `onDisappear`.
        invalidateAdminReveals()
        // A sign-in followed by a pane nobody sees stops, and its "Signing In" state goes with it
        // (Safari opens as a sheet, so following a sign-in does not count as leaving).
        settingsTasks.oauthPollTask?.cancel()
        settingsTasks.oauthPollTask = nil
        settingsTasks.memoryOAuthPollTask?.cancel()
        settingsTasks.memoryOAuthPollTask = nil
        settings.providers.activeOAuth = nil
        settings.memory.activeOAuthProvider = nil
        // A step-up belongs to the Billing pane that asked for it: a late verification event
        // after the pane closed opens nothing (`selectedPane` keeps naming the last pane).
        billingPaneLeft()
        handleSettingsClosed()
        dismissDelegationModelRouteEditor()
        settings.webhooks.showCreateSheet = false
    }

    /// The app left the front: revealed keys are masked. Typed drafts stay, so a key copied from a
    /// password manager can still be pasted next to what was already typed.
    func adminAppLeftForeground() {
        invalidateAdminReveals()
        clearRevealedEnvSecrets()
    }

    func invalidateAdminReveals() {
        adminTasks.revealGeneration &+= 1
        adminTasks.revealTimeouts.values.forEach { $0.cancel() }
        adminTasks.revealTimeouts.removeAll()
    }
}

// MARK: - API Keys & Env

extension HermesAppModel {
    /// Reveal a key's value for `timeout`, then mask it again (Android's transient reveal). The
    /// value is only ever in memory.
    func revealEnvSecretForAWhile(key: String, timeout: Duration = AdminTiming.revealTimeout) async {
        guard let target = adminSettingsTarget, isCurrentAdminTarget(target),
              settings.providers.revealBusyKey == nil else { return }
        let revealGeneration = adminTasks.revealGeneration
        let acceptsResult = { self.adminTasks.revealGeneration == revealGeneration }
        await revealEnvSecret(key: key, acceptsResult: acceptsResult)
        guard acceptsResult(), isCurrentAdminTarget(target),
              settings.providers.revealedSecrets[key] != nil else { return }
        adminTasks.revealTimeouts.removeValue(forKey: key)?.cancel()
        adminTasks.revealTimeouts[key] = Task { @MainActor [weak self] in
            try? await Task.sleep(for: timeout)
            guard !Task.isCancelled, let self else { return }
            self.adminTasks.revealTimeouts[key] = nil
            self.settings.providers.revealedSecrets.removeValue(forKey: key)
        }
    }

    func hideRevealedEnvSecret(key: String) {
        adminTasks.revealTimeouts.removeValue(forKey: key)?.cancel()
        hideEnvSecret(key: key)
    }

    /// Open a row's editor, or close it; either way what was typed so far goes.
    func toggleEditingEnv(_ key: String) {
        settings.providers.editingEnvKey = settings.providers.editingEnvKey == key ? nil : key
        settings.providers.editingEnvValue = ""
        settings.providers.providerValidation = nil
    }

    func cancelEditingEnv() {
        settings.providers.editingEnvKey = nil
        settings.providers.editingEnvValue = ""
        settings.providers.providerValidation = nil
    }

    /// Check the value typed into the open row against its provider; it carries the secret, so it
    /// goes to the current scope only (`validateEnvCredential`).
    func validateEditingEnv(key: String) async {
        let value = settings.providers.editingEnvValue
        guard !value.isEmpty else { return }
        _ = await validateEnvCredential(key: key, value: value)
    }

    /// Save the open row. The value leaves the draft as it is sent (Owner Decision 3); a provider's
    /// key also sets the provider up, as Android's does.
    @discardableResult
    func submitEditingEnv(_ entry: EnvVarEntry) async -> Bool {
        let value = settings.providers.editingEnvValue
        settings.providers.editingEnvValue = ""
        guard !value.isEmpty else { return false }
        let saved = await saveEnvVar(key: entry.key, value: value, providerSetup: entry.category == "llm_provider")
        if saved, settings.providers.editingEnvKey == entry.key {
            settings.providers.editingEnvKey = nil
        }
        return saved
    }

    /// Save the custom variable form; the value leaves the draft as it is sent.
    @discardableResult
    func submitCustomEnv() async -> Bool {
        let key = settings.providers.customEnvKey.trimmingCharacters(in: .whitespacesAndNewlines)
        let value = settings.providers.customEnvValue
        settings.providers.customEnvValue = ""
        guard !key.isEmpty, !value.isEmpty else { return false }
        let saved = await saveEnvVar(key: key, value: value)
        if saved { settings.providers.customEnvKey = "" }
        return saved
    }

    func cancelCustomEnv() {
        settings.providers.customEnvKey = ""
        settings.providers.customEnvValue = ""
    }
}

// MARK: - Providers & OAuth

/// A sign-in another tool manages (`disconnectable == false`): the app never disconnects it; it
/// shows the command to run on the gateway host instead (Owner Decision 1).
struct ManualOAuthDisconnect: Identifiable, Equatable, Sendable {
    let providerName: String
    let command: String?
    let hint: String?

    var id: String { providerName }

    /// `nil` for a provider Hermes disconnects itself.
    init?(_ provider: OAuthProviderInfo) {
        guard !provider.disconnectable else { return nil }
        providerName = provider.name
        let disconnect = provider.disconnectCommand?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let cli = provider.cliCommand.trimmingCharacters(in: .whitespacesAndNewlines)
        if !disconnect.isEmpty {
            command = disconnect
        } else if provider.flow == "external", !cli.isEmpty {
            command = cli
        } else {
            command = nil
        }
        hint = provider.disconnectHint.flatMap { $0.isEmpty ? nil : $0 }
    }
}

/// What a provider's row offers (Android's `OAuthProviderRow`).
enum AdminOAuthAction: Equatable, Sendable {
    case signIn
    case disconnect
    /// Signed out of a sign-in another tool makes: nothing to do here.
    case external
}

extension OAuthProviderInfo {
    var adminAction: AdminOAuthAction {
        if status.loggedIn, disconnectable || disconnectCommand != nil || flow == "external" {
            return .disconnect
        }
        return flow == "external" ? .external : .signIn
    }
}

extension CustomEndpointDraft {
    /// The form can be probed and saved: it has a name and an address.
    var canSubmit: Bool {
        !name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && !baseUrl.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }
}

private struct NousHandoff: Decodable {
    var freeTier: Bool?

    enum CodingKeys: String, CodingKey {
        case freeTier = "free_tier"
    }
}

extension HermesAppModel {
    /// Whether the Nous hand-off reports a free-tier account (`GET …/oauth/nous/handoff`).
    var nousFreeTier: Bool? {
        guard let json = settings.providers.nousHandoffJson else { return nil }
        return (try? JSONDecoder().decode(NousHandoff.self, from: Data(json.utf8)))?.freeTier
    }

    /// Ask before disconnecting (Owner Decision 2), or hand back the command to run instead for a
    /// sign-in another tool manages, which is never disconnected from here.
    func requestOAuthDisconnect(_ provider: OAuthProviderInfo) -> ManualOAuthDisconnect? {
        if let manual = ManualOAuthDisconnect(provider) { return manual }
        requestDisconnectOAuth(provider)
        return nil
    }

    /// Open the sign-in page again (it was closed before the sign-in finished).
    @discardableResult
    func reopenOAuthBrowser() -> Bool {
        guard let session = settings.providers.activeOAuth?.session,
              let url = session.authUrl ?? session.verificationUrl
        else { return false }
        return openValidatedExternalUrl(url)
    }

    /// Send the pasted PKCE code; it leaves the draft as it is sent (Owner Decision 3).
    @discardableResult
    func submitPkceCode() async -> Bool {
        let code = settings.providers.pkceCode.trimmingCharacters(in: .whitespacesAndNewlines)
        settings.providers.pkceCode = ""
        guard !code.isEmpty else { return false }
        return await submitOAuthCode(code)
    }

    func beginNewCustomEndpoint() {
        settings.providers.endpointDraft = CustomEndpointDraft()
        settings.providers.endpointValidation = nil
    }

    /// Load an endpoint into the form; the last probe's answer was for another one.
    func beginEditingCustomEndpoint(_ endpoint: CustomEndpoint) {
        editCustomEndpoint(endpoint)
        settings.providers.endpointValidation = nil
    }

    /// Close the form: the draft goes, its key with it.
    func cancelEndpointDraft() {
        settings.providers.endpointDraft = CustomEndpointDraft()
        settings.providers.endpointValidation = nil
    }
}

// MARK: - Configuration editor

/// A picked file the configuration import refuses before reading it as JSON.
enum AdminFileError: Error, Equatable {
    case tooLarge
    case notText

    var message: String {
        switch self {
        case .tooLarge: "The file is larger than a configuration can be."
        case .notText: "The file is not text."
        }
    }
}

/// The configuration editor's values as its controls show and set them: each setting is a JSON
/// fragment in the draft (`configGetNestedJson` / `updateConfigField`).
enum AdminConfigValue {
    /// The largest file an import reads (a configuration is a few KiB).
    static let maxImportBytes = 1 << 20

    static func bool(_ json: String?) -> Bool {
        json?.trimmingCharacters(in: .whitespacesAndNewlines) == "true"
    }

    static func json(_ value: Bool) -> String {
        value ? "true" : "false"
    }

    static func json(string: String) -> String {
        encode(string) ?? "\"\""
    }

    /// A typed number as JSON: an integer stays one, an empty field is 0 (as on Android), and
    /// `nil` for text that is no number (the field keeps it and nothing is set).
    static func json(number text: String) -> String? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty { return "0" }
        if let integer = Int64(trimmed) { return String(integer) }
        if let double = Double(trimmed), double.isFinite { return String(double) }
        return nil
    }

    /// A number as its field shows it; nothing for `null`.
    static func numberText(_ json: String?) -> String {
        guard let json = json?.trimmingCharacters(in: .whitespacesAndNewlines), json != "null" else { return "" }
        return json
    }

    /// A list as its field shows it: the items, comma-separated.
    static func listText(_ json: String?) -> String {
        guard let json, let items = (try? JSONSerialization.jsonObject(with: Data(json.utf8))) as? [Any] else { return "" }
        return items.map { item in
            if let text = item as? String { return text }
            return String(describing: item)
        }
        .joined(separator: ", ")
    }

    /// The comma-separated items typed into a list field, trimmed, empty ones dropped.
    static func json(list text: String) -> String {
        let items = text.split(separator: ",")
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        return encode(items) ?? "[]"
    }

    /// The name of an empty option: what leaving the setting unset means (`config-field.tsx`).
    static func optionLabel(key: String, option: String) -> String {
        guard option.isEmpty else { return option }
        switch key {
        case "display.personality": return "None"
        case "memory.provider": return "Built-in only"
        case "timezone": return "System default"
        default: return "(none)"
        }
    }

    /// A picked file's text: at most `maxBytes`, UTF-8.
    static func readImport(_ url: URL, maxBytes: Int = maxImportBytes) throws -> String {
        let handle = try FileHandle(forReadingFrom: url)
        defer { try? handle.close() }
        let data = try handle.read(upToCount: maxBytes + 1) ?? Data()
        guard data.count <= maxBytes else { throw AdminFileError.tooLarge }
        guard let text = String(data: data, encoding: .utf8) else { throw AdminFileError.notText }
        return text
    }

    /// The name an export suggests: the profile's, with anything but letters, digits, `.`, `_`
    /// and `-` replaced.
    static func exportFileName(profile: String) -> String {
        let safe = profile.map { character -> Character in
            character.isASCII && (character.isLetter || character.isNumber || "._-".contains(character)) ? character : "_"
        }
        return "hermes-config-\(String(safe)).json"
    }

    private static func encode<T: Encodable>(_ value: T) -> String? {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.withoutEscapingSlashes]
        guard let data = try? encoder.encode(value) else { return nil }
        return String(data: data, encoding: .utf8)
    }
}

extension HermesAppModel {
    /// Read a picked configuration file and ask before writing it (`importConfigJson`, Owner
    /// Decision 2). The caller holds the file's security-scoped access.
    func importConfigFile(_ url: URL) {
        do {
            importConfigJson(try AdminConfigValue.readImport(url))
        } catch let error as AdminFileError {
            settings.config.notice = nil
            settings.config.error = "Could not import configuration: \(error.message)"
        } catch {
            settings.config.notice = nil
            settings.config.error = "Could not import configuration: \(error.hermesMessage)"
        }
    }

    /// Save the profile's own settings (those not at their defaults, `exportConfigJson`) to Files.
    @discardableResult
    func exportConfigFile() async -> Bool {
        guard let scope = settingsWriteScope() else { return false }
        let generation = settingsTasks.generation
        settings.config.error = nil
        settings.config.notice = nil
        let json: String
        do {
            json = try await exportConfigJson()
        } catch {
            if stillSettingsScoped(scope, generation) {
                settings.config.error = "Could not export configuration: \(error.hermesMessage)"
            }
            return false
        }
        guard stillSettingsScoped(scope, generation) else { return false }
        guard let fileSaver else {
            settings.config.error = "Could not export configuration: there is nowhere to save it."
            return false
        }
        let outcome = await fileSaver.save(
            Data(json.utf8),
            suggestedName: AdminConfigValue.exportFileName(profile: scope.profile),
            contentType: "application/json"
        )
        guard stillSettingsScoped(scope, generation) else { return false }
        switch outcome {
        case .saved:
            settings.config.notice = "Exported configuration."
            return true
        case .cancelled:
            return false
        case .failed(let message):
            settings.config.error = "Could not export configuration: \(message)"
            return false
        }
    }
}

// MARK: - Profiles

/// The New Profile form (`create-profile-dialog.tsx`).
struct AdminProfileDraft: Equatable, Sendable {
    var name = ""
    /// The profile to copy from; `nil` leaves the choice to the gateway.
    var cloneFrom: String?
    /// Copy that profile's configuration (the core's default, `clone_config`).
    var cloneConfig = true
    var provider = ""
    var model = ""
    var soul = ""
    var noAlias = false

    var trimmedName: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }

    /// Why the name can't be used yet; `nil` once it can.
    var nameProblem: String? {
        if trimmedName.isEmpty { return "Name the profile." }
        if trimmedName == "default" { return "“default” is taken by the default profile." }
        if !isValidProfileSlug(name: trimmedName) {
            return "Use lowercase letters, digits, “-” and “_”."
        }
        return nil
    }

    var request: ProfileRestCreateRequest {
        func optional(_ text: String) -> String? {
            let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
            return trimmed.isEmpty ? nil : trimmed
        }
        return ProfileRestCreateRequest(
            name: trimmedName,
            cloneFrom: cloneFrom,
            model: optional(model),
            provider: optional(provider),
            soul: soul.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : soul,
            cloneConfig: cloneConfig,
            noAlias: noAlias
        )
    }
}

// MARK: - Cron Jobs & Blueprints

enum AdminCron {
    /// A blueprint's values in its fields' order, as the gateway takes them.
    static func blueprintValues(_ fields: [CronBlueprintField], _ values: [String: String]) -> [CronBlueprintSlotValue] {
        fields.map { CronBlueprintSlotValue(name: $0.name, value: values[$0.name] ?? "") }
    }

    /// The labels of required fields still empty.
    static func missingBlueprintFields(_ fields: [CronBlueprintField], _ values: [String: String]) -> [String] {
        fields.filter { field in
            !field.optional && (values[field.name] ?? "").trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
        .map { $0.label.isEmpty ? $0.name : $0.label }
    }

    /// A blueprint's starting values (`cronBlueprintInitialValues`), by field name.
    static func initialBlueprintValues(_ fields: [CronBlueprintField]) -> [String: String] {
        var values: [String: String] = [:]
        for slot in cronBlueprintInitialValues(fields: fields) {
            values[slot.name] = slot.value
        }
        return values
    }
}

extension HermesAppModel {
    /// Cron's live poll may run: the app is in front and the selected profile's gateway is
    /// connected. A disconnected gateway can't answer, so its cached running state must not keep
    /// the poll looping.
    var cronLivePollMayRun: Bool {
        isAppActive && settingsWriteScope() != nil
    }

    /// Re-read the job list every `interval` while a run is live or stopping, so Stop shows and
    /// settles (`cron.changed` only watches jobs.json, not the run ledger). Ends once nothing runs,
    /// when cancelled (the last Cron screen left), when the app is no longer in front, or when
    /// the gateway disconnects; `resumeFollowingLiveCronRuns` starts it again.
    func followLiveCronRuns(every interval: Duration = AdminTiming.cronLivePoll) async {
        let lifecycle = lifecycleGeneration
        while !Task.isCancelled, isLifecycleActive(lifecycle), settings.cronManage.pollsLiveRuns, cronLivePollMayRun {
            try? await Task.sleep(for: interval)
            if Task.isCancelled || !isLifecycleActive(lifecycle) || !cronLivePollMayRun { return }
            await pollCronManageJobs()
        }
    }

    /// The app came back to the front or the gateway reconnected: read the list once, then
    /// follow a live run again.
    func resumeFollowingLiveCronRuns(every interval: Duration = AdminTiming.cronLivePoll) async {
        guard !isShutDown, adminTasks.cronScreens > 0, cronLivePollMayRun else { return }
        let lifecycle = lifecycleGeneration
        await pollCronManageJobs()
        guard isLifecycleActive(lifecycle) else { return }
        keepFollowingLiveCronRuns(every: interval)
    }

    /// The app became active or inactive (`setAppActive`): the live poll stops while inactive and
    /// resumes with one read.
    func adminAppActiveChanged(_ active: Bool) {
        if active {
            guard !isShutDown, adminTasks.cronScreens > 0 else { return }
            Task { await resumeFollowingLiveCronRuns() }
        } else {
            stopFollowingLiveCronRuns()
        }
    }

    /// A Cron screen came on screen: follow a live run while any of them shows.
    func cronScreenShown(every interval: Duration = AdminTiming.cronLivePoll) {
        guard !isShutDown else { return }
        adminTasks.cronScreens += 1
        keepFollowingLiveCronRuns(every: interval)
    }

    /// A Cron screen left; the poll stops with the last one.
    func cronScreenLeft() {
        adminTasks.cronScreens = max(0, adminTasks.cronScreens - 1)
        if adminTasks.cronScreens == 0 { stopFollowingLiveCronRuns() }
    }

    /// Start the one poll of the job list, if a run is live, a Cron screen shows and none runs yet.
    func keepFollowingLiveCronRuns(every interval: Duration = AdminTiming.cronLivePoll) {
        guard !isShutDown, adminTasks.cronScreens > 0, adminTasks.cronLivePoll == nil,
              settings.cronManage.pollsLiveRuns, cronLivePollMayRun else { return }
        let lifecycle = lifecycleGeneration
        let token = UUID()
        adminTasks.cronLivePollToken = token
        adminTasks.cronLivePoll = Task { @MainActor [weak self] in
            await self?.followLiveCronRuns(every: interval)
            guard let self, self.isLifecycleActive(lifecycle), self.adminTasks.cronLivePollToken == token else { return }
            self.adminTasks.cronLivePoll = nil
            self.adminTasks.cronLivePollToken = nil
        }
    }

    func stopFollowingLiveCronRuns() {
        adminTasks.cronLivePoll?.cancel()
        adminTasks.cronLivePoll = nil
        adminTasks.cronLivePollToken = nil
    }

    /// List every profile's jobs, or the scope's only, and read the list again.
    func setCronShowsAllProfiles(_ all: Bool) async {
        guard settings.cronManage.showAllProfiles != all else { return }
        settings.cronManage.showAllProfiles = all
        await loadCronManage(force: true)
    }
}

// MARK: - Delegation routing

extension HermesAppModel {
    /// Drop unsaved profile-route edits: the routes, and the default, as the gateway last sent them.
    func discardDelegationProfileRoutes() {
        let routing = settings.delegation.routing?.value
        settings.delegation.profileRoutesDraft = routing?.profileRoutes ?? []
        settings.delegation.profileDefaultDraft = routing?.profileDefault
        settings.delegation.profileRoutesDirty = false
        settings.delegation.pendingDeleteProfileRouteName = nil
    }

    /// Remove a profile route from the draft once asked. The name travels with the call: the
    /// alert clears the staged one as it closes.
    func confirmRemoveDelegationProfileRoute(named name: String) {
        settings.delegation.pendingDeleteProfileRouteName = name
        confirmRemoveDelegationProfileRoute()
    }

    /// The profiles a new profile route can name: the gateway's, less those already routed.
    var delegationProfilesToRoute: [String] {
        let routed = Set(settings.delegation.profileRoutesDraft.map(\.name))
        return (settings.delegation.routing?.value?.profiles ?? []).filter { !routed.contains($0) }
    }
}

// MARK: - Billing

enum AdminBilling {
    /// Cents as dollars ("$12.34"), for a plan change's charge.
    static func dollars(cents: Int64) -> String {
        let sign = cents < 0 ? "-" : ""
        let magnitude = cents.magnitude
        let rest = magnitude % 100
        return "\(sign)$\(magnitude / 100).\(rest < 10 ? "0" : "")\(rest)"
    }
}
