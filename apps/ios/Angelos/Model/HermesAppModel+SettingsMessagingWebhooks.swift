import Foundation
import HermesCore
import Observation

/// Active Team Relay linking flow (`relay-link.tsx`).
struct ActiveRelayLinkState: Equatable, Sendable {
    var platform: String
    var platformName: String
    var code: RelayLinkCode
    var linkState: String
    /// Accounts linked when the code was minted: only an id not in this set proves a new link
    /// (`relay-link.tsx:87`).
    var linkedBefore: Set<String> = []
}

/// Active Telegram QR onboarding flow (`telegram-qr-setup.tsx`).
struct ActiveTelegramOnboardingState: Equatable, Sendable {
    var botName: String
    var start: TelegramOnboardingStart
    var status: TelegramOnboardingStatus
    var allowedUserIds: [String]
    var allowlistInput: String = ""
    var validationError: String?
    var busy = false

    /// Upstream answers `waiting` until Telegram confirms, then `ready` (`messaging.py:906-926`).
    var canApply: Bool { !busy && status.status == "ready" }
}

/// One-time webhook signing secret shown immediately after creation (`webhooks/index.tsx`, `Owner Decision 3`).
/// Stored only in transient UI memory and wiped on dismiss, pane leave, or scope switch.
struct WebhookCreatedSecretReveal: Equatable, Sendable {
    var name: String
    var url: String
    var secret: String
}

/// Draft for creating a new inbound webhook route (`webhooks/index.tsx`).
struct WebhookCreateDraft: Equatable, Sendable {
    var name: String = ""
    var description: String = ""
    var eventsText: String = ""
    /// Desktop's and the server's default (`webhooks/index.tsx:127`, `ops.py:228`).
    var deliver: String = "log"
    var deliverOnly: Bool = false
    var prompt: String = ""
    var skillsText: String = ""

    var validationError: String? {
        validateWebhookDraft(name: name, prompt: prompt, deliverOnly: deliverOnly)
    }

    func toRequest() -> WebhookCreateRequest {
        WebhookCreateRequest(
            name: name.trimmingCharacters(in: .whitespacesAndNewlines),
            description: description.trimmingCharacters(in: .whitespacesAndNewlines),
            events: splitAllowlistEntries(raw: eventsText),
            deliver: deliver.trimmingCharacters(in: .whitespacesAndNewlines),
            deliverOnly: deliverOnly,
            prompt: prompt.trimmingCharacters(in: .whitespacesAndNewlines),
            skills: splitAllowlistEntries(raw: skillsText)
        )
    }
}

/// Target for destructive confirmation when clearing a stored gateway messaging secret (`Owner Decision 2`).
struct MessagingClearEnvTarget: Equatable, Sendable {
    var platformId: String
    var platformName: String
    var key: String
    var label: String
}

/// Observable state for Settings -> Messaging & Pairing (`messaging/index.tsx`, `relay-link.tsx`, `telegram-qr-setup.tsx`).
/// Transient password drafts are cleared on save, pane leave, or scope change (`Owner Decision 3`).
struct SettingsMessagingState {
    var platforms: LoadState<[MessagingPlatformInfo]>?
    var pairing: LoadState<PairingState>?
    var relayLinks: LoadState<RelayLinksState>?

    var selectedPlatformId: String?
    /// Explicit edits only (platform id → key → value): saved values are never seeded in, so a
    /// Save sends just what the user changed and can't restore a revoked allowlist entry (`review P2`).
    var edits: [String: [String: String]] = [:]
    var platformTestResults: [String: MessagingPlatformTestResult] = [:]

    var activeRelayLink: ActiveRelayLinkState?
    var activeTelegramOnboarding: ActiveTelegramOnboardingState?
    var telegramOnboardingBusy = false
    var showTelegramOnboardingSheet = false

    var pendingClearEnv: MessagingClearEnvTarget?
    var pendingRevokePairing: PairingUser?
    var pendingClearPendingPlatform: String?
    var pendingUnlinkRelay: RelayLinkedAccount?

    var busy = false
    var savingPlatformId: String?
    var testingPlatformId: String?
    var pairingBusyKey: String?
    var relayBusy = false
    var error: String?
    var notice: String?

    /// Platforms Team Relay's shared bot carries (`relay_fronted`, desktop `index.tsx:840`).
    var relayFrontedPlatforms: [MessagingPlatformInfo] {
        platforms?.value?.filter(\.relayFronted) ?? []
    }

    mutating func clearSecretDrafts(platforms list: [MessagingPlatformInfo]? = nil) {
        let source = list ?? platforms?.value ?? []
        let secretKeysByPlatform: [String: Set<String>] = Dictionary(
            uniqueKeysWithValues: source.map { platform in
                (platform.id, Set(platform.envVars.filter(\.isPassword).map(\.key)))
            }
        )
        if secretKeysByPlatform.isEmpty {
            // If platforms metadata isn't loaded, wipe all edits defensively (`Owner Decision 3`).
            edits.removeAll()
        } else {
            for platformId in Array(edits.keys) {
                if let secretKeys = secretKeysByPlatform[platformId] {
                    for key in secretKeys {
                        edits[platformId]?.removeValue(forKey: key)
                    }
                } else {
                    edits.removeValue(forKey: platformId)
                }
            }
        }
        pendingClearEnv = nil
    }

    mutating func clearForScopeSwitch() {
        platforms = nil
        pairing = nil
        relayLinks = nil
        selectedPlatformId = nil
        edits.removeAll()
        platformTestResults.removeAll()
        activeRelayLink = nil
        activeTelegramOnboarding = nil
        telegramOnboardingBusy = false
        showTelegramOnboardingSheet = false
        pendingClearEnv = nil
        pendingRevokePairing = nil
        pendingClearPendingPlatform = nil
        pendingUnlinkRelay = nil
        busy = false
        savingPlatformId = nil
        testingPlatformId = nil
        pairingBusyKey = nil
        relayBusy = false
        error = nil
        notice = nil
    }
}

/// Observable state for Settings -> Webhooks (`webhooks/index.tsx`).
struct SettingsWebhooksState {
    var webhooks: LoadState<WebhooksState>?
    var selectedName: String?
    var searchQuery: String = ""

    var showCreateSheet = false
    var createDraft = WebhookCreateDraft()
    var createdSecret: WebhookCreatedSecretReveal?
    var pendingDeleteName: String?

    var busy = false
    var error: String?
    var notice: String?

    mutating func clearCreatedSecret() {
        createdSecret = nil
    }

    mutating func clearForScopeSwitch() {
        webhooks = nil
        selectedName = nil
        searchQuery = ""
        showCreateSheet = false
        createDraft = WebhookCreateDraft()
        clearCreatedSecret()
        pendingDeleteName = nil
        busy = false
        error = nil
        notice = nil
    }
}

extension HermesAppModel {
    // MARK: - Messaging & Pairing

    func loadSettingsMessaging(force: Bool = false, silent: Bool = false) async {
        guard let scope = ensureSettingsScope() else { return }
        let generation = settingsTasks.generation
        let needLoad = force
            || settings.messaging.platforms == nil
            || settings.messaging.pairing == nil
            || settings.messaging.relayLinks == nil
        guard needLoad else { return }

        if !silent {
            if settings.messaging.platforms?.value == nil { settings.messaging.platforms = .loading }
            if settings.messaging.pairing?.value == nil { settings.messaging.pairing = .loading }
            if settings.messaging.relayLinks?.value == nil { settings.messaging.relayLinks = .loading }
            settings.messaging.error = nil
        }

        async let platformsReq: Result<[MessagingPlatformInfo], Error> = {
            do {
                return .success(try await client.messagingPlatformsList(gatewayId: scope.gatewayId, profile: scope.profile))
            } catch {
                return .failure(error)
            }
        }()
        async let pairingReq: Result<PairingState, Error> = {
            do {
                return .success(try await client.pairingList(gatewayId: scope.gatewayId, profile: scope.profile))
            } catch {
                return .failure(error)
            }
        }()
        async let relayReq: Result<RelayLinksState, Error> = {
            do {
                return .success(try await client.messagingRelayLinks(gatewayId: scope.gatewayId, profile: scope.profile))
            } catch {
                return .failure(error)
            }
        }()

        let (platformsRes, pairingRes, relayRes) = await (platformsReq, pairingReq, relayReq)
        guard stillSettingsScoped(scope, generation) else { return }

        switch platformsRes {
        case .success(let list):
            settings.messaging.platforms = .loaded(list)
            if settings.messaging.selectedPlatformId == nil
                || !list.contains(where: { $0.id == settings.messaging.selectedPlatformId })
            {
                settings.messaging.selectedPlatformId = list.first?.id
            }
        case .failure(let err):
            let msg = err.hermesMessage
            settings.messaging.platforms = .failed(msg)
            if !silent { settings.messaging.error = msg }
        }

        switch pairingRes {
        case .success(let state):
            settings.messaging.pairing = .loaded(state)
        case .failure(let err):
            settings.messaging.pairing = .failed(err.hermesMessage)
        }

        switch relayRes {
        case .success(let links):
            settings.messaging.relayLinks = .loaded(links)
        case .failure(let err):
            settings.messaging.relayLinks = .failed(err.hermesMessage)
        }
    }

    /// `platforms.changed` (as often as every 5 s): re-read only the platform list, keeping drafts,
    /// and on failure the last rows (desktop's `refreshPlatforms(true)`, `messaging/index.tsx:305-313`).
    /// The saved values are never seeded into `edits` (`review P2`): the buffer holds only explicit
    /// edits, so a Save can't restore a value another client revoked.
    func refreshMessagingPlatforms() async {
        guard settings.messaging.platforms?.value != nil, let scope = settings.scope else { return }
        let generation = settingsTasks.generation
        guard let list = try? await client.messagingPlatformsList(gatewayId: scope.gatewayId, profile: scope.profile),
              stillSettingsScoped(scope, generation)
        else { return }
        settings.messaging.platforms = .loaded(list)
    }

    /// `pairing.changed`: re-read only the pairing rows; a failure keeps the last ones
    /// (`messaging/index.tsx:241-255`).
    func refreshMessagingPairing() async {
        guard settings.messaging.pairing?.value != nil, let scope = settings.scope else { return }
        let generation = settingsTasks.generation
        guard let state = try? await client.pairingList(gatewayId: scope.gatewayId, profile: scope.profile),
              stillSettingsScoped(scope, generation)
        else { return }
        settings.messaging.pairing = .loaded(state)
    }

    func setMessagingEdit(platformId: String, key: String, value: String) {
        var map = settings.messaging.edits[platformId] ?? [:]
        map[key] = value
        settings.messaging.edits[platformId] = map
    }

    func messagingAllowlistEntries(platformId: String, key: String) -> [String] {
        let raw = settings.messaging.edits[platformId]?[key]
            ?? settings.messaging.platforms?.value?
                .first(where: { $0.id == platformId })?
                .envVars.first(where: { $0.key == key })?
                .value
            ?? ""
        return splitAllowlistEntries(raw: raw)
    }

    func addMessagingAllowlistEntry(platformId: String, key: String, rawEntry: String) {
        let additions = splitAllowlistEntries(raw: rawEntry)
        guard !additions.isEmpty else { return }
        var entries = messagingAllowlistEntries(platformId: platformId, key: key)
        for item in additions where !entries.contains(item) {
            entries.append(item)
        }
        setMessagingEdit(platformId: platformId, key: key, value: joinAllowlistEntries(entries: entries))
    }

    func removeMessagingAllowlistEntry(platformId: String, key: String, entry: String) {
        var entries = messagingAllowlistEntries(platformId: platformId, key: key)
        entries.removeAll(where: { $0 == entry })
        setMessagingEdit(platformId: platformId, key: key, value: joinAllowlistEntries(entries: entries))
    }

    @discardableResult
    func toggleMessagingPlatformEnabled(_ platform: MessagingPlatformInfo, enabled: Bool) async -> Bool {
        guard let scope = settingsWriteScope() else { return false }
        let generation = settingsTasks.generation
        settings.messaging.savingPlatformId = platform.id
        settings.messaging.error = nil
        settings.messaging.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.messaging.savingPlatformId = nil
            }
        }

        do {
            let outcome = try await client.messagingPlatformUpdate(
                gatewayId: scope.gatewayId,
                platformId: platform.id,
                profile: scope.profile,
                enabled: enabled,
                env: [],
                clearEnv: []
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            let verb = enabled ? "Enabled" : "Disabled"
            if outcome.hotServed {
                settings.messaging.notice = "\(verb) \(platform.name)."
            } else {
                // `Owner Decision 1`: never auto-restart gateway; surface manual restart note.
                settings.messaging.notice = "\(verb) \(platform.name). Restart the gateway manually to apply platform changes."
            }
            await loadSettingsMessaging(force: true, silent: true)
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.messaging.error = error.hermesMessage
            return false
        }
    }

    /// Save edited environment variables for a messaging platform (`PUT /api/messaging/platforms/{id}`).
    /// Only explicit edits are sent (`review P2`): an untouched key is left as the gateway last
    /// reported it, so a Save can't restore an allowlist entry another client revoked. Password
    /// drafts are scrubbed from memory immediately upon staging (`Owner Decision 3`).
    @discardableResult
    func saveMessagingPlatformEnv(_ platform: MessagingPlatformInfo) async -> Bool {
        guard let scope = settingsWriteScope() else { return false }
        let generation = settingsTasks.generation
        let platformEdits = settings.messaging.edits[platform.id] ?? [:]

        var envUpdates: [MessagingPlatformEnvUpdate] = []
        var clearKeys: [String] = []
        for envVar in platform.envVars {
            guard let raw = platformEdits[envVar.key] else { continue }
            let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            if envVar.isPassword {
                if !trimmed.isEmpty {
                    envUpdates.append(MessagingPlatformEnvUpdate(key: envVar.key, value: trimmed))
                }
                // Clear transient password input immediately (`Owner Decision 3`).
                settings.messaging.edits[platform.id]?.removeValue(forKey: envVar.key)
            } else {
                if trimmed != envVar.value.trimmingCharacters(in: .whitespacesAndNewlines) {
                    if trimmed.isEmpty && envVar.isSet {
                        clearKeys.append(envVar.key)
                    } else {
                        envUpdates.append(MessagingPlatformEnvUpdate(key: envVar.key, value: trimmed))
                    }
                }
            }
        }

        guard !envUpdates.isEmpty || !clearKeys.isEmpty else {
            settings.messaging.notice = "No changes to save for \(platform.name)."
            return true
        }

        settings.messaging.savingPlatformId = platform.id
        settings.messaging.error = nil
        settings.messaging.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.messaging.savingPlatformId = nil
            }
        }

        do {
            let outcome = try await client.messagingPlatformUpdate(
                gatewayId: scope.gatewayId,
                platformId: platform.id,
                profile: scope.profile,
                enabled: nil,
                env: envUpdates,
                clearEnv: clearKeys
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            if outcome.hotServed {
                settings.messaging.notice = "Saved \(platform.name) configuration."
            } else {
                settings.messaging.notice = "Saved \(platform.name) configuration. Restart the gateway manually to apply changes."
            }
            await loadSettingsMessaging(force: true, silent: true)
            // The gateway has the edits now: drop them, so the screen and the next Save follow the
            // gateway (an entry another client revoked stays revoked). One typed meanwhile stays.
            guard stillSettingsScoped(scope, generation) else { return true }
            for (key, value) in platformEdits where settings.messaging.edits[platform.id]?[key] == value {
                settings.messaging.edits[platform.id]?.removeValue(forKey: key)
            }
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.messaging.error = error.hermesMessage
            return false
        }
    }

    func requestClearMessagingPlatformEnv(platform: MessagingPlatformInfo, envVar: MessagingEnvVarInfo) {
        settings.messaging.pendingClearEnv = MessagingClearEnvTarget(
            platformId: platform.id,
            platformName: platform.name,
            key: envVar.key,
            label: envVar.label.isEmpty ? envVar.key : envVar.label
        )
    }

    /// The dialog clears `pendingClearEnv` as it closes, before this runs, so it passes the target.
    @discardableResult
    func confirmClearMessagingPlatformEnv(_ confirmed: MessagingClearEnvTarget? = nil) async -> Bool {
        guard let scope = settingsWriteScope(), let target = confirmed ?? settings.messaging.pendingClearEnv else {
            settings.messaging.pendingClearEnv = nil
            return false
        }
        settings.messaging.pendingClearEnv = nil
        settings.messaging.edits[target.platformId]?.removeValue(forKey: target.key)

        let generation = settingsTasks.generation
        settings.messaging.savingPlatformId = target.platformId
        settings.messaging.error = nil
        settings.messaging.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.messaging.savingPlatformId = nil
            }
        }

        do {
            let outcome = try await client.messagingPlatformUpdate(
                gatewayId: scope.gatewayId,
                platformId: target.platformId,
                profile: scope.profile,
                enabled: nil,
                env: [],
                clearEnv: [target.key]
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            if outcome.hotServed {
                settings.messaging.notice = "Cleared \(target.label) for \(target.platformName)."
            } else {
                settings.messaging.notice = "Cleared \(target.label) for \(target.platformName). Restart the gateway manually to apply."
            }
            await loadSettingsMessaging(force: true, silent: true)
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.messaging.error = error.hermesMessage
            return false
        }
    }

    @discardableResult
    func testMessagingPlatform(_ platform: MessagingPlatformInfo) async -> MessagingPlatformTestResult? {
        guard let scope = settingsWriteScope() else { return nil }
        let generation = settingsTasks.generation
        settings.messaging.testingPlatformId = platform.id
        settings.messaging.error = nil
        settings.messaging.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.messaging.testingPlatformId = nil
            }
        }

        do {
            let result = try await client.messagingPlatformTest(
                gatewayId: scope.gatewayId,
                platformId: platform.id,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, generation) else { return nil }
            settings.messaging.platformTestResults[platform.id] = result
            if result.ok {
                if let posture = result.authPosture {
                    settings.messaging.notice = "\(platform.name): \(result.message) (auth posture: \(posture))"
                } else {
                    settings.messaging.notice = "\(platform.name): \(result.message)"
                }
            } else {
                settings.messaging.error = "\(platform.name): \(result.message)"
            }
            await loadSettingsMessaging(force: true, silent: true)
            return result
        } catch {
            guard stillSettingsScoped(scope, generation) else { return nil }
            settings.messaging.error = error.hermesMessage
            return nil
        }
    }

    // MARK: - Team Relay

    @discardableResult
    func startRelayLink(platform: String, pollIntervalOverride: Duration? = nil) async -> Bool {
        guard let scope = settingsWriteScope() else { return false }
        let generation = settingsTasks.generation
        settingsTasks.relayPollTask?.cancel()
        settingsTasks.relayPollTask = nil
        settings.messaging.activeRelayLink = nil
        settings.messaging.relayBusy = true
        settings.messaging.error = nil
        settings.messaging.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.messaging.relayBusy = false
            }
        }

        do {
            // Snapshot what is linked now: a failed read must not make every account "new"
            // (`relay-link.tsx:200-210`).
            let before = try await client.messagingRelayLinks(gatewayId: scope.gatewayId, profile: scope.profile)
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.messaging.relayLinks = .loaded(before)
            let code = try await client.messagingRelayRequestLink(
                gatewayId: scope.gatewayId,
                platform: platform,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            let name = settings.messaging.platforms?.value?.first(where: { $0.id == platform })?.name
                ?? platform.capitalized
            settings.messaging.activeRelayLink = ActiveRelayLinkState(
                platform: platform,
                platformName: name,
                code: code,
                linkState: "pending",
                linkedBefore: Set(Self.relayAccounts(before, platform: platform).map(\.platformUserId))
            )
            let interval = pollIntervalOverride ?? .seconds(3)
            settingsTasks.relayPollTask = Task { @MainActor [weak self] in
                guard let self else { return }
                await self.pollRelayLinkLoop(
                    scope: scope,
                    generation: generation,
                    code: code.code,
                    interval: interval
                )
            }
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.messaging.error = error.hermesMessage
            return false
        }
    }

    private static func relayAccounts(_ links: RelayLinksState, platform: String) -> [RelayLinkedAccount] {
        links.platforms.filter { $0.platform == platform }.flatMap(\.accounts)
    }

    /// Desktop's poll (`relay-link.tsx:120-185`): `pending` waits; `refused` ends it; anything else
    /// (`inactive`: used, expired or unknown) re-reads the accounts, and only a new account id
    /// proves the link. Five failed polls in a row, or one past the code's expiry, end it.
    private func pollRelayLinkLoop(
        scope: ProfileScope,
        generation: Int,
        code: String,
        interval: Duration
    ) async {
        var failures = 0
        // A backstop for a code with no readable expiry (about 30 minutes at 3 s).
        for _ in 0..<600 {
            try? await Task.sleep(for: interval)
            if Task.isCancelled { return }
            guard stillSettingsScoped(scope, generation),
                  let active = settings.messaging.activeRelayLink, active.code.code == code
            else { return }
            let expired = CronSchedule.date(active.code.expiresAt).map { Date() >= $0 } ?? false

            let state: String
            do {
                state = try await client.messagingRelayLinkState(
                    gatewayId: scope.gatewayId,
                    code: code,
                    profile: scope.profile
                ).state
                failures = 0
            } catch {
                guard stillSettingsScoped(scope, generation),
                      settings.messaging.activeRelayLink?.code.code == code
                else { return }
                failures += 1
                // A gateway too old for the route will not grow one (`Owner Decision 5`).
                var tooOld = false
                if case HermesError.Unavailable = error { tooOld = true }
                if failures >= 5 || expired || tooOld {
                    endRelayLink(error: error.hermesMessage)
                    return
                }
                continue
            }
            guard stillSettingsScoped(scope, generation),
                  settings.messaging.activeRelayLink?.code.code == code
            else { return }
            settings.messaging.activeRelayLink?.linkState = state

            if state == "pending" && !expired { continue }
            if state == "refused" {
                endRelayLink(error: "\(active.platformName) refused the link. Get a new code and try again.")
                return
            }

            let after: RelayLinksState
            do {
                after = try await client.messagingRelayLinks(gatewayId: scope.gatewayId, profile: scope.profile)
            } catch {
                guard stillSettingsScoped(scope, generation) else { return }
                endRelayLink(error: error.hermesMessage)
                return
            }
            guard stillSettingsScoped(scope, generation),
                  settings.messaging.activeRelayLink?.code.code == code
            else { return }
            settings.messaging.relayLinks = .loaded(after)
            let accounts = Self.relayAccounts(after, platform: active.platform)
            if accounts.contains(where: { !active.linkedBefore.contains($0.platformUserId) }) {
                endRelayLink(notice: "\(active.platformName) account linked. Message the bot to talk to your agent.")
            } else if expired {
                endRelayLink(error: "That code expired before it was used. Get a new code and try again.")
            } else {
                endRelayLink(notice: "The code is no longer active and no new account appeared. If your "
                    + "\(active.platformName) account isn't listed, get a new code and try again.")
            }
            return
        }
        guard stillSettingsScoped(scope, generation),
              settings.messaging.activeRelayLink?.code.code == code
        else { return }
        endRelayLink(error: "That code expired before it was used. Get a new code and try again.")
    }

    private func endRelayLink(error: String? = nil, notice: String? = nil) {
        settings.messaging.activeRelayLink = nil
        settingsTasks.relayPollTask = nil
        if let error { settings.messaging.error = error }
        if let notice { settings.messaging.notice = notice }
    }

    func dismissActiveRelayLink() {
        settingsTasks.relayPollTask?.cancel()
        settingsTasks.relayPollTask = nil
        settings.messaging.activeRelayLink = nil
    }

    func requestUnlinkRelayAccount(_ account: RelayLinkedAccount) {
        settings.messaging.pendingUnlinkRelay = account
    }

    @discardableResult
    func confirmUnlinkRelayAccount(_ confirmed: RelayLinkedAccount? = nil) async -> Bool {
        guard let scope = settingsWriteScope(), let target = confirmed ?? settings.messaging.pendingUnlinkRelay else {
            settings.messaging.pendingUnlinkRelay = nil
            return false
        }
        settings.messaging.pendingUnlinkRelay = nil
        let generation = settingsTasks.generation
        settings.messaging.relayBusy = true
        settings.messaging.error = nil
        settings.messaging.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.messaging.relayBusy = false
            }
        }

        do {
            _ = try await client.messagingRelayUnlink(
                gatewayId: scope.gatewayId,
                platform: target.platform,
                platformUserId: target.platformUserId,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            let who = target.username ?? target.displayName ?? target.platformUserId
            settings.messaging.notice = "Unlinked \(who) from Team Relay."
            await loadSettingsMessaging(force: true, silent: true)
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.messaging.error = error.hermesMessage
            return false
        }
    }

    // MARK: - Telegram QR Onboarding

    func openTelegramOnboardingSheet() {
        settings.messaging.error = nil
        settings.messaging.showTelegramOnboardingSheet = true
    }

    @discardableResult
    func startTelegramOnboarding(botName: String? = nil, pollIntervalOverride: Duration? = nil) async -> Bool {
        guard !isShutDown, let scope = settingsWriteScope() else { return false }
        let lifecycle = lifecycleGeneration
        let generation = settingsTasks.generation
        // Each attempt gets a token; Cancel or dismiss invalidates it, so a late response can't
        // reopen the sheet or start polling (`review P2`).
        let token = UUID()
        settingsTasks.telegramSetupToken = token
        settingsTasks.telegramOnboardingPollTask?.cancel()
        settingsTasks.telegramOnboardingPollTask = nil
        settings.messaging.telegramOnboardingBusy = true
        settings.messaging.error = nil
        defer {
            if isLifecycleActive(lifecycle), stillSettingsScoped(scope, generation) {
                settings.messaging.telegramOnboardingBusy = false
            }
        }

        let cleanName = botName?.trimmingCharacters(in: .whitespacesAndNewlines)
        let argName = (cleanName?.isEmpty == false) ? cleanName : nil

        do {
            let start = try await client.telegramOnboardingStart(
                gatewayId: scope.gatewayId,
                botName: argName,
                profile: scope.profile
            )
            guard isLifecycleActive(lifecycle), stillSettingsScoped(scope, generation), settingsTasks.telegramSetupToken == token else {
                // Cancelled or rescope while starting (not app shutdown or removed gateway):
                // cancel the late pairing on its scope.
                if isLifecycleActive(lifecycle), gateway(scope.gatewayId) != nil {
                    _ = try? await client.telegramOnboardingCancel(
                        gatewayId: scope.gatewayId,
                        pairingId: start.pairingId,
                        profile: scope.profile
                    )
                }
                return false
            }
            settings.messaging.showTelegramOnboardingSheet = true
            settings.messaging.activeTelegramOnboarding = ActiveTelegramOnboardingState(
                botName: argName ?? "",
                start: start,
                status: TelegramOnboardingStatus(
                    status: "waiting",
                    botUsername: nil,
                    ownerUserId: nil,
                    errorMessage: nil
                ),
                allowedUserIds: []
            )

            let interval = pollIntervalOverride ?? .seconds(2)
            settingsTasks.telegramOnboardingPollTask = Task { @MainActor [weak self] in
                guard let self, self.isLifecycleActive(lifecycle) else { return }
                await self.pollTelegramOnboardingLoop(
                    scope: scope,
                    generation: generation,
                    lifecycle: lifecycle,
                    pairingId: start.pairingId,
                    interval: interval,
                    token: token
                )
            }
            return true
        } catch {
            guard isLifecycleActive(lifecycle), stillSettingsScoped(scope, generation), settingsTasks.telegramSetupToken == token else { return false }
            settings.messaging.error = error.hermesMessage
            return false
        }
    }

    /// Desktop's poll (`telegram-qr-setup.tsx:96-150`): `waiting` until Telegram confirms, then
    /// `ready`. A 410 (expired or claimed) ends it; a passing failure keeps polling with a hint.
    private func pollTelegramOnboardingLoop(
        scope: ProfileScope,
        generation: Int,
        lifecycle: UInt64,
        pairingId: String,
        interval: Duration,
        token: UUID
    ) async {
        let expiresAt = CronSchedule.date(settings.messaging.activeTelegramOnboarding?.start.expiresAt)
        for attempt in 0... {
            try? await Task.sleep(for: interval)
            if Task.isCancelled { return }
            guard isLifecycleActive(lifecycle),
                  stillSettingsScoped(scope, generation),
                  settingsTasks.telegramSetupToken == token,
                  settings.messaging.activeTelegramOnboarding?.start.pairingId == pairingId
            else { return }
            // Past its expiry the gateway has dropped the pairing and answers 404
            // (`messaging.py:841-861`); with no readable expiry, stop after about six minutes. A
            // far-off (or wrong) expiry still stops at an hour's worth of polls.
            if expiresAt.map({ Date() >= $0 }) ?? (attempt >= 180) || attempt >= 1800 {
                markTelegramOnboardingExpired(pairingId)
                return
            }

            do {
                let status = try await client.telegramOnboardingStatus(
                    gatewayId: scope.gatewayId,
                    pairingId: pairingId,
                    profile: scope.profile
                )
                guard isLifecycleActive(lifecycle),
                      stillSettingsScoped(scope, generation),
                      settingsTasks.telegramSetupToken == token,
                      var current = settings.messaging.activeTelegramOnboarding,
                      current.start.pairingId == pairingId
                else { return }

                current.status = status
                if let ownerId = status.ownerUserId,
                   validateTelegramUserId(raw: ownerId),
                   !current.allowedUserIds.contains(ownerId)
                {
                    current.allowedUserIds.insert(ownerId, at: 0)
                }
                settings.messaging.activeTelegramOnboarding = current

                if status.status == "ready" {
                    settingsTasks.telegramOnboardingPollTask = nil
                    return
                }
            } catch {
                guard isLifecycleActive(lifecycle),
                      stillSettingsScoped(scope, generation),
                      settingsTasks.telegramSetupToken == token,
                      var current = settings.messaging.activeTelegramOnboarding,
                      current.start.pairingId == pairingId
                else { return }

                let msg = error.hermesMessage
                if isTelegramOnboardingExpiredError(message: msg) {
                    markTelegramOnboardingExpired(pairingId)
                    return
                }
                current.status = TelegramOnboardingStatus(
                    status: current.status.status,
                    botUsername: current.status.botUsername,
                    ownerUserId: current.status.ownerUserId,
                    errorMessage: "Still waiting for Telegram. Retrying after: \(msg)"
                )
                settings.messaging.activeTelegramOnboarding = current
            }
        }
    }

    private func markTelegramOnboardingExpired(_ pairingId: String) {
        guard var current = settings.messaging.activeTelegramOnboarding,
              current.start.pairingId == pairingId
        else { return }
        current.status = TelegramOnboardingStatus(
            status: "expired",
            botUsername: current.status.botUsername,
            ownerUserId: current.status.ownerUserId,
            errorMessage: "Telegram pairing expired. Start a new QR setup to try again."
        )
        settings.messaging.activeTelegramOnboarding = current
        settingsTasks.telegramOnboardingPollTask = nil
    }

    func addTelegramOnboardingAllowedUserId(_ raw: String) {
        guard var current = settings.messaging.activeTelegramOnboarding else { return }
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        guard validateTelegramUserId(raw: trimmed) else {
            current.validationError = "Telegram user IDs must be numeric (5-20 digits)."
            settings.messaging.activeTelegramOnboarding = current
            return
        }
        if !current.allowedUserIds.contains(trimmed) {
            current.allowedUserIds.append(trimmed)
        }
        current.allowlistInput = ""
        current.validationError = nil
        settings.messaging.activeTelegramOnboarding = current
    }

    func removeTelegramOnboardingAllowedUserId(_ id: String) {
        guard var current = settings.messaging.activeTelegramOnboarding else { return }
        current.allowedUserIds.removeAll(where: { $0 == id })
        settings.messaging.activeTelegramOnboarding = current
    }

    @discardableResult
    func applyTelegramOnboarding() async -> Bool {
        guard !isShutDown,
              let scope = settingsWriteScope(),
              var current = settings.messaging.activeTelegramOnboarding,
              let token = settingsTasks.telegramSetupToken
        else { return false }

        let lifecycle = lifecycleGeneration
        let generation = settingsTasks.generation
        current.busy = true
        current.validationError = nil
        settings.messaging.activeTelegramOnboarding = current

        do {
            let outcome = try await client.telegramOnboardingApply(
                gatewayId: scope.gatewayId,
                pairingId: current.start.pairingId,
                allowedUserIds: current.allowedUserIds,
                profile: scope.profile
            )
            guard isLifecycleActive(lifecycle), stillSettingsScoped(scope, generation), settingsTasks.telegramSetupToken == token else { return false }
            settingsTasks.telegramOnboardingPollTask?.cancel()
            settingsTasks.telegramOnboardingPollTask = nil
            settings.messaging.activeTelegramOnboarding = nil
            settings.messaging.showTelegramOnboardingSheet = false

            let botLabel = outcome.botUsername.map { "@\($0)" } ?? "Telegram bot"
            if outcome.needsRestart && !outcome.hotServed && !outcome.restartStarted {
                // `Owner Decision 1`: never trigger automatic restart; instruct manual restart.
                settings.messaging.notice = "Configured \(botLabel). Restart the gateway manually to connect it."
            } else {
                settings.messaging.notice = "Connected \(botLabel)."
            }
            await loadSettingsMessaging(force: true, silent: true)
            return true
        } catch {
            guard isLifecycleActive(lifecycle),
                  stillSettingsScoped(scope, generation),
                  settingsTasks.telegramSetupToken == token,
                  var active = settings.messaging.activeTelegramOnboarding
            else { return false }
            active.busy = false
            active.validationError = error.hermesMessage
            settings.messaging.activeTelegramOnboarding = active
            return false
        }
    }

    func cancelTelegramOnboarding() async {
        let lifecycle = lifecycleGeneration
        // Invalidate the attempt first: a Start/Apply/poll response still in flight is dropped.
        settingsTasks.telegramSetupToken = nil
        settingsTasks.telegramOnboardingPollTask?.cancel()
        settingsTasks.telegramOnboardingPollTask = nil
        let pairingId = settings.messaging.activeTelegramOnboarding?.start.pairingId
        settings.messaging.activeTelegramOnboarding = nil
        settings.messaging.showTelegramOnboardingSheet = false

        guard isLifecycleActive(lifecycle), let scope = settingsWriteScope(), let pairingId else { return }
        _ = try? await client.telegramOnboardingCancel(
            gatewayId: scope.gatewayId,
            pairingId: pairingId,
            profile: scope.profile
        )
    }

    // MARK: - DM Pairing

    @discardableResult
    func approvePairingRequest(_ request: PairingUser) async -> Bool {
        guard !isShutDown, let scope = settingsWriteScope(), let requestId = request.requestId, !requestId.isEmpty else {
            return false
        }
        let lifecycle = lifecycleGeneration
        let generation = settingsTasks.generation
        settings.messaging.pairingBusyKey = request.id
        settings.messaging.error = nil
        settings.messaging.notice = nil
        defer {
            if isLifecycleActive(lifecycle), stillSettingsScoped(scope, generation) {
                settings.messaging.pairingBusyKey = nil
            }
        }

        do {
            let approved = try await client.pairingApprove(
                gatewayId: scope.gatewayId,
                platform: request.platform,
                requestId: requestId,
                profile: scope.profile
            )
            guard isLifecycleActive(lifecycle), stillSettingsScoped(scope, generation) else { return false }
            let who = approved?.username ?? approved?.displayName ?? request.userId
            settings.messaging.notice = "Approved \(who) on \(request.platform)."
            await loadSettingsMessaging(force: true, silent: true)
            return true
        } catch {
            guard isLifecycleActive(lifecycle), stillSettingsScoped(scope, generation) else { return false }
            settings.messaging.error = error.hermesMessage
            return false
        }
    }

    func requestRevokePairing(_ user: PairingUser) {
        settings.messaging.pendingRevokePairing = user
    }

    @discardableResult
    func confirmRevokePairing(_ confirmed: PairingUser? = nil) async -> Bool {
        guard !isShutDown, let scope = settingsWriteScope(), let user = confirmed ?? settings.messaging.pendingRevokePairing else {
            settings.messaging.pendingRevokePairing = nil
            return false
        }
        settings.messaging.pendingRevokePairing = nil
        let lifecycle = lifecycleGeneration
        let generation = settingsTasks.generation
        settings.messaging.pairingBusyKey = user.id
        settings.messaging.error = nil
        settings.messaging.notice = nil
        defer {
            if isLifecycleActive(lifecycle), stillSettingsScoped(scope, generation) {
                settings.messaging.pairingBusyKey = nil
            }
        }

        do {
            _ = try await client.pairingRevoke(
                gatewayId: scope.gatewayId,
                platform: user.platform,
                userId: user.userId,
                profile: scope.profile
            )
            guard isLifecycleActive(lifecycle), stillSettingsScoped(scope, generation) else { return false }
            let who = user.username ?? user.displayName ?? user.userId
            settings.messaging.notice = "Revoked pairing for \(who) on \(user.platform)."
            await loadSettingsMessaging(force: true, silent: true)
            return true
        } catch {
            guard isLifecycleActive(lifecycle), stillSettingsScoped(scope, generation) else { return false }
            settings.messaging.error = error.hermesMessage
            return false
        }
    }

    func requestClearPendingPairing(platform: String? = nil) {
        settings.messaging.pendingClearPendingPlatform = platform ?? ""
    }

    @discardableResult
    func confirmClearPendingPairing(_ confirmed: String? = nil) async -> Bool {
        guard !isShutDown, let scope = settingsWriteScope(),
              let rawPlatform = confirmed ?? settings.messaging.pendingClearPendingPlatform
        else {
            settings.messaging.pendingClearPendingPlatform = nil
            return false
        }
        settings.messaging.pendingClearPendingPlatform = nil
        let platform: String? = rawPlatform.isEmpty ? nil : rawPlatform
        let lifecycle = lifecycleGeneration
        let generation = settingsTasks.generation
        settings.messaging.busy = true
        settings.messaging.error = nil
        settings.messaging.notice = nil
        defer {
            if isLifecycleActive(lifecycle), stillSettingsScoped(scope, generation) {
                settings.messaging.busy = false
            }
        }

        do {
            let cleared = try await client.pairingClearPending(
                gatewayId: scope.gatewayId,
                platform: platform,
                profile: scope.profile
            )
            guard isLifecycleActive(lifecycle), stillSettingsScoped(scope, generation) else { return false }
            settings.messaging.notice = "Cleared \(cleared) pending pairing request(s)."
            await loadSettingsMessaging(force: true, silent: true)
            return true
        } catch {
            guard isLifecycleActive(lifecycle), stillSettingsScoped(scope, generation) else { return false }
            settings.messaging.error = error.hermesMessage
            return false
        }
    }

    // MARK: - Webhooks

    func loadSettingsWebhooks(force: Bool = false) async {
        guard let scope = ensureSettingsScope() else { return }
        let generation = settingsTasks.generation
        let needLoad = force || settings.webhooks.webhooks == nil
        guard needLoad else { return }

        if settings.webhooks.webhooks?.value == nil { settings.webhooks.webhooks = .loading }
        settings.webhooks.error = nil

        do {
            let state = try await client.webhooksList(gatewayId: scope.gatewayId, profile: scope.profile)
            guard stillSettingsScoped(scope, generation) else { return }
            settings.webhooks.webhooks = .loaded(state)
            if settings.webhooks.selectedName == nil
                || !state.subscriptions.contains(where: { $0.name == settings.webhooks.selectedName })
            {
                settings.webhooks.selectedName = state.subscriptions.first?.name
            }
        } catch {
            guard stillSettingsScoped(scope, generation) else { return }
            let msg = error.hermesMessage
            settings.webhooks.webhooks = .failed(msg)
            settings.webhooks.error = msg
        }
    }

    @discardableResult
    func enableWebhooks() async -> Bool {
        guard let scope = settingsWriteScope() else { return false }
        let generation = settingsTasks.generation
        settings.webhooks.busy = true
        settings.webhooks.error = nil
        settings.webhooks.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.webhooks.busy = false
            }
        }

        do {
            let outcome = try await client.webhooksEnable(gatewayId: scope.gatewayId, profile: scope.profile)
            guard stillSettingsScoped(scope, generation) else { return false }
            if outcome.needsRestart && !outcome.hotReloaded {
                // `Owner Decision 1`: prompt manual gateway restart.
                settings.webhooks.notice = "Webhooks enabled. Restart the gateway manually to activate inbound routes."
            } else {
                settings.webhooks.notice = "Webhooks enabled."
            }
            await loadSettingsWebhooks(force: true)
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.webhooks.error = error.hermesMessage
            return false
        }
    }

    func openCreateWebhookSheet() {
        settings.webhooks.createDraft = WebhookCreateDraft()
        settings.webhooks.error = nil
        settings.webhooks.showCreateSheet = true
    }

    @discardableResult
    func createWebhook() async -> Bool {
        guard let scope = settingsWriteScope() else { return false }
        if let err = settings.webhooks.createDraft.validationError {
            settings.webhooks.error = err
            return false
        }
        let generation = settingsTasks.generation
        let req = settings.webhooks.createDraft.toRequest()
        settings.webhooks.busy = true
        settings.webhooks.error = nil
        settings.webhooks.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.webhooks.busy = false
            }
        }

        do {
            let outcome = try await client.webhookCreate(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                request: req
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.webhooks.showCreateSheet = false
            settings.webhooks.createDraft = WebhookCreateDraft()
            settings.webhooks.selectedName = outcome.route.name
            settings.webhooks.createdSecret = WebhookCreatedSecretReveal(
                name: outcome.route.name,
                url: outcome.route.url,
                secret: outcome.secret
            )
            settings.webhooks.notice = "Created webhook \"\(outcome.route.name)\"."
            await loadSettingsWebhooks(force: true)
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.webhooks.error = error.hermesMessage
            return false
        }
    }

    func dismissCreatedWebhookSecret() {
        settings.webhooks.clearCreatedSecret()
    }

    @discardableResult
    func toggleWebhookEnabled(name: String, enabled: Bool) async -> Bool {
        guard let scope = settingsWriteScope() else { return false }
        let generation = settingsTasks.generation
        settings.webhooks.busy = true
        settings.webhooks.error = nil
        settings.webhooks.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.webhooks.busy = false
            }
        }

        do {
            try await client.webhookSetEnabled(
                gatewayId: scope.gatewayId,
                name: name,
                enabled: enabled,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.webhooks.notice = "\(enabled ? "Enabled" : "Disabled") webhook \"\(name)\"."
            await loadSettingsWebhooks(force: true)
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.webhooks.error = error.hermesMessage
            return false
        }
    }

    func requestDeleteWebhook(name: String) {
        settings.webhooks.pendingDeleteName = name
    }

    @discardableResult
    func confirmDeleteWebhook(_ confirmed: String? = nil) async -> Bool {
        guard let scope = settingsWriteScope(), let name = confirmed ?? settings.webhooks.pendingDeleteName else {
            settings.webhooks.pendingDeleteName = nil
            return false
        }
        settings.webhooks.pendingDeleteName = nil
        let generation = settingsTasks.generation
        settings.webhooks.busy = true
        settings.webhooks.error = nil
        settings.webhooks.notice = nil
        defer {
            if stillSettingsScoped(scope, generation) {
                settings.webhooks.busy = false
            }
        }

        do {
            try await client.webhookDelete(gatewayId: scope.gatewayId, name: name, profile: scope.profile)
            guard stillSettingsScoped(scope, generation) else { return false }
            if settings.webhooks.selectedName == name {
                settings.webhooks.selectedName = nil
            }
            if settings.webhooks.createdSecret?.name == name {
                settings.webhooks.clearCreatedSecret()
            }
            settings.webhooks.notice = "Deleted webhook \"\(name)\"."
            await loadSettingsWebhooks(force: true)
            return true
        } catch {
            guard stillSettingsScoped(scope, generation) else { return false }
            settings.webhooks.error = error.hermesMessage
            return false
        }
    }
}
