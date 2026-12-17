import HermesCore
import SwiftUI

// MARK: - Vault

/// Settings ▸ Vault (`vault-settings.tsx`): the logins, cards and addresses the agent can fill in
/// for you, and the password managers on the gateway's host it can read. Stored values never
/// come back to this device; removing an item asks first.
struct AdminVaultView: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        let vault = model.settings.vault
        List {
            AdminScopeSection()
            AdminBannerSection(error: vault.error, notice: vault.notice)
            Section {
                if vault.sources.isEmpty {
                    Text("This gateway reports no sources.").foregroundStyle(.secondary)
                }
                ForEach(vault.sources) { source in
                    AdminVaultSourceRow(source: source)
                }
                if vault.sources.contains(where: { $0.needsUnlock && $0.unlocked }) {
                    Button("Lock Every Source", systemImage: "lock") {
                        Task { await model.lockVaultSource(nil) }
                    }
                    .disabled(vault.busy)
                }
            } header: {
                Text("Sources")
                    .font(AppFont.footnote)
            } footer: {
                Text("Where the agent looks for a sign-in: the vault itself and password managers on the gateway's host.")
                    .font(AppFont.footnote)
            }
            Section {
                if let items = vault.items?.value {
                    if items.isEmpty {
                        Text("Nothing stored yet.").foregroundStyle(.secondary)
                    }
                    ForEach(items) { item in
                        VStack(alignment: .leading, spacing: 2) {
                            Text(item.label)
                            Text(Self.summary(item))
                                .font(AppFont.footnote)
                                .foregroundStyle(.secondary)
                                .lineLimit(2)
                        }
                        .swipeActions {
                            Button("Remove", systemImage: "trash", role: .destructive) {
                                model.requestRemoveVaultItem(item)
                            }
                        }
                        .contextMenu {
                            Button("Remove…", systemImage: "trash", role: .destructive) {
                                model.requestRemoveVaultItem(item)
                            }
                        }
                    }
                } else {
                    AdminLoadRow(error: vault.items?.error) {
                        Task { await model.loadVaultPane() }
                    }
                }
                Button("Add Item…", systemImage: "plus") {
                    model.settings.vault.addKind = "login"
                    model.settings.vault.error = nil
                    model.settings.vault.isAddFormPresented = true
                }
                .disabled(vault.busy)
            } header: {
                Text("Stored")
                    .font(AppFont.footnote)
            } footer: {
                Text("Swipe an item to remove it. Its secret never comes back to this device.")
                    .font(AppFont.footnote)
            }
        }
        .navigationTitle(SettingsPageId.vault.title)
        .refreshable { await model.loadVaultPane() }
        .adminPane(.vault) { await model.loadVaultPane() }
        .sheet(isPresented: Binding(
            get: { model.settings.vault.isAddFormPresented },
            set: { if !$0 { model.settings.vault.clearSecretDrafts() } }
        )) {
            AdminVaultAddSheet()
        }
        .sheet(isPresented: Binding(
            get: { model.settings.vault.unlockTargetName != nil },
            set: { if !$0 { model.cancelUnlockVaultSource() } }
        )) {
            AdminVaultUnlockSheet()
        }
        .adminConfirm(
            vault.removeConfirmationTarget,
            title: { "Remove “\($0.label)”?" },
            message: { "It goes from the gateway's vault (\($0.kind)). This can't be undone." },
            confirm: "Remove",
            dismiss: { model.settings.vault.removeConfirmationTarget = nil },
            action: { item in await model.executeRemoveVaultItem(item) }
        )
    }

    static func summary(_ item: VaultItem) -> String {
        var parts = [AdminChoices.vaultKinds.first { $0.value == item.kind }?.label ?? item.kind]
        if let identifier = item.identifier, !identifier.isEmpty { parts.append(identifier) }
        if let origin = item.origin, !origin.isEmpty { parts.append(origin) }
        if item.hasOtp { parts.append("one-time codes") }
        return parts.joined(separator: " · ")
    }
}

private struct AdminVaultSourceRow: View {
    @Environment(HermesAppModel.self) private var model
    let source: VaultSource

    var body: some View {
        let vault = model.settings.vault
        let busy = vault.busy && vault.busySourceName == source.name
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                Text(source.displayName)
                Text(status)
                    .font(AppFont.footnote)
                    .foregroundStyle(.secondary)
            }
            Spacer()
            if busy {
                ProgressView().controlSize(.small)
            } else if source.installed && source.needsUnlock && source.enabled {
                if source.unlocked {
                    Button("Lock") { Task { await model.lockVaultSource(source.name) } }
                        .buttonStyle(.borderless)
                        .disabled(vault.busy)
                } else {
                    Button("Unlock…") { model.beginUnlockVaultSource(source) }
                        .buttonStyle(.borderless)
                        .disabled(vault.busy)
                }
            }
            Toggle(source.displayName, isOn: Binding(
                get: { source.enabled },
                set: { on in Task { await model.toggleVaultSource(source, enabled: on) } }
            ))
            .labelsHidden()
            .disabled(vault.busy || (!source.installed && !source.enabled))
        }
    }

    private var status: String {
        if !source.installed { return "Not installed on the gateway's host" }
        if source.needsUnlock { return source.unlocked ? "Unlocked" : "Locked" }
        return source.enabled ? "On" : "Off"
    }
}

/// A password manager's master password: sent to the gateway once, wiped from this device as it
/// goes. A wrong one keeps the sheet open with the error.
private struct AdminVaultUnlockSheet: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        @Bindable var vault = model.settings.vault
        let name = vault.sources.first { $0.name == vault.unlockTargetName }?.displayName ?? vault.unlockTargetName ?? ""
        NavigationStack {
            Form {
                Section {
                    AdminSecretField(title: "Master password", text: $vault.unlockPassword, prompt: "Master password")
                        .onSubmit { Task { await model.submitVaultUnlock() } }
                } footer: {
                    Text("It goes to the gateway once to unlock \(name), and is not kept here.")
                        .font(AppFont.footnote)
                }
                if let error = vault.unlockError {
                    Section {
                        Text(error).foregroundStyle(.red)
                    }
                }
            }
            .navigationTitle("Unlock \(name)")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { model.cancelUnlockVaultSource() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Unlock") { Task { await model.submitVaultUnlock() } }
                        .disabled(vault.busy || vault.unlockPassword.isEmpty)
                }
            }
        }
        .presentationDetents([.medium, .large])
        .modifier(AdminPrivacyCovered())
    }
}

/// Add Item (`vault-settings.tsx`): a login, a payment card or an address. The secret fields are
/// wiped as the item is sent, and the whole form on Cancel.
private struct AdminVaultAddSheet: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        @Bindable var vault = model.settings.vault
        NavigationStack {
            Form {
                Section {
                    Picker("Kind", selection: $vault.addKind) {
                        ForEach(AdminChoices.vaultKinds, id: \.value) { kind in
                            Text(kind.label).tag(kind.value)
                        }
                    }
                    TextField("Label", text: $vault.addLabel, prompt: Text("Name it"))
                }
                switch vault.addKind {
                case "payment":
                    Section(titled: "Card") {
                        AdminSecretField(title: "Card number", text: $vault.addCardNumber, prompt: "Card number")
                            .keyboardType(.numberPad)
                        HStack {
                            TextField("MM", text: $vault.addExpMonth, prompt: Text("MM"))
                                .keyboardType(.numberPad)
                            TextField("YYYY", text: $vault.addExpYear, prompt: Text("YYYY"))
                                .keyboardType(.numberPad)
                            AdminSecretField(title: "CVC", text: $vault.addCvc, prompt: "CVC")
                                .keyboardType(.numberPad)
                        }
                        TextField("Name on card", text: $vault.addCardholderName)
                        TextField("Billing postal code", text: $vault.addBillingZip)
                    }
                case "address":
                    Section(titled: "Address") {
                        TextField("Full name", text: $vault.addFullName)
                        TextField("Address", text: $vault.addAddressLine1)
                        TextField("Address line 2", text: $vault.addAddressLine2)
                        TextField("City", text: $vault.addCity)
                        TextField("State or region", text: $vault.addState)
                        TextField("Postal code", text: $vault.addPostalCode)
                        TextField("Country", text: $vault.addCountry)
                        TextField("Phone", text: $vault.addPhone)
                            .keyboardType(.phonePad)
                        TextField("Email", text: $vault.addEmail)
                            .keyboardType(.emailAddress)
                            .adminPlainEntry()
                    }
                default:
                    Section(titled: "Sign-In") {
                        TextField("Website", text: $vault.addOrigin, prompt: Text("https://example.com"))
                            .keyboardType(.URL)
                            .adminPlainEntry()
                        Picker("Sign in with", selection: $vault.addIdentifierType) {
                            ForEach(AdminChoices.vaultIdentifierTypes, id: \.value) { type in
                                Text(type.label).tag(type.value)
                            }
                        }
                        TextField("Username, email or phone", text: $vault.addIdentifier)
                            .adminPlainEntry()
                        AdminSecretField(title: "Password", text: $vault.addPassword, prompt: "Password")
                        AdminSecretField(title: "One-time code secret", text: $vault.addOtpSecret, prompt: "One-time code secret (optional)")
                    }
                }
                if let error = vault.error {
                    Section {
                        Text(error).foregroundStyle(.red)
                    }
                }
            }
            .scrollDismissesKeyboard(.interactively)
            .navigationTitle("Add to Vault")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { model.settings.vault.clearSecretDrafts() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") { Task { await model.submitVaultAdd() } }
                        .disabled(vault.busy || vault.addLabel.trimmingCharacters(in: .whitespaces).isEmpty)
                }
            }
        }
        .modifier(AdminPrivacyCovered())
    }
}

// MARK: - Billing

/// Settings ▸ Billing (`app/settings/billing`): the Nous Portal account's credits and plan.
/// Every charge and plan change asks first; a charge is followed until it settles, and one the
/// gateway can't confirm says so rather than "failed". A refusal that needs more permission opens
/// the step-up page in the browser.
struct AdminBillingView: View {
    @Environment(HermesAppModel.self) private var model

    private enum BillingConfirmation {
        case charge(String)
        case saveAutoReload(threshold: String, reloadTo: String, alreadyEnabled: Bool)
        case keepGoing(Bool)
        case planChange(SubscriptionPreview)
        case disableAutoReload
        case cancelPlan
        case resumePlan
    }

    private var activeConfirmation: BillingConfirmation? {
        let billing = model.settings.billing
        if let amount = billing.pendingChargeConfirmationAmount { return .charge(amount) }
        if let reload = billing.pendingAutoReloadSave {
            let alreadyEnabled = billing.billing?.value?.autoReload?.enabled == true
            return .saveAutoReload(threshold: reload.threshold, reloadTo: reload.reloadTo, alreadyEnabled: alreadyEnabled)
        }
        if let enabled = billing.pendingKeepGoingConfirmation { return .keepGoing(enabled) }
        if let preview = billing.pendingPreview { return .planChange(preview) }
        if billing.pendingAutoReloadDisableConfirmation { return .disableAutoReload }
        if billing.pendingCancelConfirmation { return .cancelPlan }
        if billing.pendingResumeConfirmation { return .resumePlan }
        return nil
    }

    var body: some View {
        let billing = model.settings.billing
        let confirmation = activeConfirmation
        List {
            AdminScopeSection()
            AdminBannerSection(error: billing.error, notice: billing.notice)
            AdminBillingRefusalSection()
            if let state = billing.billing?.value {
                AdminBillingAccountSection(state: state)
                if state.loggedIn {
                    if state.canCharge {
                        AdminTopUpSection(state: state)
                    }
                    AdminAutoReloadSection(state: state)
                    if let keepGoing = state.keepGoingOnCredits {
                        Section {
                            Toggle("Keep going on credits", isOn: Binding(
                                get: { keepGoing },
                                set: { model.requestKeepGoingChange(enabled: $0) }
                            ))
                            .disabled(billing.keepGoingBusy || billing.previewBusy)
                        } footer: {
                            Text("When the plan's allowance runs out, the agent goes on using credits instead of stopping.")
                                .font(AppFont.footnote)
                        }
                    }
                }
            } else {
                Section {
                    AdminLoadRow(error: billing.billing?.error) {
                        Task { await model.loadBillingPane() }
                    }
                }
            }
            AdminPlanSection()
        }
        .navigationTitle(SettingsPageId.billing.title)
        .refreshable { await model.loadBillingPane() }
        .adminPane(.billing) { await model.loadBillingPane() }
        .adminConfirm(
            confirmation,
            title: Self.confirmationTitle,
            message: Self.confirmationMessage,
            confirm: confirmation.map(Self.confirmationButtonLabel) ?? "Confirm",
            destructive: confirmation.map(Self.confirmationIsDestructive) ?? false,
            dismiss: clearConfirmation,
            action: performConfirmation
        )
    }

    private func clearConfirmation() {
        let billing = model.settings.billing
        if billing.pendingChargeConfirmationAmount != nil {
            billing.pendingChargeConfirmationAmount = nil
        } else if billing.pendingAutoReloadSave != nil {
            billing.pendingAutoReloadSave = nil
        } else if billing.pendingKeepGoingConfirmation != nil {
            billing.pendingKeepGoingConfirmation = nil
        } else if billing.pendingPreview != nil {
            billing.pendingPreview = nil
        } else if billing.pendingAutoReloadDisableConfirmation {
            billing.pendingAutoReloadDisableConfirmation = false
        } else if billing.pendingCancelConfirmation {
            billing.pendingCancelConfirmation = false
        } else if billing.pendingResumeConfirmation {
            billing.pendingResumeConfirmation = false
        }
    }

    private func performConfirmation(_ confirmation: BillingConfirmation) async {
        switch confirmation {
        case .charge(let amount):
            await model.executeConfirmedCharge(amount)
        case .saveAutoReload(let threshold, let reloadTo, _):
            await model.executeConfirmedSaveAutoReload((threshold: threshold, reloadTo: reloadTo))
        case .keepGoing(let enabled):
            await model.executeConfirmedKeepGoingChange(enabled)
        case .planChange(let preview):
            await model.executeConfirmedPlanChange(preview)
        case .disableAutoReload:
            await model.executeDisableAutoReload()
        case .cancelPlan:
            await model.executeCancelSubscription()
        case .resumePlan:
            await model.executeResumeSubscription()
        }
    }

    private static func confirmationTitle(_ confirmation: BillingConfirmation) -> String {
        switch confirmation {
        case .charge(let amount): "Add $\(amount) in Credits?"
        case .saveAutoReload(_, _, let alreadyEnabled): alreadyEnabled ? "Update Auto-Reload?" : "Turn On Auto-Reload?"
        case .keepGoing(let enabled): enabled ? "Keep Going on Credits?" : "Stop at the Plan's Allowance?"
        case .planChange(let preview): "Change to \(preview.targetTierName ?? "This Plan")?"
        case .disableAutoReload: "Turn Off Auto-Reload?"
        case .cancelPlan: "Cancel the Plan?"
        case .resumePlan: "Undo the Scheduled Change?"
        }
    }

    private static func confirmationMessage(_ confirmation: BillingConfirmation) -> String {
        switch confirmation {
        case .charge(let amount): "Your card on file is charged $\(amount) now."
        case .saveAutoReload(let threshold, let reloadTo, _):
            "When credits fall below $\(threshold), your card is charged to bring them back to $\(reloadTo)."
        case .keepGoing(let enabled):
            enabled ? "Once the plan's allowance is used, the agent spends credits."
                : "Once the plan's allowance is used, the agent stops until it renews."
        case .planChange(let preview): Self.planChangeMessage(preview)
        case .disableAutoReload: "Credits are no longer topped up automatically."
        case .cancelPlan: "The plan ends with this billing period."
        case .resumePlan: "The current plan continues with its monthly charges."
        }
    }

    private static func confirmationButtonLabel(_ confirmation: BillingConfirmation) -> String {
        switch confirmation {
        case .charge: "Charge"
        case .saveAutoReload: "Save"
        case .keepGoing: "Change"
        case .planChange: "Change Plan"
        case .disableAutoReload: "Turn Off"
        case .cancelPlan: "Cancel Plan"
        case .resumePlan: "Undo"
        }
    }

    private static func confirmationIsDestructive(_ confirmation: BillingConfirmation) -> Bool {
        switch confirmation {
        case .disableAutoReload, .cancelPlan: true
        default: false
        }
    }

    private static func planChangeMessage(_ preview: SubscriptionPreview) -> String {
        var parts: [String] = []
        if preview.effect == "charge_now" {
            let amount = preview.amountDueNowCents.map { AdminBilling.dollars(cents: $0) } ?? "the difference"
            parts.append("Your card is charged \(amount) now.")
        } else if preview.effect == "scheduled" {
            parts.append("The change takes effect \(adminDate(preview.effectiveAt) ?? "at the end of this period").")
        }
        if let delta = preview.monthlyCreditsDelta, !delta.isEmpty {
            parts.append("Monthly credits change by \(delta).")
        }
        if let reason = preview.reason, !reason.isEmpty {
            parts.append(reason)
        }
        return parts.isEmpty ? "The plan changes." : parts.joined(separator: " ")
    }
}

/// A refusal from the billing server, with what can be done about it: the portal, step-up
/// authorization in the browser, or finishing a payment there.
private struct AdminBillingRefusalSection: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        let billing = model.settings.billing
        if billing.refusalMessage != nil || billing.needsStepUp || billing.upgradeRecoveryUrl != nil {
            Section {
                if let refusal = billing.refusalMessage {
                    Text(refusal).foregroundStyle(.orange)
                }
                if billing.needsStepUp {
                    Button(billing.stepUpInProgress ? "Waiting for Approval…" : "Allow Billing Changes…", systemImage: "lock.open") {
                        Task { await model.startBillingStepUp() }
                    }
                    .disabled(billing.stepUpInProgress)
                    if let code = billing.stepUpUserCode {
                        LabeledContent("Code") {
                            AdminCodeText(text: code, secret: true)
                        }
                        AdminCopyButton(title: "Copy Code", text: code, secret: true)
                    }
                    if let page = billing.stepUpVerificationUrl {
                        Button("Open the Approval Page", systemImage: "safari") { model.openValidatedExternalUrl(page) }
                    }
                    if let error = billing.stepUpError {
                        Text(error).foregroundStyle(.red)
                    }
                }
                if let recovery = billing.upgradeRecoveryUrl {
                    Button("Finish the Payment", systemImage: "creditcard") { model.openValidatedExternalUrl(recovery) }
                }
                if let portal = billing.refusalPortalUrl {
                    Button("Open the Billing Portal", systemImage: "safari") { model.openValidatedExternalUrl(portal) }
                }
            } footer: {
                Group {
                    if billing.needsStepUp {
                        Text("Changing billing needs a further approval of this device in the browser.")
                    }
                }
                .font(AppFont.footnote)
            }
        }
    }
}

/// The account: who it is, what is left, the card, the monthly cap, and usage.
private struct AdminBillingAccountSection: View {
    @Environment(HermesAppModel.self) private var model
    let state: BillingState

    var body: some View {
        Section {
            if !state.loggedIn {
                Text("This gateway isn't signed in to Nous Portal. Sign in under Providers & OAuth.")
                    .foregroundStyle(.secondary)
            } else {
                if let balance = state.balanceDisplay {
                    LabeledContent("Credits", value: balance)
                }
                if let org = state.orgName {
                    LabeledContent("Account", value: [org, state.role].compactMap { $0 }.joined(separator: " · "))
                }
                if let card = state.card {
                    LabeledContent("Card", value: card.display ?? card.masked)
                } else if let method = state.paymentMethod {
                    LabeledContent("Pays with", value: [method.brand, method.last4.map { "•••• \($0)" }, method.email].compactMap { $0 }.joined(separator: " "))
                }
                if let cap = state.monthlyCap {
                    LabeledContent("This month", value: "\(cap.spentDisplay) of \(cap.limitDisplay)")
                }
                if state.freeTierAccount {
                    Text(state.freeTierModel.map { "A free-tier account (\($0))." } ?? "A free-tier account.")
                        .font(AppFont.footnote)
                        .foregroundStyle(.secondary)
                }
                if let usage = state.usage, usage.available {
                    if let bar = usage.planBar {
                        AdminUsageBarRow(title: usage.planName ?? "Plan", bar: bar)
                    }
                    if let bar = usage.topupBar {
                        AdminUsageBarRow(title: "Top-up", bar: bar)
                    }
                    if let renews = usage.renewsDisplay {
                        LabeledContent("Renews", value: renews)
                    }
                }
                if let gauges = state.planUsage?.gauges {
                    ForEach(gauges) { gauge in
                        VStack(alignment: .leading, spacing: 4) {
                            HStack {
                                Text(gauge.title.isEmpty ? gauge.label : gauge.title)
                                Spacer()
                                Text("\(gauge.leftFraction.formatted(.percent.precision(.fractionLength(0)))) left")
                                    .font(AppFont.footnote.monospacedDigit())
                                    .foregroundStyle(.secondary)
                            }
                            ProgressView(value: min(max(gauge.leftFraction, 0), 1))
                        }
                    }
                }
                if let portal = state.portalUrl {
                    Button("Open the Billing Portal", systemImage: "safari") { model.openValidatedExternalUrl(portal) }
                }
            }
        } header: {
            Text("Account")
                .font(AppFont.footnote)
        }
    }
}

private struct AdminUsageBarRow: View {
    let title: String
    let bar: UsageBar

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text(title)
                Spacer()
                Text("\(bar.remainingDisplay) of \(bar.totalDisplay) left")
                    .font(AppFont.footnote.monospacedDigit())
                    .foregroundStyle(.secondary)
            }
            ProgressView(value: min(max(bar.fillFraction, 0), 1))
        }
    }
}

/// Add credits: a preset or another amount, asked first, then followed until it settles.
private struct AdminTopUpSection: View {
    @Environment(HermesAppModel.self) private var model
    let state: BillingState

    var body: some View {
        @Bindable var billing = model.settings.billing
        let bounds = model.billingBounds()
        Section {
            if !state.chargePresets.isEmpty {
                Picker("Preset Amount", selection: Binding(
                    get: { billing.selectedPresetUsd },
                    set: { preset in
                        billing.selectedPresetUsd = preset
                        billing.customAmountText = ""
                    }
                )) {
                    if billing.selectedPresetUsd == nil { Text("Choose").tag(String?.none) }
                    ForEach(Array(state.chargePresets.enumerated()), id: \.offset) { index, preset in
                        Text(index < state.chargePresetsDisplay.count ? state.chargePresetsDisplay[index] : "$\(preset)")
                            .tag(Optional(preset))
                    }
                }
                .pickerStyle(.segmented)
            }
            TextField("Other amount", text: Binding(
                get: { billing.customAmountText },
                set: { next in
                    billing.customAmountText = next
                    if !next.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        billing.selectedPresetUsd = nil
                    }
                }
            ), prompt: Text("Other amount in dollars"))
                .keyboardType(.decimalPad)
            Button("Add Credits…", systemImage: "plus.circle") { model.requestTopUpConfirmation() }
                .disabled(billing.busy || billing.chargeInFlight || billing.previewBusy)
            switch billing.chargePhase {
            case .idle:
                EmptyView()
            case .charging:
                Label("Charging…", systemImage: "hourglass")
            case .polling:
                Label("Waiting for the payment to settle…", systemImage: "hourglass")
            case .settled(let amount, _):
                Label("Added $\(amount).", systemImage: "checkmark.circle").foregroundStyle(.green)
            case .failed(let message):
                Label(message, systemImage: "xmark.circle").foregroundStyle(.red)
            case .unconfirmed(let message):
                Label(message, systemImage: "questionmark.circle").foregroundStyle(.orange)
            }
        } header: {
            Text("Add Credits")
                .font(AppFont.footnote)
        } footer: {
            Text("Between $\(bounds.minUsd.formatted()) and $\(bounds.maxUsd.formatted()). Check the billing portal before retrying an unconfirmed charge.")
                .font(AppFont.footnote)
        }
    }
}

/// Auto-Reload: below a threshold, the card tops credits back up to an amount. Saving and
/// turning it off ask first.
private struct AdminAutoReloadSection: View {
    @Environment(HermesAppModel.self) private var model
    let state: BillingState

    var body: some View {
        @Bindable var billing = model.settings.billing
        let reload = state.autoReload
        Section {
            LabeledContent("Status", value: reload?.enabled == true
                ? "On: below \(reload?.thresholdDisplay ?? "?"), back to \(reload?.reloadToDisplay ?? "?")"
                : "Off")
            if let card = reload?.card, card.kind != "none" {
                LabeledContent("Card", value: [card.brand, card.last4.map { "•••• \($0)" }].compactMap { $0 }.joined(separator: " "))
            }
            LabeledContent("Below") {
                TextField("Threshold", text: $billing.autoReloadThresholdText, prompt: Text("10"))
                    .keyboardType(.decimalPad)
                    .multilineTextAlignment(.trailing)
            }
            LabeledContent("Back to") {
                TextField("Amount", text: $billing.autoReloadTargetText, prompt: Text("50"))
                    .keyboardType(.decimalPad)
                    .multilineTextAlignment(.trailing)
            }
            Button(reload?.enabled == true ? "Save Auto-Reload…" : "Turn On Auto-Reload…", systemImage: "arrow.clockwise.circle") {
                model.requestSaveAutoReload()
            }
            .disabled(billing.busy || billing.previewBusy)
            if reload?.enabled == true {
                Button("Turn Off Auto-Reload…", systemImage: "xmark.circle", role: .destructive) {
                    model.settings.billing.pendingAutoReloadDisableConfirmation = true
                }
                .disabled(billing.busy || billing.previewBusy)
            }
        } header: {
            Text("Auto-Reload")
                .font(AppFont.footnote)
        } footer: {
            Text("Amounts in dollars.")
                .font(AppFont.footnote)
        }
    }
}

/// The plan: the current one and what is scheduled, the plans on offer (a change is previewed,
/// then asked), and cancelling.
private struct AdminPlanSection: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        let billing = model.settings.billing
        Section {
            if let subscription = billing.subscription?.value {
                if let current = subscription.current {
                    LabeledContent("Plan", value: current.tierName ?? "None")
                    if let left = current.creditsRemaining {
                        LabeledContent("Credits left", value: left)
                    }
                    if let ends = adminDate(current.cycleEndsAt) {
                        LabeledContent("Renews", value: ends)
                    }
                    if let pending = current.pendingDowngradeDisplay ?? current.pendingDowngradeTierName {
                        let when = adminDate(current.pendingDowngradeAt)
                        Text(when.map { "Changes to \(pending) on \($0)." } ?? "Changes to \(pending).")
                            .font(AppFont.footnote)
                            .foregroundStyle(.secondary)
                    }
                    if current.cancelAtPeriodEnd {
                        Text("Ends \(current.cancellationEffectiveDisplay ?? adminDate(current.cancellationEffectiveAt) ?? "with this period").")
                            .font(AppFont.footnote)
                            .foregroundStyle(.orange)
                    }
                    if current.cancelAtPeriodEnd || current.pendingDowngradeTierName != nil {
                        Button("Undo the Scheduled Change…", systemImage: "arrow.uturn.backward") {
                            model.requestResumeSubscription()
                        }
                        .disabled(billing.busy || billing.previewBusy)
                    }
                }
                ForEach(subscription.tiers) { tier in
                    Button {
                        Task { await model.beginPlanChange(tierId: tier.tierId) }
                    } label: {
                        HStack {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(tier.name)
                                Text([tier.dollarsPerMonthDisplay, tier.monthlyCredits.map { "\($0) credits" }].compactMap { $0 }.joined(separator: " · "))
                                    .font(AppFont.footnote)
                                    .foregroundStyle(.secondary)
                            }
                            Spacer()
                            if tier.isCurrent {
                                Image(systemName: "checkmark").foregroundStyle(AppTheme.accent)
                            }
                        }
                        .contentShape(Rectangle())
                    }
                    .tint(.primary)
                    .disabled(tier.isCurrent || !tier.isEnabled || !subscription.canChangePlan || billing.previewBusy || billing.busy)
                }
                if subscription.current?.tierId != nil, subscription.current?.cancelAtPeriodEnd == false, subscription.canChangePlan {
                    Button("Cancel the Plan…", systemImage: "xmark.circle", role: .destructive) {
                        model.settings.billing.pendingCancelConfirmation = true
                    }
                    .disabled(billing.busy || billing.previewBusy)
                }
                if !subscription.canChangePlan {
                    Text(subscription.isAdmin ? "Plans can't be changed for this account here." : "Only an admin of the account can change its plan.")
                        .font(AppFont.footnote)
                        .foregroundStyle(.secondary)
                }
            } else {
                AdminLoadRow(error: billing.subscription?.error) {
                    Task { await model.loadBillingPane() }
                }
            }
        } header: {
            Text("Plan")
                .font(AppFont.footnote)
        } footer: {
            Text("Choosing a plan shows what it costs before anything changes.")
                .font(AppFont.footnote)
        }
    }
}
