import HermesCore
import SwiftUI
import UIKit

// MARK: - Messaging

/// Settings ▸ Messaging (`app/messaging`): the platforms the gateway talks on (Telegram,
/// Discord, Slack…), each with its credentials and allowlists, a connection test, Team Relay
/// linking and Telegram's QR setup; then the people asking to message the agent (DM pairing). A
/// change the gateway can't apply live says to restart it; the app never restarts it.
struct AdminMessagingView: View {
    @Environment(HermesAppModel.self) private var model
    @State private var showsDetail = false

    var body: some View {
        let gatewayId = model.settings.scope?.gatewayId ?? ""
        AdminListDetail(showsDetail: $showsDetail) {
            list
        } detail: {
            AdminPlatformDetail()
                .id(model.settings.messaging.selectedPlatformId)
        }
        .navigationTitle(SettingsPageId.messaging.title)
        .adminPane(.messaging) { await model.loadSettingsMessaging() }
        // `platforms.changed` and `pairing.changed` each re-read their part, keeping drafts.
        .onChange(of: model.platformsChangeTick[gatewayId] ?? 0) {
            Task { await model.refreshMessagingPlatforms() }
        }
        .onChange(of: model.pairingChangeTick[gatewayId] ?? 0) {
            Task { await model.refreshMessagingPairing() }
        }
    }

    private var list: some View {
        let messaging = model.settings.messaging
        return List {
            AdminScopeSection()
            AdminBannerSection(error: messaging.error, notice: messaging.notice)
            Section {
                if let platforms = messaging.platforms?.value {
                    ForEach(platforms, id: \.id) { platform in
                        Button {
                            model.settings.messaging.selectedPlatformId = platform.id
                            showsDetail = true
                        } label: {
                            AdminPlatformRow(platform: platform, selected: platform.id == messaging.selectedPlatformId)
                        }
                        .tint(.primary)
                    }
                } else {
                    AdminLoadRow(error: messaging.platforms?.error) {
                        Task { await model.loadSettingsMessaging(force: true) }
                    }
                }
            } header: {
                Text("Platforms")
                    .font(AppFont.footnote)
            }
            AdminPairingSections()
        }
        .refreshable { await model.loadSettingsMessaging(force: true) }
        .adminConfirm(
            messaging.pendingRevokePairing,
            title: { "Revoke \($0.username ?? $0.displayName ?? $0.userId)?" },
            message: { "They can no longer message the agent on \($0.platform) until they pair again." },
            confirm: "Revoke",
            dismiss: { model.settings.messaging.pendingRevokePairing = nil },
            action: { user in await model.confirmRevokePairing(user) }
        )
        .adminConfirm(
            messaging.pendingClearPendingPlatform,
            title: { $0.isEmpty ? "Clear Every Pending Request?" : "Clear Pending Requests on \($0)?" },
            message: { _ in "The people waiting are refused; they can ask again." },
            confirm: "Clear",
            dismiss: { model.settings.messaging.pendingClearPendingPlatform = nil },
            action: { platform in await model.confirmClearPendingPairing(platform) }
        )
    }
}

private struct AdminPlatformRow: View {
    @Environment(\.horizontalSizeClass) private var sizeClass
    let platform: MessagingPlatformInfo
    let selected: Bool

    var body: some View {
        HStack {
            Image(systemName: "circle.fill")
                .font(AppFont.symbol(size: 8))
                .foregroundStyle(color)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(platform.name)
                Text(AdminPlatformState.text(platform))
                    .font(AppFont.footnote)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer()
            if sizeClass == .regular && selected {
                Image(systemName: "checkmark").foregroundStyle(AppTheme.accent)
            }
        }
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }

    private var color: Color {
        if platform.errorMessage != nil || platform.state == "error" { return .red }
        if platform.enabled && platform.configured { return .green }
        if platform.enabled { return .orange }
        return .secondary
    }
}

enum AdminPlatformState {
    static func text(_ platform: MessagingPlatformInfo) -> String {
        if !platform.enabled { return platform.configured ? "Off" : "Not set up" }
        if !platform.configured { return "On · needs settings" }
        return platform.state.isEmpty ? "On" : "On · \(platform.state.replacingOccurrences(of: "_", with: " "))"
    }
}

/// DM pairing: people who asked to message the agent, and those let in.
private struct AdminPairingSections: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        let messaging = model.settings.messaging
        if let pairing = messaging.pairing?.value {
            Section {
                if pairing.pending.isEmpty {
                    Text("No one is waiting.").foregroundStyle(.secondary)
                }
                ForEach(pairing.pending, id: \.id) { user in
                    HStack {
                        AdminPairingUserLabel(user: user, date: user.createdAt)
                        Spacer()
                        Button("Approve") { Task { await model.approvePairingRequest(user) } }
                            .buttonStyle(.borderless)
                            .disabled(messaging.pairingBusyKey == user.id)
                    }
                }
                if !pairing.pending.isEmpty {
                    Button("Clear Pending Requests…", systemImage: "xmark.circle", role: .destructive) {
                        model.requestClearPendingPairing()
                    }
                    .disabled(messaging.busy)
                }
            } header: {
                Text("Pairing Requests")
                    .font(AppFont.footnote)
            } footer: {
                Text("Someone who messages the bot on a platform that asks for pairing waits here until you approve them.")
                    .font(AppFont.footnote)
            }
            Section(titled: "Paired") {
                if pairing.approved.isEmpty {
                    Text("No one yet.").foregroundStyle(.secondary)
                }
                ForEach(pairing.approved, id: \.id) { user in
                    AdminPairingUserLabel(user: user, date: user.approvedAt)
                        .swipeActions {
                            Button("Revoke", systemImage: "person.crop.circle.badge.xmark", role: .destructive) {
                                model.requestRevokePairing(user)
                            }
                        }
                        .contextMenu {
                            Button("Revoke…", systemImage: "person.crop.circle.badge.xmark", role: .destructive) {
                                model.requestRevokePairing(user)
                            }
                        }
                }
            }
        } else if let error = messaging.pairing?.error {
            Section(titled: "Pairing") {
                Text(error).foregroundStyle(.secondary)
            }
        }
    }
}

private struct AdminPairingUserLabel: View {
    let user: PairingUser
    let date: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(user.displayName ?? user.username ?? user.userId)
            Text([user.username.map { "@\($0)" }, user.platform, adminDate(date)].compactMap { $0 }.joined(separator: " · "))
                .font(AppFont.footnote)
                .foregroundStyle(.secondary)
        }
    }
}

/// The selected platform: on or off, its state, its settings, a test, Team Relay or Telegram's
/// QR setup where they apply.
private struct AdminPlatformDetail: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        let messaging = model.settings.messaging
        let platform = messaging.platforms?.value?.first { $0.id == messaging.selectedPlatformId }
        Group {
            if let platform {
                form(platform, messaging)
            } else if messaging.platforms?.value != nil {
                ContentUnavailableView("No Platform", systemImage: "message", description: Text("Choose a platform."))
            } else {
                ProgressView()
            }
        }
        .adminPane(.messaging, isDetail: true)
        .sheet(isPresented: Binding(
            get: { model.settings.messaging.showTelegramOnboardingSheet },
            set: { if !$0 { Task { await model.cancelTelegramOnboarding() } } }
        )) {
            AdminTelegramSetupSheet()
        }
        .adminConfirm(
            messaging.pendingClearEnv,
            title: { "Clear \($0.label)?" },
            message: { "\($0.platformName) loses this saved value on the gateway." },
            confirm: "Clear",
            dismiss: { model.settings.messaging.pendingClearEnv = nil },
            action: { target in await model.confirmClearMessagingPlatformEnv(target) }
        )
        .adminConfirm(
            messaging.pendingUnlinkRelay,
            title: { "Unlink \($0.username ?? $0.displayName ?? $0.platformUserId)?" },
            message: { _ in "That account can no longer reach this agent through Team Relay's bot." },
            confirm: "Unlink",
            dismiss: { model.settings.messaging.pendingUnlinkRelay = nil },
            action: { account in await model.confirmUnlinkRelayAccount(account) }
        )
    }

    private func form(_ platform: MessagingPlatformInfo, _ messaging: SettingsMessagingState) -> some View {
        let saving = messaging.savingPlatformId == platform.id
        let basic = platform.envVars.filter { !$0.advanced }
        let advanced = platform.envVars.filter(\.advanced)
        return Form {
            AdminBannerSection(error: messaging.error, notice: messaging.notice)
            Section {
                Toggle("On", isOn: Binding(
                    get: { platform.enabled },
                    set: { on in Task { await model.toggleMessagingPlatformEnabled(platform, enabled: on) } }
                ))
                .disabled(saving)
                LabeledContent("State", value: AdminPlatformState.text(platform))
                if let error = platform.errorMessage, !error.isEmpty {
                    Text(error).foregroundStyle(.red).font(AppFont.footnote)
                }
                if !platform.description.isEmpty {
                    Text(platform.description).font(AppFont.footnote).foregroundStyle(.secondary)
                }
                if let ingress = platform.ingressUrl, !ingress.isEmpty {
                    LabeledContent("Address") { AdminCodeText(text: ingress) }
                    AdminCopyButton(title: "Copy Address", text: ingress)
                }
                if let docs = platform.docsUrl {
                    Button("Setup Guide", systemImage: "book") { model.openValidatedExternalUrl(docs) }
                }
            }
            if platform.id == "telegram" {
                Section {
                    Button("Set Up with a QR Code…", systemImage: "qrcode") { model.openTelegramOnboardingSheet() }
                } footer: {
                    Text("Make a new bot with BotFather from Telegram itself, and connect it here.")
                        .font(AppFont.footnote)
                }
            }
            if platform.relayFronted {
                AdminRelaySection(platform: platform)
            }
            if !basic.isEmpty {
                Section(titled: "Settings") {
                    ForEach(basic, id: \.key) { envVar in
                        AdminPlatformEnvRow(platform: platform, envVar: envVar)
                    }
                }
            }
            if !advanced.isEmpty {
                Section(titled: "Advanced") {
                    ForEach(advanced, id: \.key) { envVar in
                        AdminPlatformEnvRow(platform: platform, envVar: envVar)
                    }
                }
            }
            Section {
                Button(saving ? "Saving…" : "Save", systemImage: "checkmark.circle") {
                    Task { await model.saveMessagingPlatformEnv(platform) }
                }
                .disabled(saving)
                Button(messaging.testingPlatformId == platform.id ? "Testing…" : "Test Connection", systemImage: "antenna.radiowaves.left.and.right") {
                    Task { await model.testMessagingPlatform(platform) }
                }
                .disabled(messaging.testingPlatformId != nil)
                if let result = messaging.platformTestResults[platform.id] {
                    Label(result.message, systemImage: result.ok ? "checkmark.circle" : "xmark.circle")
                        .foregroundStyle(result.ok ? Color.green : Color.red)
                    if let posture = result.authPosture {
                        LabeledContent("Who can message", value: posture.replacingOccurrences(of: "_", with: " "))
                    }
                }
            } footer: {
                Text("Saved passwords never come back to this device: a blank field keeps the saved one.")
                    .font(AppFont.footnote)
            }
        }
        .scrollDismissesKeyboard(.interactively)
        .navigationTitle(platform.name)
    }
}

/// One platform setting: a password (write-only, with Clear), an allowlist (entries to add and
/// remove), or plain text.
private struct AdminPlatformEnvRow: View {
    @Environment(HermesAppModel.self) private var model
    let platform: MessagingPlatformInfo
    let envVar: MessagingEnvVarInfo
    @State private var newEntry = ""

    var body: some View {
        let label = envVar.label.isEmpty ? envVar.key : envVar.label
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(envVar.required ? "\(label) (required)" : label).font(AppFont.subheadline)
                Spacer()
                if envVar.isPassword && envVar.isSet {
                    Button("Clear…", role: .destructive) {
                        model.requestClearMessagingPlatformEnv(platform: platform, envVar: envVar)
                    }
                    .buttonStyle(.borderless)
                    .font(AppFont.callout)
                }
            }
            if envVar.isPassword {
                AdminSecretField(title: label, text: edit, prompt: passwordPrompt)
            } else if envVar.isList {
                let entries = model.messagingAllowlistEntries(platformId: platform.id, key: envVar.key)
                ForEach(entries, id: \.self) { entry in
                    HStack {
                        Text(verbatim: entry).font(AppFont.mono(.callout))
                        Spacer()
                        Button("Remove", systemImage: "minus.circle.fill", role: .destructive) {
                            model.removeMessagingAllowlistEntry(platformId: platform.id, key: envVar.key, entry: entry)
                        }
                        .labelStyle(.iconOnly)
                        .buttonStyle(.borderless)
                    }
                }
                HStack {
                    TextField("Add", text: $newEntry, prompt: Text("Add an entry"))
                        .adminPlainEntry()
                        .onSubmit(add)
                    Button("Add", action: add)
                        .buttonStyle(.borderless)
                        .disabled(newEntry.trimmingCharacters(in: .whitespaces).isEmpty)
                }
            } else {
                TextField(label, text: edit, prompt: Text("Not set"))
                    .adminPlainEntry()
            }
            if !envVar.description.isEmpty {
                Text(envVar.description).font(AppFont.footnote).foregroundStyle(.secondary)
            }
            if let url = envVar.url {
                Button("Where to Find It", systemImage: "safari") { model.openValidatedExternalUrl(url) }
                    .buttonStyle(.borderless)
                    .font(AppFont.footnote)
            }
        }
    }

    private var edit: Binding<String> {
        Binding(
            get: { model.settings.messaging.edits[platform.id]?[envVar.key] ?? (envVar.isPassword ? "" : envVar.value) },
            set: { model.setMessagingEdit(platformId: platform.id, key: envVar.key, value: $0) }
        )
    }

    private var passwordPrompt: String {
        guard envVar.isSet else { return "Not set" }
        if let preview = envVar.redactedPreview, !preview.isEmpty {
            return "Saved (\(preview)); leave blank to keep"
        }
        return "Saved; leave blank to keep"
    }

    private func add() {
        model.addMessagingAllowlistEntry(platformId: platform.id, key: envVar.key, rawEntry: newEntry)
        newEntry = ""
    }
}

/// Team Relay (`relay-link.tsx`): this platform reaches the agent through Team Relay's shared bot.
/// Linking gives a code to send the bot; the account shows here once the bot has it.
private struct AdminRelaySection: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.openURL) private var openURL
    let platform: MessagingPlatformInfo

    var body: some View {
        let messaging = model.settings.messaging
        Section {
            if let links = messaging.relayLinks?.value {
                if links.managedBy == "portal" {
                    Text("Accounts for this gateway are linked in the portal.")
                    if let portal = links.portalUrl {
                        Button("Open the Portal", systemImage: "safari") { model.openValidatedExternalUrl(portal) }
                    }
                } else {
                    let accounts = links.platforms.filter { $0.platform == platform.id }.flatMap(\.accounts)
                    ForEach(accounts, id: \.platformUserId) { account in
                        HStack {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(account.displayName ?? account.username ?? account.platformUserId)
                                if let linked = adminDate(account.linkedAt) {
                                    Text("Linked \(linked)").font(AppFont.footnote).foregroundStyle(.secondary)
                                }
                            }
                            Spacer()
                            Button("Unlink…", role: .destructive) { model.requestUnlinkRelayAccount(account) }
                                .buttonStyle(.borderless)
                                .disabled(messaging.relayBusy)
                        }
                    }
                    if let active = messaging.activeRelayLink, active.platform == platform.id {
                        LabeledContent("Code") {
                            AdminCodeText(text: active.code.code, secret: true)
                        }
                        AdminCodeText(text: active.code.command, secret: true)
                        AdminCopyButton(title: "Copy the Message", text: active.code.command, secret: true)
                        if let bot = active.code.botUrl, let safe = safeExternalBrowserUrl(raw: bot), let url = URL(string: safe) {
                            Button("Open the Bot", systemImage: "arrow.up.forward.app") { openURL(url) }
                        }
                        if let expires = adminDate(active.code.expiresAt) {
                            Text("Waiting for the bot · the code expires \(expires)")
                                .font(AppFont.footnote)
                                .foregroundStyle(.secondary)
                        }
                        Button("Stop Waiting", systemImage: "xmark.circle", role: .destructive) {
                            model.dismissActiveRelayLink()
                        }
                    } else {
                        Button(messaging.relayBusy ? "Getting a Code…" : "Link an Account…", systemImage: "link") {
                            Task { await model.startRelayLink(platform: platform.id) }
                        }
                        .disabled(messaging.relayBusy)
                    }
                }
            } else {
                AdminLoadRow(error: messaging.relayLinks?.error) {
                    Task { await model.loadSettingsMessaging(force: true) }
                }
            }
        } header: {
            Text("Team Relay")
                .font(AppFont.footnote)
        } footer: {
            Text("Send the message to the bot from your \(platform.name) account; it shows here once the bot has it.")
                .font(AppFont.footnote)
        }
    }
}

/// Telegram's QR setup (`telegram-qr-setup.tsx`): the gateway asks BotFather for a new bot,
/// Telegram confirms it, and Connect writes it into the gateway with the people allowed to message
/// it. A phone can't scan its own screen: Open in Telegram does it here.
private struct AdminTelegramSetupSheet: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.openURL) private var openURL
    @State private var botName = ""
    @State private var userId = ""
    @State private var qrImage: UIImage?
    @State private var showsQRFullScreen = false

    var body: some View {
        let messaging = model.settings.messaging
        NavigationStack {
            Form {
                if let active = messaging.activeTelegramOnboarding {
                    Section {
                        if let qrImage {
                            Button {
                                showsQRFullScreen = true
                            } label: {
                                Image(uiImage: qrImage)
                                    .interpolation(.none)
                                    .resizable()
                                    .scaledToFit()
                                    .frame(maxWidth: 260)
                                    .frame(maxWidth: .infinity)
                            }
                            .buttonStyle(.plain)
                            .accessibilityLabel("QR code; shows it full screen")
                        }
                        // The gateway's link goes only to Telegram (its app or https), nothing else.
                        if let link = active.start.deepLink, let url = URL(string: link),
                           ["https", "tg"].contains(url.scheme?.lowercased() ?? "") {
                            Button("Open in Telegram", systemImage: "paperplane") { openURL(url) }
                        }
                        if let expires = adminDate(active.start.expiresAt) {
                            Text("Expires \(expires)").font(AppFont.footnote).foregroundStyle(.secondary)
                        }
                    } footer: {
                        Text("Scan the code with Telegram on another device, or open it in Telegram here, then follow BotFather's steps.")
                            .font(AppFont.footnote)
                    }
                    Section(titled: "Status") {
                        LabeledContent("Telegram", value: status(active.status.status))
                        if let bot = active.status.botUsername {
                            LabeledContent("Bot", value: "@\(bot)")
                        }
                        if let message = active.status.errorMessage, !message.isEmpty {
                            Text(message).font(AppFont.footnote).foregroundStyle(.secondary)
                        }
                        if active.status.status == "expired" {
                            Button("Get a New Code", systemImage: "arrow.clockwise") {
                                Task { await model.startTelegramOnboarding(botName: active.botName) }
                            }
                            .disabled(messaging.telegramOnboardingBusy)
                        }
                    }
                    Section {
                        ForEach(active.allowedUserIds, id: \.self) { id in
                            HStack {
                                Text(verbatim: id).font(AppFont.mono(.callout))
                                Spacer()
                                Button("Remove", systemImage: "minus.circle.fill", role: .destructive) {
                                    model.removeTelegramOnboardingAllowedUserId(id)
                                }
                                .labelStyle(.iconOnly)
                                .buttonStyle(.borderless)
                            }
                        }
                        HStack {
                            TextField("User ID", text: $userId, prompt: Text("Telegram user ID"))
                                .keyboardType(.numberPad)
                            Button("Add") {
                                model.addTelegramOnboardingAllowedUserId(userId)
                                if model.settings.messaging.activeTelegramOnboarding?.validationError == nil { userId = "" }
                            }
                            .buttonStyle(.borderless)
                            .disabled(userId.trimmingCharacters(in: .whitespaces).isEmpty)
                        }
                        if let problem = active.validationError {
                            Text(problem).font(AppFont.footnote).foregroundStyle(.red)
                        }
                    } header: {
                        Text("Who Can Message It")
                            .font(AppFont.footnote)
                    } footer: {
                        Text("Telegram user IDs. Yours joins the list once Telegram confirms the bot.")
                            .font(AppFont.footnote)
                    }
                    Section {
                        Button(active.busy ? "Connecting…" : "Connect the Bot", systemImage: "checkmark.circle") {
                            Task { await model.applyTelegramOnboarding() }
                        }
                        .disabled(!active.canApply)
                    } footer: {
                        Text("Ready once Telegram confirms the new bot.")
                            .font(AppFont.footnote)
                    }
                } else {
                    Section {
                        TextField("Bot name", text: $botName, prompt: Text("Optional"))
                        Button(messaging.telegramOnboardingBusy ? "Starting…" : "Get a QR Code", systemImage: "qrcode") {
                            Task { await model.startTelegramOnboarding(botName: botName) }
                        }
                        .disabled(messaging.telegramOnboardingBusy)
                    } footer: {
                        Text("The gateway asks Telegram's BotFather for a new bot and shows a code that opens the request in Telegram.")
                            .font(AppFont.footnote)
                    }
                    if let error = messaging.error {
                        Section {
                            Text(error).foregroundStyle(.red)
                        }
                    }
                }
            }
            .navigationTitle("Telegram Setup")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { Task { await model.cancelTelegramOnboarding() } }
                }
            }
            .task(id: messaging.activeTelegramOnboarding?.start.qrPayload) {
                qrImage = messaging.activeTelegramOnboarding.flatMap { AdminQRCode.image($0.start.qrPayload) }
            }
            .fullScreenCover(isPresented: $showsQRFullScreen) {
                AdminFullScreenQR(image: qrImage) { showsQRFullScreen = false }
            }
        }
        .modifier(AdminPrivacyCovered())
    }

    private func status(_ value: String) -> String {
        switch value {
        case "waiting": "Waiting for the new bot"
        case "ready": "Bot ready"
        case "expired": "Expired"
        default: value.capitalized
        }
    }
}

/// The QR code alone, as large as the screen allows, for another device to scan.
private struct AdminFullScreenQR: View {
    let image: UIImage?
    let done: () -> Void

    var body: some View {
        NavigationStack {
            ZStack {
                Color.white.ignoresSafeArea()
                if let image {
                    Image(uiImage: image)
                        .interpolation(.none)
                        .resizable()
                        .scaledToFit()
                        .padding(24)
                        .accessibilityLabel("QR code")
                }
            }
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done", action: done)
                }
            }
        }
        .modifier(AdminPrivacyCovered())
    }
}

// MARK: - Webhooks

/// Settings ▸ Webhooks (`app/webhooks`): signed routes other services call to start the agent.
/// A new route's signing secret shows once, right after it is made; deleting a route asks first.
struct AdminWebhooksView: View {
    @Environment(HermesAppModel.self) private var model
    @State private var showsDetail = false

    var body: some View {
        let webhooks = model.settings.webhooks
        AdminListDetail(showsDetail: $showsDetail) {
            list
        } detail: {
            AdminWebhookDetail()
        }
        .navigationTitle(SettingsPageId.webhooks.title)
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button("New Webhook", systemImage: "plus") { model.openCreateWebhookSheet() }
                    .disabled(webhooks.webhooks?.value?.enabled != true || webhooks.busy)
            }
        }
        .adminPane(.webhooks) { await model.loadSettingsWebhooks() }
        // One sheet: the form, then the new route's one-time secret.
        .sheet(isPresented: Binding(
            get: { model.settings.webhooks.showCreateSheet || model.settings.webhooks.createdSecret != nil },
            set: { shown in
                if !shown {
                    model.settings.webhooks.showCreateSheet = false
                    model.dismissCreatedWebhookSecret()
                }
            }
        )) {
            AdminWebhookCreateSheet()
        }
    }

    private var list: some View {
        let webhooks = model.settings.webhooks
        return List {
            AdminScopeSection()
            AdminBannerSection(error: webhooks.error, notice: webhooks.notice)
            if let state = webhooks.webhooks?.value {
                if !state.enabled {
                    Section {
                        Button(webhooks.busy ? "Turning On…" : "Turn On Webhooks", systemImage: "power") {
                            Task { await model.enableWebhooks() }
                        }
                        .disabled(webhooks.busy)
                    } footer: {
                        Text("Webhooks are off on this gateway. Turning them on may need the gateway restarted, which you do on its host.")
                            .font(AppFont.footnote)
                    }
                }
                Section {
                    ForEach(state.subscriptions, id: \.name) { route in
                        Button {
                            model.settings.webhooks.selectedName = route.name
                            showsDetail = true
                        } label: {
                            AdminWebhookRow(route: route, selected: route.name == webhooks.selectedName)
                        }
                        .tint(.primary)
                    }
                    if state.subscriptions.isEmpty {
                        Text("No webhooks yet.").foregroundStyle(.secondary)
                    }
                }
            } else {
                Section {
                    AdminLoadRow(error: webhooks.webhooks?.error) {
                        Task { await model.loadSettingsWebhooks(force: true) }
                    }
                }
            }
        }
        .refreshable { await model.loadSettingsWebhooks(force: true) }
    }
}

private struct AdminWebhookRow: View {
    @Environment(\.horizontalSizeClass) private var sizeClass
    let route: WebhookRoute
    let selected: Bool

    var body: some View {
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                Text(route.name)
                Text(route.enabled ? (route.description.isEmpty ? "On" : route.description) : "Off")
                    .font(AppFont.footnote)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
            }
            Spacer()
            if sizeClass == .regular && selected {
                Image(systemName: "checkmark").foregroundStyle(AppTheme.accent)
            }
        }
        .contentShape(Rectangle())
    }
}

/// The selected route: its address, what starts it and where the result goes; on or off; Delete.
private struct AdminWebhookDetail: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        let webhooks = model.settings.webhooks
        let route = webhooks.webhooks?.value?.subscriptions.first { $0.name == webhooks.selectedName }
        Group {
            if let route {
                Form {
                    AdminBannerSection(error: webhooks.error, notice: webhooks.notice)
                    Section {
                        Toggle("On", isOn: Binding(
                            get: { route.enabled },
                            set: { on in Task { await model.toggleWebhookEnabled(name: route.name, enabled: on) } }
                        ))
                        .disabled(webhooks.busy)
                        if !route.description.isEmpty {
                            Text(route.description).foregroundStyle(.secondary)
                        }
                    }
                    Section(titled: "Address") {
                        AdminCodeText(text: route.url)
                        AdminCopyButton(title: "Copy Address", text: route.url)
                    }
                    Section {
                        LabeledContent("Events", value: route.events.isEmpty ? "Any" : route.events.joined(separator: ", "))
                        LabeledContent("Delivers to", value: route.deliver)
                        if route.deliverOnly {
                            Text("Delivers the payload as it is, without the agent.").font(AppFont.footnote).foregroundStyle(.secondary)
                        }
                        if !route.skills.isEmpty {
                            LabeledContent("Skills", value: route.skills.joined(separator: ", "))
                        }
                    }
                    if !route.prompt.isEmpty {
                        Section(titled: "Prompt") {
                            Text(route.prompt).textSelection(.enabled)
                        }
                    }
                    Section {
                        Button("Delete Webhook…", systemImage: "trash", role: .destructive) {
                            model.requestDeleteWebhook(name: route.name)
                        }
                        .disabled(webhooks.busy)
                    }
                }
                .navigationTitle(route.name)
            } else if webhooks.webhooks?.value != nil {
                ContentUnavailableView("No Webhook", systemImage: "antenna.radiowaves.left.and.right", description: Text("Choose a webhook, or add one."))
            } else {
                ProgressView()
            }
        }
        .adminPane(.webhooks, isDetail: true)
        .adminConfirm(
            webhooks.pendingDeleteName,
            title: { "Delete “\($0)”?" },
            message: { _ in "Calls to its address stop working. A new webhook gets a new address and secret." },
            confirm: "Delete Webhook",
            dismiss: { model.settings.webhooks.pendingDeleteName = nil },
            action: { name in await model.confirmDeleteWebhook(name) }
        )
    }
}

/// New Webhook (`webhooks/index.tsx`), then its signing secret, shown this once.
private struct AdminWebhookCreateSheet: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        @Bindable var model = model
        let webhooks = model.settings.webhooks
        NavigationStack {
            Group {
                if let created = webhooks.createdSecret {
                    Form {
                        Section {
                            AdminCodeText(text: created.secret, secret: true)
                            AdminCopyButton(title: "Copy Secret", text: created.secret, secret: true)
                        } header: {
                            Text("Signing Secret")
                                .font(AppFont.footnote)
                        } footer: {
                            Text("Shown this once: the gateway won't show it again. The service that calls the webhook signs its requests with it.")
                                .font(AppFont.footnote)
                        }
                        Section(titled: "Address") {
                            AdminCodeText(text: created.url)
                            AdminCopyButton(title: "Copy Address", text: created.url)
                        }
                    }
                    .navigationTitle(created.name)
                    .toolbar {
                        ToolbarItem(placement: .confirmationAction) {
                            Button("Done") { model.dismissCreatedWebhookSecret() }
                        }
                    }
                } else {
                    Form {
                        Section {
                            TextField("Name", text: $model.settings.webhooks.createDraft.name, prompt: Text("github-push"))
                                .adminPlainEntry()
                            TextField("Description", text: $model.settings.webhooks.createDraft.description, prompt: Text("Optional"))
                        }
                        Section {
                            TextField("Events", text: $model.settings.webhooks.createDraft.eventsText, prompt: Text("Any; or push, pull_request"))
                                .adminPlainEntry()
                            TextField("Deliver to", text: $model.settings.webhooks.createDraft.deliver, prompt: Text("log"))
                                .adminPlainEntry()
                            Toggle("Deliver without the agent", isOn: $model.settings.webhooks.createDraft.deliverOnly)
                        } footer: {
                            Text("Events are comma-separated. “log” keeps the result in the gateway's log; a platform name sends it there.")
                                .font(AppFont.footnote)
                        }
                        Section(titled: "Prompt") {
                            TextField("Prompt", text: $model.settings.webhooks.createDraft.prompt, prompt: Text("What the agent does with the payload"), axis: .vertical)
                                .lineLimit(3...8)
                            TextField("Skills", text: $model.settings.webhooks.createDraft.skillsText, prompt: Text("Optional, comma-separated"))
                                .adminPlainEntry()
                        }
                        if let problem = webhooks.createDraft.validationError {
                            Section {
                                Text(problem).foregroundStyle(.orange)
                            }
                        } else if let error = webhooks.error {
                            Section {
                                Text(error).foregroundStyle(.red)
                            }
                        }
                    }
                    .scrollDismissesKeyboard(.interactively)
                    .navigationTitle("New Webhook")
                    .toolbar {
                        ToolbarItem(placement: .cancellationAction) {
                            Button("Cancel") { model.settings.webhooks.showCreateSheet = false }
                                .disabled(webhooks.busy)
                        }
                        ToolbarItem(placement: .confirmationAction) {
                            Button("Create") { Task { await model.createWebhook() } }
                                .disabled(webhooks.createDraft.validationError != nil || webhooks.busy)
                        }
                    }
                }
            }
            .navigationBarTitleDisplayMode(.inline)
        }
        .modifier(AdminPrivacyCovered())
        .interactiveDismissDisabled(webhooks.busy || webhooks.createdSecret != nil)
    }
}
