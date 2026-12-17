import Foundation
import HermesCore
import Observation

/// Vault & Billing state/actions (`Batch 8 Slice 7`), mirroring:
/// - `apps/desktop/src/app/settings/vault-settings.tsx` (`vault.*`)
/// - `apps/desktop/src/app/settings/billing/*` (`billing.*`, `subscription.*`, `billing.step_up.verification`)

// MARK: - Vault State

@Observable
final class SettingsVaultState {
    var items: LoadState<[VaultItem]>? = nil
    var sources: [VaultSource] = []
    var busy = false
    var busySourceName: String? = nil

    // Inline password-manager unlock prompt (`vault.unlock`)
    var unlockTargetName: String? = nil
    var unlockPassword = ""
    var unlockError: String? = nil

    // Destructive confirmation (`Owner Decision 2`)
    var removeConfirmationTarget: VaultItem? = nil

    // Add item form (`Owner Decision 3`: secrets wiped on submit, cancel, pane switch, scope switch)
    var isAddFormPresented = false
    var addKind = "login"
    var addLabel = ""
    var addOrigin = ""
    var addIdentifier = ""
    var addIdentifierType = "username"
    var addPassword = ""
    var addOtpSecret = ""
    var addCardNumber = ""
    var addExpMonth = ""
    var addExpYear = ""
    var addCvc = ""
    var addCardholderName = ""
    var addBillingZip = ""
    var addFullName = ""
    var addAddressLine1 = ""
    var addAddressLine2 = ""
    var addCity = ""
    var addState = ""
    var addPostalCode = ""
    var addCountry = ""
    var addPhone = ""
    var addEmail = ""

    var notice: String? = nil
    var error: String? = nil

    /// Wipe every secret draft and prompt state immediately (`Owner Decision 3`).
    func clearSecretDrafts() {
        unlockPassword = ""
        unlockTargetName = nil
        unlockError = nil
        isAddFormPresented = false
        addLabel = ""
        addOrigin = ""
        addIdentifier = ""
        addPassword = ""
        addOtpSecret = ""
        addCardNumber = ""
        addExpMonth = ""
        addExpYear = ""
        addCvc = ""
        addCardholderName = ""
        addBillingZip = ""
        addFullName = ""
        addAddressLine1 = ""
        addAddressLine2 = ""
        addCity = ""
        addState = ""
        addPostalCode = ""
        addCountry = ""
        addPhone = ""
        addEmail = ""
    }

    func clearForScopeSwitch() {
        items = nil
        sources = []
        busy = false
        busySourceName = nil
        removeConfirmationTarget = nil
        notice = nil
        error = nil
        clearSecretDrafts()
    }

    func buildAddRequest() -> VaultAddRequest {
        VaultAddRequest(
            kind: addKind,
            label: addLabel,
            origin: addKind == "login" ? addOrigin : "",
            identifier: addIdentifier,
            identifierType: addIdentifierType,
            password: addPassword,
            otpSecret: addOtpSecret,
            cardNumber: addCardNumber,
            expMonth: addExpMonth,
            expYear: addExpYear,
            cvc: addCvc,
            cardholderName: addCardholderName,
            billingZip: addBillingZip,
            fullName: addFullName,
            addressLine1: addAddressLine1,
            addressLine2: addAddressLine2,
            city: addCity,
            state: addState,
            postalCode: addPostalCode,
            country: addCountry,
            phone: addPhone,
            email: addEmail
        )
    }
}

// MARK: - Billing State

enum BillingChargePhase: Equatable, Sendable {
    case idle
    case charging
    case polling(chargeId: String)
    case settled(amountUsd: String, settledAt: String?)
    case failed(message: String)
    /// The card may have been charged but the gateway never said so (`use-charge-poller.ts` `ambiguous`).
    case unconfirmed(message: String)
}

/// An unresolved payment's idempotency key, kept per billing target (`ProfileScope.id`) so that
/// switching scope and back reuses the original key instead of charging twice (review P2).
struct PendingBillingCharge: Equatable, Sendable {
    var idempotencyKey: String
    var amountUsd: String
}

/// Same, for a plan upgrade's `charge_now` (`subscription.upgrade` idempotency key).
struct PendingBillingUpgrade: Equatable, Sendable {
    var idempotencyKey: String
    var tierId: String
}

@Observable
final class SettingsBillingState {
    var billing: LoadState<BillingState>? = nil
    var subscription: LoadState<SubscriptionState>? = nil
    var busy = false

    // Top-up credits & poller (`use-charge-poller.ts`)
    var selectedPresetUsd: String? = nil
    var customAmountText = ""
    var activeChargeId: String? = nil
    var chargePhase: BillingChargePhase = .idle
    /// The current scope's unresolved charge; `pendingCharges` keeps the other scopes'.
    var lastIdempotencyKey: String? = nil
    var lastIdempotencyAmount: String? = nil
    /// Unresolved charges by billing target (gateway+profile); survive a scope switch.
    var pendingCharges: [String: PendingBillingCharge] = [:]
    var pendingChargeConfirmationAmount: String? = nil
    var pollIntervalOverride: Duration? = nil
    var pollCapOverride: Duration? = nil

    /// A charge is being sent or polled; starting another would cancel its poller.
    var chargeInFlight: Bool {
        switch chargePhase {
        case .charging, .polling: true
        default: false
        }
    }

    // Refusal / Rate-limit / Step-Up (`errors.ts`, `use-step-up.ts`)
    var refusalMessage: String? = nil
    var refusalPortalUrl: String? = nil
    var needsStepUp = false
    var stepUpInProgress = false
    var stepUpVerificationUrl: String? = nil
    var stepUpUserCode: String? = nil
    var stepUpError: String? = nil
    /// Outstanding step-up verifications, one per gateway: the scope+generation that started
    /// each, so a late `billing.step_up.verification` event is only shown on the Billing pane
    /// that is still current for it (review P2).
    var stepUpTargets: [String: AdminSettingsTarget] = [:]

    // Auto-Reload (`auto-reload-row.tsx`)
    var autoReloadThresholdText = ""
    var autoReloadTargetText = ""
    var pendingAutoReloadSave: (threshold: String, reloadTo: String)? = nil
    var pendingAutoReloadDisableConfirmation = false

    // Keep Going (`keep-going-on-credits-row.tsx`)
    var keepGoingBusy = false
    var pendingKeepGoingConfirmation: Bool? = nil

    // Subscription Plan Management (`plans-view.tsx`, `use-subscription-change.ts`)
    var previewBusy = false
    var pendingPreview: SubscriptionPreview? = nil
    var pendingCancelConfirmation = false
    var pendingResumeConfirmation = false
    /// The current scope's unresolved upgrade; `pendingUpgrades` keeps the other scopes'.
    var lastUpgradeIdempotencyKey: String? = nil
    var lastUpgradeTierId: String? = nil
    var pendingUpgrades: [String: PendingBillingUpgrade] = [:]
    var upgradeRecoveryUrl: String? = nil

    var notice: String? = nil
    var error: String? = nil

    func clearForScopeSwitch() {
        billing = nil
        subscription = nil
        busy = false
        selectedPresetUsd = nil
        customAmountText = ""
        activeChargeId = nil
        chargePhase = .idle
        // The working mirrors reload from `pendingCharges`/`pendingUpgrades` for the new scope;
        // the records themselves survive the switch so a retry can't charge twice.
        lastIdempotencyKey = nil
        lastIdempotencyAmount = nil
        pendingChargeConfirmationAmount = nil
        refusalMessage = nil
        refusalPortalUrl = nil
        needsStepUp = false
        stepUpInProgress = false
        stepUpVerificationUrl = nil
        stepUpUserCode = nil
        stepUpError = nil
        stepUpTargets.removeAll()
        autoReloadThresholdText = ""
        autoReloadTargetText = ""
        pendingAutoReloadSave = nil
        pendingAutoReloadDisableConfirmation = false
        keepGoingBusy = false
        pendingKeepGoingConfirmation = nil
        previewBusy = false
        pendingPreview = nil
        pendingCancelConfirmation = false
        pendingResumeConfirmation = false
        lastUpgradeIdempotencyKey = nil
        lastUpgradeTierId = nil
        upgradeRecoveryUrl = nil
        notice = nil
        error = nil
    }

    /// Load the new scope's unresolved payments into the working mirrors (call after
    /// `clearForScopeSwitch()` on a scope switch).
    func reconcilePendingPayments(for scope: ProfileScope?) {
        let id = scope?.id ?? ""
        if let pending = pendingCharges[id] {
            lastIdempotencyKey = pending.idempotencyKey
            lastIdempotencyAmount = pending.amountUsd
        } else {
            lastIdempotencyKey = nil
            lastIdempotencyAmount = nil
        }
        if let pending = pendingUpgrades[id] {
            lastUpgradeIdempotencyKey = pending.idempotencyKey
            lastUpgradeTierId = pending.tierId
        } else {
            lastUpgradeIdempotencyKey = nil
            lastUpgradeTierId = nil
        }
    }

    /// Write the working charge mirror through to the per-target record.
    func rememberPendingCharge(_ scope: ProfileScope) {
        if let key = lastIdempotencyKey, let amount = lastIdempotencyAmount {
            pendingCharges[scope.id] = PendingBillingCharge(idempotencyKey: key, amountUsd: amount)
        } else {
            pendingCharges.removeValue(forKey: scope.id)
        }
    }

    func forgetPendingCharge(_ scope: ProfileScope) {
        pendingCharges.removeValue(forKey: scope.id)
    }

    /// Reconcile a finished charge against both stored per-scope records and currently displayed
    /// state, matching by scope and idempotency key so a scope round-trip (A → B → A) never leaves
    /// a spent key active while still preserving any newer charge started in the meantime.
    func reconcileCompletedCharge(
        scope: ProfileScope,
        currentScope: ProfileScope?,
        sentKey: String,
        amountUsd: String,
        echoedKey: String?,
        clearsPending: Bool
    ) {
        if clearsPending {
            if pendingCharges[scope.id]?.idempotencyKey == sentKey {
                pendingCharges.removeValue(forKey: scope.id)
            }
            if currentScope == scope && lastIdempotencyKey == sentKey {
                lastIdempotencyKey = nil
                lastIdempotencyAmount = nil
            }
        } else if let echoed = echoedKey, !echoed.isEmpty {
            if pendingCharges[scope.id]?.idempotencyKey == sentKey {
                pendingCharges[scope.id] = PendingBillingCharge(idempotencyKey: echoed, amountUsd: amountUsd)
            }
            if currentScope == scope && lastIdempotencyKey == sentKey {
                lastIdempotencyKey = echoed
            }
        }
    }

    /// Write the working upgrade mirror through to the per-target record.
    func rememberPendingUpgrade(_ scope: ProfileScope) {
        if let key = lastUpgradeIdempotencyKey, let tier = lastUpgradeTierId {
            pendingUpgrades[scope.id] = PendingBillingUpgrade(idempotencyKey: key, tierId: tier)
        } else {
            pendingUpgrades.removeValue(forKey: scope.id)
        }
    }

    func reconcileCompletedUpgrade(
        scope: ProfileScope,
        currentScope: ProfileScope?,
        sentKey: String,
        tierId: String,
        echoedKey: String?,
        clearsPending: Bool
    ) {
        if clearsPending {
            if pendingUpgrades[scope.id]?.idempotencyKey == sentKey {
                pendingUpgrades.removeValue(forKey: scope.id)
            }
            if currentScope == scope && lastUpgradeIdempotencyKey == sentKey {
                lastUpgradeIdempotencyKey = nil
                lastUpgradeTierId = nil
            }
        } else if let echoed = echoedKey, !echoed.isEmpty {
            if pendingUpgrades[scope.id]?.idempotencyKey == sentKey {
                pendingUpgrades[scope.id] = PendingBillingUpgrade(idempotencyKey: echoed, tierId: tierId)
            }
            if currentScope == scope && lastUpgradeIdempotencyKey == sentKey {
                lastUpgradeIdempotencyKey = echoed
            }
        }
    }

    func forgetPendingUpgrade(_ scope: ProfileScope) {
        pendingUpgrades.removeValue(forKey: scope.id)
    }
}

// MARK: - Vault & Billing Model Actions

extension HermesAppModel {
    private static let retryableBillingErrors: Set<String> = [
        "endpoint_unavailable",
        "rate_limited",
        "temporarily_unavailable",
        "timeout",
        "transport",
    ]
    /// Refusals a status read backs off from and retries (`use-charge-poller.test.ts`).
    private static let transientPollErrors = retryableBillingErrors.union(["stripe_unavailable"])
    /// A write never moves to another gateway (`settingsWriteScope()`).
    private static let writeScopeLost = "This gateway is no longer connected. Reconnect it and try again."

    /// The first candidate that reads as a positive dollar amount
    /// (`billing-amounts.ts` `initialAutoReloadAmount`).
    static func autoReloadAmount(_ candidates: String?...) -> String? {
        for case let raw? in candidates {
            let cleaned = raw.filter { $0 != "$" && $0 != "," && !$0.isWhitespace }
            if let value = Double(cleaned), value.isFinite, value > 0 { return cleaned }
        }
        return nil
    }

    // MARK: Vault

    func loadVaultPane() async {
        guard let scope = ensureSettingsScope() else {
            settings.vault.items = .failed("Select a gateway profile to inspect Credential Vault.")
            return
        }
        let gen = settingsTasks.generation
        if settings.vault.items == nil {
            settings.vault.items = .loading
        }
        settings.vault.error = nil
        do {
            async let itemsFetch = client.vaultList(gatewayId: scope.gatewayId, profile: scope.profile)
            async let sourcesFetch = client.vaultSources(gatewayId: scope.gatewayId, profile: scope.profile)
            let (loadedItems, loadedSources) = try await (itemsFetch, sourcesFetch)
            guard stillSettingsScoped(scope, gen) else { return }
            settings.vault.items = .loaded(loadedItems)
            settings.vault.sources = loadedSources
        } catch {
            guard stillSettingsScoped(scope, gen) else { return }
            let message = error.hermesMessage
            if case .loaded = settings.vault.items {
                settings.vault.error = message
            } else {
                settings.vault.items = .failed(message)
            }
        }
    }

    func toggleVaultSource(_ source: VaultSource, enabled: Bool) async {
        guard !settings.vault.busy else { return }
        guard let scope = settingsWriteScope() else {
            settings.vault.error = Self.writeScopeLost
            return
        }
        let gen = settingsTasks.generation
        settings.vault.busy = true
        settings.vault.busySourceName = source.name
        settings.vault.error = nil
        settings.vault.notice = nil
        defer {
            if stillSettingsScoped(scope, gen) {
                settings.vault.busy = false
                settings.vault.busySourceName = nil
            }
        }
        do {
            _ = try await client.vaultSourceSet(
                gatewayId: scope.gatewayId,
                name: source.name,
                enabled: enabled,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, gen) else { return }
            settings.vault.notice = "\(source.displayName) \(enabled ? "enabled" : "disabled")."
            await loadVaultPane()
        } catch {
            guard stillSettingsScoped(scope, gen) else { return }
            settings.vault.error = error.hermesMessage
        }
    }

    func beginUnlockVaultSource(_ source: VaultSource) {
        settings.vault.unlockPassword = ""
        settings.vault.unlockError = nil
        settings.vault.unlockTargetName = source.name
    }

    func cancelUnlockVaultSource() {
        settings.vault.unlockPassword = ""
        settings.vault.unlockError = nil
        settings.vault.unlockTargetName = nil
    }

    func submitVaultUnlock() async {
        guard let target = settings.vault.unlockTargetName,
              !settings.vault.busy
        else { return }
        // Capture password and immediately wipe it from observable UI state (`Owner Decision 3`).
        let password = settings.vault.unlockPassword
        settings.vault.unlockPassword = ""
        settings.vault.unlockError = nil

        guard let scope = settingsWriteScope() else {
            settings.vault.unlockError = Self.writeScopeLost
            return
        }
        guard !password.isEmpty else {
            settings.vault.unlockError = "Master password is required."
            return
        }

        let gen = settingsTasks.generation
        settings.vault.busy = true
        settings.vault.busySourceName = target
        defer {
            if stillSettingsScoped(scope, gen) {
                settings.vault.busy = false
                settings.vault.busySourceName = nil
            }
        }

        do {
            _ = try await client.vaultUnlock(
                gatewayId: scope.gatewayId,
                name: target,
                password: password,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, gen) else { return }
            settings.vault.unlockTargetName = nil
            settings.vault.notice = "Unlocked \(target)."
            await loadVaultPane()
        } catch {
            guard stillSettingsScoped(scope, gen) else { return }
            settings.vault.unlockError = error.hermesMessage
        }
    }

    func lockVaultSource(_ name: String? = nil) async {
        guard !settings.vault.busy else { return }
        guard let scope = settingsWriteScope() else {
            settings.vault.error = Self.writeScopeLost
            return
        }
        let gen = settingsTasks.generation
        settings.vault.busy = true
        settings.vault.busySourceName = name
        settings.vault.error = nil
        settings.vault.notice = nil
        defer {
            if stillSettingsScoped(scope, gen) {
                settings.vault.busy = false
                settings.vault.busySourceName = nil
            }
        }
        do {
            _ = try await client.vaultLock(
                gatewayId: scope.gatewayId,
                name: name,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, gen) else { return }
            settings.vault.notice = name.map { "Locked \($0)." } ?? "Locked all vault sources."
            await loadVaultPane()
        } catch {
            guard stillSettingsScoped(scope, gen) else { return }
            settings.vault.error = error.hermesMessage
        }
    }

    func submitVaultAdd() async {
        guard !settings.vault.busy else { return }
        guard let scope = settingsWriteScope() else {
            settings.vault.error = Self.writeScopeLost
            return
        }
        let request = settings.vault.buildAddRequest()
        if let validationError = validateVaultAdd(request: request) {
            settings.vault.error = validationError
            return
        }
        // Wipe secret fields immediately once captured (`Owner Decision 3`).
        settings.vault.addPassword = ""
        settings.vault.addOtpSecret = ""
        settings.vault.addCardNumber = ""
        settings.vault.addCvc = ""

        let gen = settingsTasks.generation
        settings.vault.busy = true
        settings.vault.error = nil
        settings.vault.notice = nil
        defer {
            if stillSettingsScoped(scope, gen) { settings.vault.busy = false }
        }

        do {
            _ = try await client.vaultAdd(
                gatewayId: scope.gatewayId,
                request: request,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, gen) else { return }
            let savedLabel = request.label.trimmingCharacters(in: .whitespacesAndNewlines)
            settings.vault.clearSecretDrafts()
            settings.vault.notice = "Saved \"\(savedLabel)\" to Credential Vault."
            await loadVaultPane()
        } catch {
            guard stillSettingsScoped(scope, gen) else { return }
            settings.vault.error = error.hermesMessage
        }
    }

    func requestRemoveVaultItem(_ item: VaultItem) {
        settings.vault.removeConfirmationTarget = item
    }

    /// The dialog clears `removeConfirmationTarget` as it closes, before this runs, so the
    /// confirmed item travels with the call.
    func executeRemoveVaultItem(_ confirmed: VaultItem? = nil) async {
        guard let target = confirmed ?? settings.vault.removeConfirmationTarget,
              !settings.vault.busy
        else { return }
        settings.vault.removeConfirmationTarget = nil
        guard let scope = settingsWriteScope() else {
            settings.vault.error = Self.writeScopeLost
            return
        }
        let gen = settingsTasks.generation
        settings.vault.busy = true
        settings.vault.error = nil
        settings.vault.notice = nil
        defer {
            if stillSettingsScoped(scope, gen) { settings.vault.busy = false }
        }

        do {
            _ = try await client.vaultRemove(
                gatewayId: scope.gatewayId,
                id: target.id,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, gen) else { return }
            settings.vault.notice = "Removed \"\(target.label)\"."
            await loadVaultPane()
        } catch {
            guard stillSettingsScoped(scope, gen) else { return }
            settings.vault.error = error.hermesMessage
        }
    }

    // MARK: Billing & Subscription

    func loadBillingPane() async {
        guard let scope = ensureSettingsScope() else {
            settings.billing.billing = .failed("Select a gateway profile to inspect Billing & Plan.")
            return
        }
        let gen = settingsTasks.generation
        if settings.billing.billing == nil {
            settings.billing.billing = .loading
        }
        if settings.billing.subscription == nil {
            settings.billing.subscription = .loading
        }
        settings.billing.error = nil

        do {
            async let bFetch = client.billingState(gatewayId: scope.gatewayId, profile: scope.profile)
            async let sFetch = client.subscriptionState(gatewayId: scope.gatewayId, profile: scope.profile)
            let (bState, sState) = try await (bFetch, sFetch)
            guard stillSettingsScoped(scope, gen) else { return }
            settings.billing.billing = .loaded(bState)
            settings.billing.subscription = .loaded(sState)
            if let reload = bState.autoReload {
                if settings.billing.autoReloadThresholdText.isEmpty {
                    settings.billing.autoReloadThresholdText = reload.thresholdUsd ?? "10"
                }
                if settings.billing.autoReloadTargetText.isEmpty {
                    settings.billing.autoReloadTargetText = reload.reloadToUsd ?? "50"
                }
            }
            if settings.billing.selectedPresetUsd == nil, let firstPreset = bState.chargePresets.first {
                settings.billing.selectedPresetUsd = firstPreset
            }
        } catch {
            guard stillSettingsScoped(scope, gen) else { return }
            let message = error.hermesMessage
            if case .loaded = settings.billing.billing {
                settings.billing.error = message
            } else {
                settings.billing.billing = .failed(message)
                settings.billing.subscription = .failed(message)
            }
        }
    }

    /// Billing is on screen: Settings shows it, pushed on a phone or over the categories on iPad,
    /// and it is the pane showing. Admin panes are mounted only while Settings shows (another tab
    /// or Back unmounts them, `adminPaneLeft`), and `selectedPane` names the one that came last.
    /// Only then may a refusal arm a step-up or a verification event open anything.
    var billingPaneOnScreen: Bool {
        adminTasks.activePaneCounts[.billing, default: 0] > 0 && settings.selectedPane == .billing
    }

    /// Billing left the screen (`adminPaneLeft`). A step-up belongs to the pane that asked for it:
    /// its code and page go, a late verification event opens nothing, and its wait ends (the
    /// abandoned `startBillingStepUp`'s answer lands nowhere) so it can be asked again. Its open
    /// questions go too, so coming back asks nothing (Android's `SettingsBilling.left()`). A charge
    /// under way still finishes and is followed, and every kept idempotency key stays.
    func billingPaneLeft() {
        settings.billing.stepUpTargets.removeAll()
        settingsTasks.billingStepUpAttempt &+= 1
        settings.billing.stepUpInProgress = false
        settings.billing.stepUpUserCode = nil
        settings.billing.stepUpVerificationUrl = nil
        settings.billing.pendingChargeConfirmationAmount = nil
        settings.billing.pendingAutoReloadSave = nil
        settings.billing.pendingAutoReloadDisableConfirmation = false
        settings.billing.pendingKeepGoingConfirmation = nil
        settings.billing.pendingPreview = nil
        settings.billing.pendingCancelConfirmation = false
        settings.billing.pendingResumeConfirmation = false
    }

    /// Remember which scope+generation a step-up verification belongs to. One outstanding step-up
    /// per gateway: a newer one replaces the older (`review P2`). Only while Billing is on screen:
    /// a refusal that lands after it left still shows (`needsStepUp`) but arms nothing, so no
    /// later verification event can open the browser off the pane.
    private func noteBillingStepUpNeeded(scope: ProfileScope, generation: Int) {
        guard billingPaneOnScreen else { return }
        settings.billing.stepUpTargets[scope.gatewayId] = AdminSettingsTarget(scope: scope, generation: generation)
    }

    /// Handle gateway broadcast `"billing.step_up.verification"` (`Owner Decision 4`). Its code
    /// and URL are presented only while the Billing pane that started the step-up is on screen and
    /// still current; a delayed event after the user left Billing, closed Settings or switched
    /// profiles opens nothing (`review P2`).
    func billingGatewayEvent(gatewayId: String, payloadJson: String) {
        guard let target = settings.billing.stepUpTargets[gatewayId],
              billingPaneOnScreen,
              isCurrentAdminTarget(target),
              let data = payloadJson.data(using: .utf8),
              let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return }

        if let rawUrl = json["verification_url"] as? String {
            settings.billing.stepUpVerificationUrl = safeExternalBrowserUrl(raw: rawUrl)
            if let safe = settings.billing.stepUpVerificationUrl {
                _ = openValidatedExternalUrl(safe)
            }
        }
        if let code = json["user_code"] as? String, !code.isEmpty {
            settings.billing.stepUpUserCode = code
        }
    }

    func billingBounds() -> (minUsd: Double, maxUsd: Double) {
        if case .loaded(let b) = settings.billing.billing {
            let minV = b.minUsd.flatMap(Double.init) ?? 5.0
            let maxV = b.maxUsd.flatMap(Double.init) ?? 2000.0
            return (minV, maxV)
        }
        return (5.0, 2000.0)
    }

    func requestTopUpConfirmation() {
        guard !settings.billing.chargeInFlight else { return }
        let raw = settings.billing.customAmountText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ? (settings.billing.selectedPresetUsd ?? "")
            : settings.billing.customAmountText
        let bounds = billingBounds()
        let check = validateBillingAmount(raw: raw, minUsd: bounds.minUsd, maxUsd: bounds.maxUsd)
        guard check.valid, let normalized = check.normalizedUsd else {
            settings.billing.error = check.error ?? "Enter a valid top-up amount."
            return
        }
        settings.billing.error = nil
        settings.billing.refusalMessage = nil
        settings.billing.pendingChargeConfirmationAmount = normalized
    }

    /// The dialog clears `pendingChargeConfirmationAmount` as it closes, so the confirmed amount
    /// travels with the call.
    func executeConfirmedCharge(_ confirmed: String? = nil) async {
        guard let amountUsd = confirmed ?? settings.billing.pendingChargeConfirmationAmount,
              !settings.billing.busy,
              !settings.billing.chargeInFlight
        else { return }
        settings.billing.pendingChargeConfirmationAmount = nil
        guard let scope = settingsWriteScope() else {
            settings.billing.error = Self.writeScopeLost
            return
        }
        await performBillingCharge(scope: scope, amountUsd: amountUsd)
    }

    private func performBillingCharge(scope: ProfileScope, amountUsd: String) async {
        let gen = settingsTasks.generation
        settings.billing.busy = true
        settings.billing.chargePhase = .charging
        settings.billing.error = nil
        settings.billing.notice = nil
        settings.billing.refusalMessage = nil
        settings.billing.refusalPortalUrl = nil

        // A kept key only resends a charge the gateway never took (`use-charge-poller.ts`
        // `shouldReuseIdempotencyKey`); it is dropped once a charge is accepted. The key is kept
        // per billing target (`pendingCharges`), so switching scope and back still reuses it.
        let idemKey: String
        if settings.billing.lastIdempotencyAmount == amountUsd,
           let existing = settings.billing.lastIdempotencyKey {
            idemKey = existing
        } else {
            idemKey = "chg-\(UUID().uuidString.lowercased())"
            settings.billing.lastIdempotencyKey = idemKey
            settings.billing.lastIdempotencyAmount = amountUsd
        }
        settings.billing.rememberPendingCharge(scope)

        defer {
            if stillSettingsScoped(scope, gen) { settings.billing.busy = false }
        }
        do {
            let outcome = try await client.billingCharge(
                gatewayId: scope.gatewayId,
                amountUsd: amountUsd,
                idempotencyKey: idemKey,
                profile: scope.profile
            )
            // Reconcile both per-scope pending idempotency AND currently displayed state BEFORE
            // checking `stillSettingsScoped`: if the user switched A → B → A while the charge was
            // in flight, returning to A reloaded the old key into `lastIdempotencyKey`, so clearing
            // only `pendingCharges[A]` would leave A's active key spent and replay the charge.
            let errCode = outcome.error ?? "charge_refused"
            let clearsPending = outcome.ok
                || (!Self.retryableBillingErrors.contains(errCode) && errCode != "insufficient_scope")
            settings.billing.reconcileCompletedCharge(
                scope: scope,
                currentScope: settings.scope,
                sentKey: idemKey,
                amountUsd: amountUsd,
                echoedKey: outcome.idempotencyKey,
                clearsPending: clearsPending
            )

            guard stillSettingsScoped(scope, gen) else { return }

            if outcome.ok {
                // Accepted: a later top-up of the same amount is a new charge, not a replay of
                // this one (a replay would report this charge's result as its own).
                settings.billing.lastIdempotencyKey = nil
                settings.billing.lastIdempotencyAmount = nil
                settings.billing.needsStepUp = false
                guard let chargeId = outcome.chargeId, !chargeId.isEmpty else {
                    settings.billing.chargePhase = .unconfirmed(
                        message: "The gateway took the charge but sent no charge id, so it can't be tracked. Check the billing portal before trying again."
                    )
                    return
                }
                settings.billing.activeChargeId = chargeId
                settings.billing.chargePhase = .polling(chargeId: chargeId)
                startChargePolling(chargeId: chargeId, scope: scope, generation: gen)
                return
            }

            let message = outcome.message ?? "Charge failed (\(errCode))."
            settings.billing.refusalMessage = message
            settings.billing.refusalPortalUrl = outcome.portalUrl
            settings.billing.needsStepUp = (errCode == "insufficient_scope")
            if settings.billing.needsStepUp { noteBillingStepUpNeeded(scope: scope, generation: gen) }
            if clearsPending {
                settings.billing.lastIdempotencyKey = nil
                settings.billing.lastIdempotencyAmount = nil
            }
            settings.billing.chargePhase = .failed(message: message)
        } catch {
            guard stillSettingsScoped(scope, gen) else { return }
            // The request may have reached the gateway. The key is kept (per target), so the same
            // amount again replays it instead of charging twice.
            settings.billing.chargePhase = .unconfirmed(
                message: "Couldn't confirm the charge: \(error.hermesMessage). Check the billing portal before trying again."
            )
        }
    }

    /// Poll like desktop (`use-charge-poller.ts`, `cli_billing_mixin.py:905-930`): every 2 s for
    /// up to 5 minutes, waiting out `retry_after` on a rate limit. Only `settled` and `failed`
    /// end it as such; a refusal mid-poll or the time cap is "unconfirmed", since the card may
    /// still be charged.
    private func startChargePolling(chargeId: String, scope: ProfileScope, generation: Int) {
        settingsTasks.billingPollTask?.cancel()
        let interval = settings.billing.pollIntervalOverride ?? .seconds(2)
        let backoff = settings.billing.pollIntervalOverride ?? .seconds(5)
        let deadline = ContinuousClock.now.advanced(by: settings.billing.pollCapOverride ?? .seconds(300))
        settingsTasks.billingPollTask = Task { @MainActor [weak self] in
            var wait: Duration = .zero
            var lastProblem: String?
            while ContinuousClock.now < deadline {
                if wait > .zero { try? await Task.sleep(for: wait) }
                guard let self, !Task.isCancelled, self.stillSettingsScoped(scope, generation) else { return }
                wait = interval
                let status: BillingChargeStatus
                do {
                    status = try await self.client.billingChargeStatus(
                        gatewayId: scope.gatewayId,
                        chargeId: chargeId,
                        profile: scope.profile
                    )
                } catch {
                    // A failed read says nothing about the charge; keep asking until the cap.
                    lastProblem = error.hermesMessage
                    continue
                }
                guard !Task.isCancelled, self.stillSettingsScoped(scope, generation) else { return }
                if !status.ok {
                    let kind = status.error ?? "error"
                    lastProblem = status.message ?? kind
                    if HermesAppModel.transientPollErrors.contains(kind) {
                        wait = status.retryAfter.map { Duration.seconds(min(max($0, 0), 30)) } ?? backoff
                        continue
                    }
                    self.settings.billing.chargePhase = .unconfirmed(
                        message: "Couldn't confirm the charge (\(lastProblem ?? kind)). It may still go through; check the billing portal before trying again."
                    )
                    return
                }
                switch status.status {
                case "settled":
                    let settledAmount = status.amountUsd ?? "credits"
                    self.settings.billing.chargePhase = .settled(
                        amountUsd: settledAmount,
                        settledAt: status.settledAt
                    )
                    self.settings.billing.notice = "Added $\(settledAmount) to your credit balance."
                    await self.loadBillingPane()
                    return
                case "failed":
                    let msg = status.reason ?? status.message ?? "Charge failed to settle."
                    self.settings.billing.chargePhase = .failed(message: msg)
                    return
                default:
                    lastProblem = nil
                }
            }
            guard let self, !Task.isCancelled, self.stillSettingsScoped(scope, generation) else { return }
            let detail = lastProblem.map { " (last error: \($0))" } ?? ""
            self.settings.billing.chargePhase = .unconfirmed(
                message: "Still processing after 5 minutes\(detail). The charge may still go through; check the billing portal before trying again."
            )
        }
    }

    func startBillingStepUp() async {
        guard !settings.billing.stepUpInProgress else { return }
        guard let scope = settingsWriteScope() else {
            settings.billing.stepUpError = Self.writeScopeLost
            return
        }
        let gen = settingsTasks.generation
        settingsTasks.billingStepUpAttempt &+= 1
        let attempt = settingsTasks.billingStepUpAttempt
        let stillCurrent = {
            self.stillSettingsScoped(scope, gen) && self.settingsTasks.billingStepUpAttempt == attempt
        }
        noteBillingStepUpNeeded(scope: scope, generation: gen)
        settings.billing.stepUpInProgress = true
        settings.billing.stepUpError = nil
        settings.billing.stepUpUserCode = nil
        settings.billing.stepUpVerificationUrl = nil
        defer {
            if stillCurrent() { settings.billing.stepUpInProgress = false }
        }
        do {
            let outcome = try await client.billingStepUp(
                gatewayId: scope.gatewayId,
                profile: scope.profile
            )
            guard stillCurrent() else { return }
            if outcome.ok {
                settings.billing.stepUpTargets.removeValue(forKey: scope.gatewayId)
                settings.billing.needsStepUp = false
                settings.billing.stepUpUserCode = nil
                settings.billing.stepUpVerificationUrl = nil
                settings.billing.refusalMessage = nil
                settings.billing.notice = outcome.message ?? "Billing scope authorized."
                await loadBillingPane()
            } else {
                settings.billing.stepUpError = outcome.message ?? outcome.error ?? "Step-up verification did not complete."
            }
        } catch {
            guard stillCurrent() else { return }
            settings.billing.stepUpError = error.hermesMessage
        }
    }

    func requestSaveAutoReload() {
        let bounds = billingBounds()
        let check = validateAutoReloadInputs(
            thresholdRaw: settings.billing.autoReloadThresholdText,
            reloadToRaw: settings.billing.autoReloadTargetText,
            minUsd: bounds.minUsd,
            maxUsd: bounds.maxUsd
        )
        guard check.valid, let th = check.thresholdUsd, let rt = check.reloadToUsd else {
            settings.billing.error = check.error ?? "Enter valid Auto-Reload amounts."
            return
        }
        settings.billing.error = nil
        settings.billing.pendingAutoReloadSave = (threshold: th, reloadTo: rt)
    }

    /// The dialog clears `pendingAutoReloadSave` as it closes, so the confirmed amounts travel
    /// with the call.
    func executeConfirmedSaveAutoReload(_ confirmed: (threshold: String, reloadTo: String)? = nil) async {
        guard let pending = confirmed ?? settings.billing.pendingAutoReloadSave,
              !settings.billing.busy
        else { return }
        settings.billing.pendingAutoReloadSave = nil
        guard let scope = settingsWriteScope() else {
            settings.billing.error = Self.writeScopeLost
            return
        }
        await performAutoReload(scope: scope, enabled: true, threshold: pending.threshold, reloadTo: pending.reloadTo)
    }

    func executeDisableAutoReload() async {
        settings.billing.pendingAutoReloadDisableConfirmation = false
        guard !settings.billing.busy else { return }
        guard let scope = settingsWriteScope() else {
            settings.billing.error = Self.writeScopeLost
            return
        }
        // Turning it off still needs both amounts (`methods_session.py:1911-1912`); desktop
        // sends the stored ones (`auto-reload-row.tsx` `disable`).
        guard case .loaded(let state) = settings.billing.billing,
              let reload = state.autoReload,
              let threshold = Self.autoReloadAmount(reload.thresholdUsd, reload.thresholdDisplay),
              let reloadTo = Self.autoReloadAmount(reload.reloadToUsd, reload.reloadToDisplay)
        else {
            settings.billing.error = "The current Auto-Reload amounts aren't loaded. Refresh and try again."
            return
        }
        await performAutoReload(scope: scope, enabled: false, threshold: threshold, reloadTo: reloadTo)
    }

    private func performAutoReload(
        scope: ProfileScope,
        enabled: Bool,
        threshold: String,
        reloadTo: String
    ) async {
        let gen = settingsTasks.generation
        settings.billing.busy = true
        settings.billing.error = nil
        settings.billing.notice = nil
        defer {
            if stillSettingsScoped(scope, gen) { settings.billing.busy = false }
        }
        do {
            let outcome = try await client.billingAutoReload(
                gatewayId: scope.gatewayId,
                enabled: enabled,
                threshold: threshold,
                topUpAmount: reloadTo,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, gen) else { return }
            if outcome.ok {
                settings.billing.notice = outcome.message ?? (enabled ? "Auto-Reload saved." : "Auto-Reload disabled.")
                await loadBillingPane()
            } else {
                settings.billing.refusalMessage = outcome.message ?? outcome.error ?? "Auto-Reload update refused."
                settings.billing.refusalPortalUrl = outcome.portalUrl
                settings.billing.needsStepUp = (outcome.error == "insufficient_scope")
                if settings.billing.needsStepUp { noteBillingStepUpNeeded(scope: scope, generation: gen) }
            }
        } catch {
            guard stillSettingsScoped(scope, gen) else { return }
            settings.billing.error = error.hermesMessage
        }
    }

    func requestKeepGoingChange(enabled: Bool) {
        settings.billing.pendingKeepGoingConfirmation = enabled
    }

    /// The dialog clears `pendingKeepGoingConfirmation` as it closes, so the confirmed value
    /// travels with the call.
    func executeConfirmedKeepGoingChange(_ confirmed: Bool? = nil) async {
        guard let enabled = confirmed ?? settings.billing.pendingKeepGoingConfirmation,
              !settings.billing.keepGoingBusy
        else { return }
        settings.billing.pendingKeepGoingConfirmation = nil
        guard let scope = settingsWriteScope() else {
            settings.billing.error = Self.writeScopeLost
            return
        }
        let gen = settingsTasks.generation
        settings.billing.keepGoingBusy = true
        settings.billing.error = nil
        settings.billing.notice = nil
        defer {
            if stillSettingsScoped(scope, gen) { settings.billing.keepGoingBusy = false }
        }
        do {
            let outcome = try await client.billingKeepGoingOnCredits(
                gatewayId: scope.gatewayId,
                enabled: enabled,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, gen) else { return }
            if outcome.ok {
                settings.billing.notice = outcome.message ?? "Updated overage credit setting."
                await loadBillingPane()
            } else {
                settings.billing.refusalMessage = outcome.message ?? outcome.error ?? "Unable to update overage setting."
                settings.billing.refusalPortalUrl = outcome.portalUrl
                settings.billing.needsStepUp = (outcome.error == "insufficient_scope")
                if settings.billing.needsStepUp { noteBillingStepUpNeeded(scope: scope, generation: gen) }
            }
        } catch {
            guard stillSettingsScoped(scope, gen) else { return }
            settings.billing.error = error.hermesMessage
        }
    }

    func beginPlanChange(tierId: String) async {
        guard let scope = settingsWriteScope(), !settings.billing.previewBusy else { return }
        let gen = settingsTasks.generation
        settings.billing.previewBusy = true
        settings.billing.error = nil
        settings.billing.notice = nil
        settings.billing.upgradeRecoveryUrl = nil
        defer {
            if stillSettingsScoped(scope, gen) { settings.billing.previewBusy = false }
        }
        do {
            let preview = try await client.subscriptionPreview(
                gatewayId: scope.gatewayId,
                subscriptionTypeId: tierId,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, gen) else { return }
            if !preview.ok {
                settings.billing.refusalMessage = preview.message ?? preview.error ?? "Unable to preview plan change."
                settings.billing.refusalPortalUrl = preview.portalUrl
                settings.billing.needsStepUp = (preview.error == "insufficient_scope")
                if settings.billing.needsStepUp { noteBillingStepUpNeeded(scope: scope, generation: gen) }
                return
            }
            switch preview.effect {
            case "no_op":
                settings.billing.notice = "You are already on this plan."
            case "blocked":
                settings.billing.error = preview.reason ?? preview.message ?? "This plan change is not available."
            default:
                // A quote that lands after Billing left asks nothing when it comes back.
                if billingPaneOnScreen { settings.billing.pendingPreview = preview }
            }
        } catch {
            guard stillSettingsScoped(scope, gen) else { return }
            settings.billing.error = error.hermesMessage
        }
    }

    /// The dialog clears `pendingPreview` as it closes, so the confirmed quote travels with the call.
    func executeConfirmedPlanChange(_ confirmed: SubscriptionPreview? = nil) async {
        guard let preview = confirmed ?? settings.billing.pendingPreview,
              let targetTierId = preview.targetTierId,
              !settings.billing.busy
        else { return }
        settings.billing.pendingPreview = nil
        guard let scope = settingsWriteScope() else {
            settings.billing.error = Self.writeScopeLost
            return
        }
        let gen = settingsTasks.generation
        settings.billing.busy = true
        settings.billing.error = nil
        settings.billing.notice = nil
        settings.billing.refusalMessage = nil
        settings.billing.refusalPortalUrl = nil
        settings.billing.upgradeRecoveryUrl = nil
        defer {
            if stillSettingsScoped(scope, gen) { settings.billing.busy = false }
        }

        do {
            if preview.effect == "charge_now" {
                let idem: String
                if settings.billing.lastUpgradeTierId == targetTierId,
                   let existing = settings.billing.lastUpgradeIdempotencyKey {
                    idem = existing
                } else {
                    idem = "sub-\(UUID().uuidString.lowercased())"
                    settings.billing.lastUpgradeTierId = targetTierId
                    settings.billing.lastUpgradeIdempotencyKey = idem
                }
                settings.billing.rememberPendingUpgrade(scope)
                let res = try await client.subscriptionUpgrade(
                    gatewayId: scope.gatewayId,
                    subscriptionTypeId: targetTierId,
                    idempotencyKey: idem,
                    profile: scope.profile
                )
                // Reconcile both stored and currently displayed upgrade keys BEFORE
                // `stillSettingsScoped` so an A → B → A round-trip never leaves a settled/failed
                // key active while still preserving any newer upgrade started in the meantime.
                let clearsUpgrade = res.ok && (res.status == "upgraded" || res.status == "already_on_tier" || res.status == "payment_failed")
                settings.billing.reconcileCompletedUpgrade(
                    scope: scope,
                    currentScope: settings.scope,
                    sentKey: idem,
                    tierId: targetTierId,
                    echoedKey: res.idempotencyKey,
                    clearsPending: clearsUpgrade
                )
                guard stillSettingsScoped(scope, gen) else { return }
                await applyUpgradeOutcome(res, name: res.targetTierName ?? preview.targetTierName ?? targetTierId,
                                          scope: scope, generation: gen)
            } else {
                let res = try await client.subscriptionChange(
                    gatewayId: scope.gatewayId,
                    subscriptionTypeId: targetTierId,
                    cancel: false,
                    profile: scope.profile
                )
                guard stillSettingsScoped(scope, gen) else { return }
                if res.ok {
                    settings.billing.notice = res.message ?? "Scheduled plan change."
                    await loadBillingPane()
                } else {
                    settings.billing.refusalMessage = res.message ?? res.error ?? "Unable to schedule plan change."
                    settings.billing.refusalPortalUrl = res.portalUrl
                    settings.billing.needsStepUp = (res.error == "insufficient_scope")
                    if settings.billing.needsStepUp { noteBillingStepUpNeeded(scope: scope, generation: gen) }
                }
            }
        } catch {
            guard stillSettingsScoped(scope, gen) else { return }
            if preview.effect == "charge_now" {
                // The upgrade may have gone through; the key is kept so a retry can't charge twice.
                settings.billing.error = "Couldn't confirm the upgrade: \(error.hermesMessage). Refresh to check your plan before trying again."
            } else {
                settings.billing.error = error.hermesMessage
            }
        }
    }

    /// `subscription.upgrade` answers `ok: true` even when the plan did not change; `status`
    /// says what happened (`methods_session.py:1887-1891`, `cli_billing_mixin.py:29-37,592-606`).
    private func applyUpgradeOutcome(_ res: SubscriptionUpgradeOutcome, name: String,
                                     scope: ProfileScope, generation: Int) async {
        guard res.ok else {
            // Refused before any charge (e.g. `insufficient_scope`); the key is kept for the retry.
            settings.billing.refusalMessage = res.message ?? res.error ?? "Plan upgrade refused."
            settings.billing.refusalPortalUrl = res.portalUrl
            settings.billing.needsStepUp = (res.error == "insufficient_scope")
            if settings.billing.needsStepUp { noteBillingStepUpNeeded(scope: scope, generation: generation) }
            settings.billing.rememberPendingUpgrade(scope)
            return
        }
        let reason = res.reason.map { " (\($0))" } ?? ""
        switch res.status {
        case "upgraded", "already_on_tier":
            settings.billing.lastUpgradeIdempotencyKey = nil
            settings.billing.lastUpgradeTierId = nil
            settings.billing.forgetPendingUpgrade(scope)
            settings.billing.notice = res.status == "upgraded" ? "Upgraded to \(name)." : "You're already on \(name)."
            await loadBillingPane()
        case "requires_action":
            // Keep the key: trying again replays this upgrade rather than starting a second one.
            settings.billing.rememberPendingUpgrade(scope)
            settings.billing.upgradeRecoveryUrl = res.recoveryUrl
            settings.billing.refusalMessage = "Your bank needs you to approve the payment for \(name)\(reason). Finish it in the browser; the plan changes once it's approved."
            settings.billing.refusalPortalUrl = res.portalUrl
        case "payment_failed":
            settings.billing.lastUpgradeIdempotencyKey = nil
            settings.billing.lastUpgradeTierId = nil
            settings.billing.forgetPendingUpgrade(scope)
            settings.billing.upgradeRecoveryUrl = res.recoveryUrl
            settings.billing.refusalMessage = "The payment for \(name) failed\(reason). Your plan hasn't changed. Fix the payment in the browser, then try again."
            settings.billing.refusalPortalUrl = res.portalUrl
        default:
            // Missing or unknown status: the charge may have happened, so never say "upgraded".
            settings.billing.rememberPendingUpgrade(scope)
            settings.billing.refusalMessage = "Couldn't confirm the upgrade to \(name). Refresh to check your plan before trying again."
            settings.billing.refusalPortalUrl = res.portalUrl
            await loadBillingPane()
        }
    }

    func executeCancelSubscription() async {
        settings.billing.pendingCancelConfirmation = false
        guard !settings.billing.busy else { return }
        guard let scope = settingsWriteScope() else {
            settings.billing.error = Self.writeScopeLost
            return
        }
        let gen = settingsTasks.generation
        settings.billing.busy = true
        settings.billing.error = nil
        settings.billing.notice = nil
        defer {
            if stillSettingsScoped(scope, gen) { settings.billing.busy = false }
        }
        do {
            let res = try await client.subscriptionChange(
                gatewayId: scope.gatewayId,
                subscriptionTypeId: nil,
                cancel: true,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, gen) else { return }
            if res.ok {
                settings.billing.notice = res.message ?? "Subscription cancellation scheduled for period end."
                await loadBillingPane()
            } else {
                settings.billing.refusalMessage = res.message ?? res.error ?? "Unable to schedule cancellation."
                settings.billing.refusalPortalUrl = res.portalUrl
                settings.billing.needsStepUp = (res.error == "insufficient_scope")
                if settings.billing.needsStepUp { noteBillingStepUpNeeded(scope: scope, generation: gen) }
            }
        } catch {
            guard stillSettingsScoped(scope, gen) else { return }
            settings.billing.error = error.hermesMessage
        }
    }

    /// Undoing a scheduled downgrade or cancellation turns recurring charges back on, so it
    /// asks first (`Owner Decision 2`).
    func requestResumeSubscription() {
        settings.billing.pendingResumeConfirmation = true
    }

    func executeResumeSubscription() async {
        settings.billing.pendingResumeConfirmation = false
        guard !settings.billing.busy else { return }
        guard let scope = settingsWriteScope() else {
            settings.billing.error = Self.writeScopeLost
            return
        }
        let gen = settingsTasks.generation
        settings.billing.busy = true
        settings.billing.error = nil
        settings.billing.notice = nil
        defer {
            if stillSettingsScoped(scope, gen) { settings.billing.busy = false }
        }
        do {
            let res = try await client.subscriptionResume(
                gatewayId: scope.gatewayId,
                profile: scope.profile
            )
            guard stillSettingsScoped(scope, gen) else { return }
            if res.ok {
                settings.billing.notice = res.message ?? "Resumed current subscription."
                await loadBillingPane()
            } else {
                settings.billing.refusalMessage = res.message ?? res.error ?? "Unable to resume subscription."
                settings.billing.refusalPortalUrl = res.portalUrl
                settings.billing.needsStepUp = (res.error == "insufficient_scope")
                if settings.billing.needsStepUp { noteBillingStepUpNeeded(scope: scope, generation: gen) }
            }
        } catch {
            guard stillSettingsScoped(scope, gen) else { return }
            settings.billing.error = error.hermesMessage
        }
    }
}
