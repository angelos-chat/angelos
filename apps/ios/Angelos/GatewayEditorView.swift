import HermesCore
import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

/// Add or edit a gateway, on three tabs as on Android: P2P (pair with an invite code from the
/// server, over HyperDHT, see `P2pGatewayForm.swift`), Direct (an address), or SSH (a host the
/// gateway runs on, through the core's own SSH client, with a key kept in the Keychain). A new
/// gateway opens on P2P, an existing one on its own tab; a paired P2P gateway stays P2P.
struct GatewayEditorView: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.modalWindowId) private var modalWindowId
    let existing: GatewayConfig?
    /// One-shot opaque token referencing a validated external `hermes-p2p://pair` link in memory.
    let linkToken: UUID?
    let defaultMakeActive: Bool
    /// Exact modal target presented by `AppModalSheetPresenter` so transient disappearance under a
    /// nested sheet or system picker is distinguished from real dismissal.
    let modalTarget: GatewayEditorTarget
    let presentedOnCover: Bool

    @State private var identity: GatewayFormIdentityState
    @State private var initializedOperator = false
    @State private var mode: GatewayConfig.ConnectionMode
    /// Single-generation input coordinator for the new-gateway P2P tab (D3 / D7 / D12).
    @State private var formState: P2pPairingFormState
    @State private var consumedLinkToken = false
    @State private var showingQrPhotoPicker = false
    @State private var selectedQrPhoto: PhotosPickerItem?
    /// Reference holder for teardown-sensitive tasks, uncommitted SSH keys, and `saved` flag so
    /// synchronous model-driven teardown always sees live state and runs idempotently.
    @State private var teardownBox = GatewayEditorTeardownBox()
    @State private var hasRegisteredEditor = false
    @State private var address: String
    @State private var secureOverride: Bool?
    @State private var pathOverride: String?
    @State private var advancedExpanded: Bool
    @State private var sshHost: String
    @State private var sshUser: String
    @State private var sshPort: String
    @State private var sshRemotePort: String
    @State private var sshKeyId: String?
    /// Known only for a key made or imported here: the core does not hand back a stored key.
    @State private var publicKey: String?
    @State private var credential: GatewayConfig.CredentialKind
    @State private var directCredential: GatewayConfig.CredentialKind
    @State private var token = ""
    @State private var username: String
    @State private var password = ""
    @State private var signingInAgain = false
    @State private var authBusy = false
    @State private var focus: Bool
    @State private var error: String?
    @State private var probe = Probe.idle
    @State private var importingKey = false
    @State private var keyBusy = false
    /// Encrypted private key bytes waiting on their unlock passphrase during import.
    @State private var pendingImportKeyData: Data?
    @State private var importPassphrase = ""
    @State private var importPassphraseError: String?
    /// A new gateway's id, fixed for the life of the form.
    @State private var newId = UUID().uuidString.lowercased()
    /// Per-editor ownership token for P2P invite redemption so independent gateway editors in
    /// multiple windows never share, clear, or dismiss on another editor's completion.
    @State private var editorId = UUID()

    private enum Probe: Equatable {
        case idle, running
        case reachable(Duration)
        case failed(String)
    }

    init(
        existing: GatewayConfig?,
        linkToken: UUID? = nil,
        defaultMakeActive: Bool = false,
        modalTarget: GatewayEditorTarget? = nil,
        presentedOnCover: Bool = false
    ) {
        self.existing = existing
        self.linkToken = linkToken
        self.defaultMakeActive = defaultMakeActive
        self.modalTarget = modalTarget
            ?? linkToken.map(GatewayEditorTarget.newFromLink)
            ?? existing.map { .edit(gatewayId: $0.id) }
            ?? .new
        self.presentedOnCover = presentedOnCover
        let initialMode = existing?.connectionMode ?? .p2p
        _identity = State(initialValue: GatewayFormIdentityState(existing: existing))
        _mode = State(initialValue: initialMode)
        _formState = State(initialValue: P2pPairingFormState(isP2pNewMode: initialMode == .p2p && existing?.isP2P != true))
        let endpoint = existing?.connectionMode == .remote ? existing?.endpoint ?? "" : ""
        let parsed = GatewayAddress.parseAddress(endpoint)
        let secureOverride: Bool?
        if let parsed, let secure = parsed.secure, secure != GatewayAddress.defaultSecure(parsed.hostPort) {
            secureOverride = secure
        } else {
            secureOverride = nil
        }
        let pathOverride: String? = parsed.flatMap { $0.path == GatewayAddress.defaultPath ? nil : $0.path }
        _address = State(initialValue: parsed?.hostPort ?? endpoint)
        _secureOverride = State(initialValue: secureOverride)
        _pathOverride = State(initialValue: pathOverride)
        _advancedExpanded = State(initialValue: secureOverride != nil || pathOverride != nil)
        _sshHost = State(initialValue: existing?.sshHost ?? "")
        _sshUser = State(initialValue: existing?.sshUser ?? "")
        _sshPort = State(initialValue: existing?.sshPort.map(String.init) ?? "")
        _sshRemotePort = State(initialValue: existing?.sshRemotePort.map(String.init) ?? "")
        _sshKeyId = State(initialValue: existing?.sshKeyId)
        _credential = State(initialValue: GatewayConfig.CredentialKind.initial(for: existing, mode: initialMode))
        _directCredential = State(initialValue: GatewayConfig.CredentialKind.initial(for: existing, mode: .remote))
        _username = State(initialValue: existing?.authUsername ?? "")
        // Non-link new gateways keep the existing default of OFF (Claude 7).
        _focus = State(initialValue: existing?.isActive ?? (linkToken != nil ? defaultMakeActive : false))
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Picker("Connection", selection: $mode) {
                        Text("P2P").tag(GatewayConfig.ConnectionMode.p2p)
                        Text("Direct").tag(GatewayConfig.ConnectionMode.remote)
                        Text("SSH").tag(GatewayConfig.ConnectionMode.ssh)
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .disabled(pairing || pairedPending || editsP2pGateway || authBusy)
                } footer: {
                    Text(modeSummary)
                        .font(AppFont.footnote)
                }

                if !pairedPending {
                    identitySection
                }

                switch mode {
                case .p2p:
                    if let existing, existing.isP2P {
                        P2pIdentitySection(gateway: existing)
                        P2pDiagnosticsSection(gateway: existing)
                    } else {
                        P2pInviteSections(
                            invite: inviteInput,
                            check: formState.inviteCheck,
                            decodingPhoto: formState.decodingPhoto,
                            photoError: formState.photoError,
                            failureDismissed: formState.redeemFailureDismissed,
                            besides: existing?.name,
                            owner: editorId,
                            onScanQR: {
                                cancelQrPhotoDecodeTask()
                                _ = formState.beginCameraScan(isPairing: pairing, isPairedPending: pairedPending)
                            },
                            onChoosePhoto: {
                                guard !pairing, !pairedPending, !formState.decodingPhoto, !formState.hasConfirmedCandidate else {
                                    return
                                }
                                showingQrPhotoPicker = true
                            },
                            onPasteInvite: { text in
                                cancelQrPhotoDecodeTask()
                                formState.userEditedInviteText(text)
                                syncPairNameFromPreview()
                                syncConfirmingInvite()
                            },
                            onClearLoadedInvite: {
                                clearLoadedPairing()
                            }
                        )
                    }
                case .remote:
                    addressSection
                    advancedSection
                case .ssh:
                    sshSection
                    keySection
                }

                if mode != .p2p {
                    credentialSection
                }

                if !pairedPending {
                    optionsSection
                }

                switch mode {
                case .remote:
                    testSection
                case .ssh:
                    Section {} footer: {
                        Text("Saving connects: it checks the SSH host key and the key's passphrase, then the gateway behind the tunnel.")
                            .font(AppFont.footnote)
                    }
                case .p2p:
                    if editsP2pGateway { testSection }
                }

                if let error = directAddressError ?? sshPortError ?? error {
                    Section {
                        Text(error).foregroundStyle(.red)
                    }
                }
            }
            .scrollDismissesKeyboard(.interactively)
            .navigationTitle(existing == nil ? "Add Gateway" : "Edit Gateway")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    if !pairedPending {
                        Button("Cancel") { password = ""; dismiss() }.disabled(pairing || authBusy)
                    }
                }
                ToolbarItem(placement: .confirmationAction) {
                    if !pairsNewGateway {
                        if !showsPasswordFields {
                            Button(existing == nil ? "Add" : "Save") { save() }.disabled(!canSave || authBusy)
                        }
                    } else if pairedPending {
                        Button("Done") { dismiss() }
                    } else {
                        Button("Pair") { pair() }.disabled(!canPair)
                    }
                }
            }
            .fileImporter(isPresented: $importingKey, allowedContentTypes: [.item]) { result in
                importKey(result)
            }
            .photosPicker(isPresented: $showingQrPhotoPicker, selection: $selectedQrPhoto, matching: .images)
            .sheet(item: auxSheetBinding) { sheet in
                switch sheet {
                case .scanner(let generation):
                    QrScannerSheet { parsed in
                        if formState.applyCameraResult(
                            parsed,
                            generation: generation,
                            isPairing: pairing,
                            isPairedPending: pairedPending
                        ) {
                            syncPairNameFromPreview()
                            syncConfirmingInvite()
                        }
                    }
                    .modifier(ModelNoticeAndErrorOverlay(enabled: true))
                case .chooseCandidate(_, let generation, let candidates):
                    NavigationStack {
                        QrCandidatePickerList(
                            candidates: candidates,
                            onPick: { parsed in
                                if formState.applyCandidatePick(
                                    parsed,
                                    generation: generation,
                                    isPairing: pairing,
                                    isPairedPending: pairedPending
                                ) {
                                    syncPairNameFromPreview()
                                    syncConfirmingInvite()
                                }
                            },
                            onRetry: nil
                        )
                        .navigationTitle("Choose QR Code")
                        .navigationBarTitleDisplayMode(.inline)
                        .toolbar {
                            ToolbarItem(placement: .cancellationAction) {
                                Button("Cancel") { formState.dismissAuxSheet() }
                            }
                        }
                    }
                    .modifier(AdminPrivacyCovered())
                    .modifier(ModelNoticeAndErrorOverlay(enabled: true))
                }
            }
            .onChange(of: selectedQrPhoto) { _, item in
                guard let item else { return }
                selectedQrPhoto = nil
                decodePickedQrPhoto(item)
            }
            .onChange(of: draft) { resetProbe() }
            .onChange(of: username) { resetProbe() }
            .onChange(of: password) { resetProbe() }
            .onChange(of: credential) { _, next in
                if next != .password { password = ""; signingInAgain = false } else { token = "" }
            }
            .onChange(of: mode) { previous, next in
                cancelQrPhotoDecodeTask()
                formState.setP2pNewMode(next == .p2p && !editsP2pGateway)
                if existing == nil {
                    identity.syncForModeSwitch(
                        mode: next,
                        directAddress: address,
                        sshHost: sshHost,
                        p2pNameHint: formState.inviteCheck.preview?.nameHint
                    )
                }
                if previous == .remote { directCredential = credential }
                if next != .ssh { clearPendingKeyImport() }
                if next != .remote { password = ""; signingInAgain = false }
                if next == .ssh && credential == .password { credential = .sessionToken }
                else if next == .remote { credential = directCredential }
                syncConfirmingInvite()
            }
            .onChange(of: isExistingPaused) { _, _ in
                if let id = existing?.id {
                    focus = model.gateway(id)?.isActive ?? false
                }
            }
        }
        .modifier(ModelNoticeAndErrorOverlay(enabled: formState.auxSheet == nil))
        // A pairing or sign-in under way finishes cleanly without swipe-dismissing underneath it.
        .interactiveDismissDisabled(pairing || authBusy)
        .onAppear {
            guard !teardownBox.didTeardown else { return }
            // Mark this sheet mounted before consuming any deep-link token: SwiftUI invokes child
            // `.onAppear` before outer modifier `.onAppear` (`AppModalSheetPresenter`), so marking
            // mounted here ensures any later `syncModalQueue()` or expiry tick respects the
            // `dismissing` fence while this sheet is visibly presented.
            model.modalDidAppear(.gatewayEditor(modalTarget), window: modalWindowId)
            formState.markAppeared()
            if existing == nil && !initializedOperator {
                initializedOperator = true
                if identity.operatorName.isEmpty {
                    identity.operatorName = model.defaultOperatorNameForNewGateway()
                }
            }
            if !hasRegisteredEditor {
                hasRegisteredEditor = true
                model.registerP2pRedeemOwner(editorId)
                model.registerModalTeardown(
                    window: modalWindowId,
                    modalId: AppModal.gatewayEditor(modalTarget).id,
                    token: editorId
                ) {
                    performEditorTeardown()
                }
            }
            if let linkToken, !consumedLinkToken {
                consumedLinkToken = true
                if let parsed = model.consumePendingP2pLink(linkToken) {
                    if formState.applyExternalLink(parsed, isPairing: pairing, isPairedPending: pairedPending) {
                        if parsed.showsExternalLinkBanner {
                            focus = model.defaultMakeActiveForNewP2pGateway(source: .externalLink)
                        }
                        syncPairNameFromPreview()
                    }
                } else {
                    formState.setLinkExpiredError(P2pPairingCopy.linkExpiredError)
                }
            }
            syncConfirmingInvite()
        }
        .onDisappear {
            let isPresented = model.isGatewayEditorPresented(
                modalTarget,
                inWindow: modalWindowId,
                onCover: presentedOnCover
            )
            // Keep nested `auxSheet` (QrScannerSheet / QrCandidatePickerList) and system child
            // pickers (`PhotosPicker` / `fileImporter`) alive across transient disappearance
            // (e.g., iPhone landscape full-screen sheet adaptation), while still cleaning up on
            // every real dismissal (Codex 2 / Agy 1 / Claude 1).
            guard !formState.isTransientDisappearance(
                showingSystemPicker: showingQrPhotoPicker || importingKey,
                isEditorStillPresentedInModel: isPresented
            ) else {
                return
            }
            performEditorTeardown()
        }
        .onChange(
            of: model.isGatewayEditorPresented(
                modalTarget,
                inWindow: modalWindowId,
                onCover: presentedOnCover
            )
        ) { _, isPresented in
            if !isPresented {
                performEditorTeardown()
            }
        }
        .onChange(of: model.p2pRedeemState) { _, _ in
            if let gateway = model.consumePairedP2pRedeem(forOwner: editorId) {
                model.lastNotice = "Paired with “\(gateway.name)”."
                dismiss()
                return
            }
            syncConfirmingInvite()
        }
        // An invite code/candidate, pasted token, typed password, or unlock passphrase is a secret: the app switcher holds none.
        .overlay {
            if ((mode == .p2p && (!formState.inviteText.isEmpty || formState.inviteCheck.parsed != nil)) || !token.isEmpty || !password.isEmpty || !importPassphrase.isEmpty) && scenePhase != .active {
                AdminPrivacyCover()
            }
        }
    }

    // MARK: Sections

    private var modeSummary: String {
        switch mode {
        case .p2p:
            editsP2pGateway
                ? "Paired with this server over HyperDHT. A paired gateway stays P2P; to reach the server another way, add a gateway."
                : "Pair with an invite code from the server. No VPN, Tailscale or open port needed."
        case .remote: "Connect to the gateway's address on your network or the internet."
        case .ssh: "Reach the gateway through an SSH host it runs on."
        }
    }

    private var identitySection: some View {
        Section {
            LabeledContent("Server name") {
                TextField("Server name", text: serverNameInput, prompt: Text("e.g. Home Mac"))
                    .multilineTextAlignment(.trailing)
            }
            LabeledContent("Operator name") {
                TextField("Operator name", text: $identity.operatorName, prompt: Text("Your name"))
                    .multilineTextAlignment(.trailing)
            }
        } footer: {
            Group {
                VStack(alignment: .leading, spacing: 4) {
                    if let hint = identity.validationHint {
                        Text(hint)
                            .foregroundStyle(.orange)
                    }
                    if pairsNewGateway && formState.inviteCheck.preview != nil {
                        Text("Local name in Angelos (the server's name hint is unverified). Your turns carry your operator name on the gateway.")
                    } else {
                        Text("Both names are required. Your turns carry your operator name on the gateway; prompt text is sent as you wrote it.")
                    }
                }
            }
            .font(AppFont.footnote)
        }
        .disabled(pairing || authBusy)
    }

    private var optionsSection: some View {
        Section {
            if !isExistingPaused {
                Toggle("Focus this gateway", isOn: $focus)
            }
            if let existing {
                Toggle("Pause connection", isOn: pauseBinding(for: existing))
            }
        } footer: {
            Group {
                if existing != nil {
                    Text("Pausing disconnects this gateway without deleting it or its cached chats.")
                }
            }
            .font(AppFont.footnote)
        }
        .disabled(pairing || authBusy)
    }

    private var addressSection: some View {
        Section {
            TextField("Address", text: addressInput, prompt: Text("home.example.com"))
                .keyboardType(.URL)
                .plainEntry()
            if let parsed = parsedAddress,
               GatewayAddress.isInsecureHost(secure: isSecure(parsed), hostPort: parsed.hostPort, isPassword: credential == .password) {
                Label(
                    credential == .password
                        ? "Unencrypted connection (http://) — your password will be sent without encryption."
                        : "Unencrypted connection (ws://) to a public address — your token will be sent without encryption.",
                    systemImage: "exclamationmark.triangle.fill"
                )
                .font(AppFont.footnote)
                .foregroundStyle(.orange)
            }
        } header: {
            Text("Address")
                .font(AppFont.footnote)
        } footer: {
            Text("Host or host:port. You can paste a full URL too.")
                .font(AppFont.footnote)
        }
        .disabled(authBusy)
    }

    private var advancedSection: some View {
        Section {
            DisclosureGroup("Advanced", isExpanded: $advancedExpanded) {
                Toggle("Secure connection (wss)", isOn: secureInput)
                LabeledContent("API path") {
                    TextField("API path", text: apiPathInput, prompt: Text(GatewayAddress.defaultPath))
                        .keyboardType(.URL)
                        .plainEntry()
                        .multilineTextAlignment(.trailing)
                }
                if let directEndpoint {
                    Text("Connects to \(Text(verbatim: directEndpoint).font(AppFont.mono(.footnote)))")
                        .font(AppFont.footnote)
                        .foregroundStyle(.secondary)
                }
            }
        } footer: {
            Group {
                if advancedExpanded {
                    Text("On for internet hosts. Turn off for a gateway on your own network that has no certificate.")
                }
            }
            .font(AppFont.footnote)
        }
        .disabled(authBusy)
    }

    private var sshSection: some View {
        Section {
            TextField("Host", text: sshHostInput, prompt: Text("Host name or IP address"))
                .keyboardType(.URL)
                .plainEntry()
            TextField("User", text: $sshUser, prompt: Text("User"))
                .plainEntry()
            LabeledContent("Port") {
                TextField("Port", text: $sshPort, prompt: Text("22"))
                    .keyboardType(.numberPad)
                    .multilineTextAlignment(.trailing)
            }
            LabeledContent("Gateway port") {
                TextField("Gateway port", text: $sshRemotePort, prompt: Text("8642"))
                    .keyboardType(.numberPad)
                    .multilineTextAlignment(.trailing)
            }
        } header: {
            Text("SSH")
                .font(AppFont.footnote)
        } footer: {
            Text("The gateway port is the one the gateway listens on, on the host's own loopback.")
                .font(AppFont.footnote)
        }
    }

    private var keySection: some View {
        Section {
            if sshKeyId != nil {
                if let publicKey {
                    // One line, cut in the middle: wrapped, it gains hyphens that are not in the key.
                    Text(verbatim: publicKey)
                        .font(AppFont.mono(.caption))
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Button("Copy Public Key", systemImage: "doc.on.doc") {
                        UIPasteboard.general.string = publicKey
                    }
                    ShareLink("Share Public Key", item: publicKey)
                } else {
                    Label("Key saved on this device", systemImage: "key")
                }
                Button("Use a Different Key", role: .destructive) {
                    if let current = sshKeyId, teardownBox.uncommittedSshKeyIds.remove(current) != nil {
                        try? model.deleteSshKey(keyId: current)
                    }
                    sshKeyId = nil
                    publicKey = nil
                }
            } else if pendingImportKeyData != nil {
                // Inline passphrase prompt avoids racing a `.sheet` presentation against `.fileImporter` dismissal.
                Text("This private key is encrypted. Enter its passphrase to verify and import it. The passphrase is not stored here.")
                    .font(AppFont.callout)
                    .foregroundStyle(.secondary)
                SecureField("Passphrase", text: $importPassphrase)
                    .plainEntry()
                    .privacySensitive()
                    .submitLabel(.done)
                    .disabled(keyBusy)
                    .onSubmit { submitImportPassphrase() }
                if let importPassphraseError {
                    Text(importPassphraseError)
                        .font(AppFont.footnote)
                        .foregroundStyle(.red)
                }
                if keyBusy {
                    ProgressView("Unlocking SSH key…")
                } else {
                    Button("Unlock & Import Key", systemImage: "lock.open") { submitImportPassphrase() }
                        .disabled(importPassphrase.isEmpty)
                    Button("Cancel Key Import", role: .cancel) { clearPendingKeyImport() }
                }
            } else {
                Button("Generate Key", systemImage: "key") { generateKey() }
                    .disabled(keyBusy)
                Button("Import Key…", systemImage: "square.and.arrow.down") { importingKey = true }
                    .disabled(keyBusy)
            }
        } header: {
            Text("Private key")
                .font(AppFont.footnote)
        } footer: {
            Group {
                if sshKeyId == nil {
                    Text("An SSH gateway needs a key: make a new Ed25519 key, or import an OpenSSH or PEM private key. It stays in this device's Keychain.")
                } else if publicKey != nil {
                    Text("Add this public key to ~/.ssh/authorized_keys on the host.")
                }
            }
            .font(AppFont.footnote)
        }
    }

    private var credentialSection: some View {
        Section {
            Picker("Kind", selection: $credential) {
                ForEach(mode == .ssh ? GatewayConfig.CredentialKind.sshCases : GatewayConfig.CredentialKind.allCases, id: \.self) { kind in
                    Text(kind.label).tag(kind)
                }
            }
            if isPasswordMode {
                if usesSavedPasswordSession || usesUnreadablePasswordSession {
                    if usesUnreadablePasswordSession {
                        Label("Saved sign-in can't be read right now.", systemImage: "exclamationmark.triangle")
                            .foregroundStyle(.orange)
                    } else {
                        Label(liveExisting?.authUsername?.trimmed.nilIfEmpty.map { "Signed in as \($0)" } ?? "Signed in", systemImage: "person.crop.circle.badge.checkmark")
                            .foregroundStyle(.secondary)
                    }
                    Button("Sign in again") {
                        username = liveExisting?.authUsername ?? username
                        password = ""; error = nil; signingInAgain = true
                    }
                    if usesSavedPasswordSession {
                        Button(role: .destructive) { signOut() } label: {
                            HStack { Text("Sign out"); if authBusy { Spacer(); ProgressView().controlSize(.small) } }
                        }
                    }
                } else {
                    TextField("Username", text: $username).plainEntry().textContentType(.username)
                    SecureField("Password", text: $password)
                        .plainEntry().textContentType(.password).privacySensitive()
                        .submitLabel(.go).onSubmit { if canSignIn { signIn() } }
                    Button { signIn() } label: {
                        HStack(spacing: 8) {
                            if authBusy { ProgressView().controlSize(.small) }
                            Text(existing == nil ? "Sign in & Add" : "Sign in & Save")
                        }.frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.monoProminent).disabled(!canSignIn)
                    if (isSignedInPassword || isUnreadablePassword) && signingInAgain && !passwordTargetChanged {
                        Button("Keep Current Sign-in") { signingInAgain = false; password = ""; error = nil }
                    }
                }
            } else {
                SecureField(credential == .ticket ? "Gateway ticket" : "Session token", text: $token, prompt: Text(tokenPrompt))
                    .plainEntry()
                if liveExisting?.credential != .password && liveExisting?.hasAuthToken == true {
                    Button("Clear Saved Token", role: .destructive) { clearToken() }
                }
            }
        } header: {
            Text("Credential").font(AppFont.footnote)
        } footer: {
            VStack(alignment: .leading, spacing: 4) {
                if let reason = liveExisting?.tokenUnreadableReason, !isPasswordMode { Text(reason).foregroundStyle(.red) }
                if mode == .ssh {
                    Text("Over SSH this is often not needed: a gateway running on the host gives out one-use tickets.")
                } else {
                    Text(credentialFooterCopy)
                    if usesSavedPasswordSession { Text("Sign out removes your session on this device only.") }
                }
            }.font(AppFont.footnote)
        }
        .disabled(authBusy)
    }

    private var credentialFooterCopy: LocalizedStringKey {
        switch credential {
        case .password: "The username and password set with `hermes webapp password`. Your password isn't stored on this device."
        case .sessionToken: "The gateway's `HERMES_DASHBOARD_SESSION_TOKEN`, not your webapp password. Leave empty if the gateway needs none."
        case .ticket: "A one-use ticket from the gateway host. Rarely needed."
        }
    }

    private var testSection: some View {
        Section {
            Button {
                test()
            } label: {
                HStack {
                    Text("Test Connection")
                    Spacer()
                    if probe == .running { ProgressView() }
                }
            }
            .disabled(!canTest)
            switch probe {
            case .idle, .running:
                EmptyView()
            case .reachable(let time):
                Label("Reachable · \(time.formatted(.units(allowed: [.milliseconds])))", systemImage: "checkmark.circle")
                    .foregroundStyle(.green)
            case .failed(let message):
                Label(message, systemImage: "xmark.circle")
                    .foregroundStyle(.red)
            }
        } footer: {
            Group {
                if isExistingPaused {
                    Text("Resume this gateway to test its connection.")
                } else if showsPasswordFields && !hasPasswordCredentials {
                    Text("Enter your username and password to test this connection.")
                }
            }
            .font(AppFont.footnote)
        }
    }

    private var tokenPrompt: String {
        if liveExisting?.credential != .password && liveExisting?.hasAuthToken == true { return "Saved (leave blank to keep)" }
        return credential == .ticket ? "Optional gateway ticket" : "Optional session token"
    }

    // MARK: Password sign-in

    private var liveExisting: GatewayConfig? { existing.flatMap { model.gateway($0.id) } ?? existing }
    private var isPasswordMode: Bool { mode == .remote && credential == .password }
    private var isSignedInPassword: Bool { liveExisting?.credential == .password && liveExisting?.hasAuthToken == true }
    private var isUnreadablePassword: Bool {
        liveExisting?.credential == .password && liveExisting?.hasAuthToken == false && liveExisting?.tokenUnreadableReason != nil
    }
    private var passwordTargetChanged: Bool {
        liveExisting.map { $0.credential != .password || !GatewayAddress.samePasswordTarget($0, draft) } ?? true
    }
    private var usesSavedPasswordSession: Bool { isPasswordMode && isSignedInPassword && !signingInAgain && !passwordTargetChanged }
    private var usesUnreadablePasswordSession: Bool { isPasswordMode && isUnreadablePassword && !signingInAgain && !passwordTargetChanged }
    private var showsPasswordFields: Bool { isPasswordMode && !usesSavedPasswordSession && !usesUnreadablePasswordSession }
    private var hasPasswordCredentials: Bool { !username.trimmed.isEmpty && !password.isEmpty }
    private var canSignIn: Bool { canSave && hasPasswordCredentials && !authBusy }
    private var canTest: Bool { canSave && probe != .running && !isExistingPaused && !authBusy && (!showsPasswordFields || hasPasswordCredentials) }

    // MARK: P2P

    /// The form edits a paired P2P gateway: its name, operator and focus only.
    private var editsP2pGateway: Bool { existing?.isP2P == true }

    /// The P2P tab pairs a new gateway (the form adds one, or edits a Direct or SSH gateway).
    private var pairsNewGateway: Bool { mode == .p2p && !editsP2pGateway }

    private var myRedeemState: HermesAppModel.P2pRedeemState {
        model.p2pRedeemState(forOwner: editorId)
    }

    private var pairing: Bool { myRedeemState.isPairing }

    private var editorAlive: Bool { formState.isAlive && !teardownBox.didTeardown }

    /// The pairing went out but its answer was lost: the gateway is saved, pending.
    private var pairedPending: Bool {
        guard pairsNewGateway, case .pending = myRedeemState else { return false }
        return true
    }

    private var canPair: Bool {
        identity.isValid && formState.canPair(isAnyPairingInProgress: model.p2pRedeemState.isPairing)
    }

    private var isExistingPaused: Bool {
        existing.map { model.isGatewayPaused($0.id) } == true
    }

    private func pauseBinding(for gateway: GatewayConfig) -> Binding<Bool> {
        Binding(
            get: { model.isGatewayPaused(gateway.id) },
            set: { next in
                error = nil
                if next {
                    teardownBox.invalidateProbe()
                    probe = .idle
                }
                do {
                    let updated = try model.setGatewayPaused(id: gateway.id, paused: next)
                    focus = updated.isActive
                } catch {
                    self.error = error.hermesMessage
                }
            }
        )
    }

    private var inviteInput: Binding<String> {
        Binding(
            get: { formState.inviteText },
            set: { next in
                cancelQrPhotoDecodeTask()
                formState.userEditedInviteText(next)
                syncPairNameFromPreview()
                syncConfirmingInvite()
            }
        )
    }

    private var auxSheetBinding: Binding<P2pPairingFormState.AuxSheet?> {
        Binding(
            get: { formState.auxSheet },
            set: { next in
                if next == nil {
                    formState.dismissAuxSheet()
                }
            }
        )
    }

    private var serverNameInput: Binding<String> {
        Binding(
            get: { identity.serverName },
            set: { identity.userEditedServerName($0) }
        )
    }

    // MARK: Direct address

    private var parsedAddress: GatewayAddress? { GatewayAddress.parseAddress(address) }

    private var addressInput: Binding<String> {
        Binding(get: { address }, set: { input in
            // A complete URL or a host with a path supplies its own API path.
            if input != address, let parsed = GatewayAddress.parseAddress(input), input.trimmed != parsed.hostPort {
                pathOverride = nil
            }
            address = input
            if existing == nil && mode == .remote {
                identity.applyPrefill(GatewayAddress.suggestedHost(input))
            }
        })
    }

    private var sshHostInput: Binding<String> {
        Binding(get: { sshHost }, set: { input in
            sshHost = input
            if existing == nil && mode == .ssh {
                identity.applyPrefill(input)
            }
        })
    }

    private var secureInput: Binding<Bool> {
        Binding(get: { isSecure(parsedAddress) }, set: { secureOverride = $0 })
    }

    private var apiPathInput: Binding<String> {
        Binding(get: { pathOverride ?? parsedAddress?.path ?? GatewayAddress.defaultPath }, set: { pathOverride = $0 })
    }

    private func isSecure(_ parsed: GatewayAddress?) -> Bool {
        secureOverride ?? parsed?.secure ?? GatewayAddress.defaultSecure(parsed?.hostPort ?? "")
    }

    private var directEndpoint: String? {
        guard let parsed = parsedAddress, !parsed.hostPort.isEmpty else { return nil }
        return GatewayAddress.compose(
            secure: isSecure(parsed), hostPort: parsed.hostPort,
            path: pathOverride.map(GatewayAddress.normalizedPath) ?? parsed.path
        )
    }

    private var directAddressError: String? {
        guard mode == .remote, parsedAddress == nil else { return nil }
        return HermesError.InvalidConfig(
            message: "Enter a host or a ws, wss, http, or https URL without a username or password."
        ).message
    }

    private var sshPortError: String? {
        guard mode == .ssh else { return nil }
        let portText = sshPort.trimmed
        if !portText.isEmpty {
            guard let port = UInt16(portText), port > 0 else {
                return "SSH port must be between 1 and 65535."
            }
        }
        let remotePortText = sshRemotePort.trimmed
        if !remotePortText.isEmpty {
            guard let port = UInt16(remotePortText), port > 0 else {
                return "Gateway port must be between 1 and 65535."
            }
        }
        return nil
    }

    // MARK: Actions

    private var canSave: Bool {
        let validIdentity = identity.isValid
        switch mode {
        case .remote: return validIdentity && directEndpoint != nil
        case .ssh: return validIdentity && !sshHost.trimmed.isEmpty && sshKeyId != nil && sshPortError == nil
        case .p2p: return validIdentity && editsP2pGateway
        }
    }

    /// The gateway as the form now stands. An SSH gateway's address is left blank for the core
    /// to fill in from the gateway port. A P2P gateway's connection comes from its pairing.
    private var draft: GatewayConfig {
        var config = liveExisting ?? GatewayConfig(
            id: newId, name: "", endpoint: "", authToken: nil, operatorName: "",
            isActive: false, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: "session_token"
        )
        config.name = identity.trimmedServerName
        config.operatorName = identity.trimmedOperatorName
        config.isActive = focus
        guard mode != .p2p else { return config }
        config.connectionMode = mode
        config.endpoint = mode == .remote ? directEndpoint ?? "" : ""
        config.sshHost = mode == .ssh ? sshHost.trimmed.nilIfEmpty : nil
        config.sshUser = mode == .ssh ? sshUser.trimmed.nilIfEmpty : nil
        config.sshPort = mode == .ssh ? UInt16(sshPort.trimmed) : nil
        config.sshRemotePort = mode == .ssh ? UInt16(sshRemotePort.trimmed) : nil
        config.sshKeyId = mode == .ssh ? sshKeyId : nil
        config.credential = credential
        config.authToken = credential == .password ? nil : token.trimmed.nilIfEmpty
        return config
    }

    private func save() {
        error = nil
        do {
            if existing == nil {
                try model.addGateway(draft)
            } else {
                try model.updateGateway(draft)
            }
            let keptKeyId = mode == .ssh ? sshKeyId : nil
            teardownBox.markSaved(keepingSshKeyId: keptKeyId) { keyId in
                try? model.deleteSshKey(keyId: keyId)
            }
            dismiss()
        } catch {
            self.error = error.hermesMessage
        }
    }

    /// Redeem the validated opaque secret in the model (never calling `reveal()`); the form
    /// follows `p2pRedeemState` and closes once paired.
    private func pair() {
        guard canPair, let secret = formState.inviteCheck.secret else { return }
        error = nil
        cancelQrPhotoDecodeTask()
        formState.beginPairing()
        model.startP2pRedeem(
            secret: secret,
            gatewayName: identity.trimmedServerName,
            operatorName: identity.trimmedOperatorName,
            makeActive: focus,
            owner: editorId
        )
    }

    private func syncPairNameFromPreview() {
        identity.applyPrefill(formState.inviteCheck.preview?.nameHint)
    }

    private func clearLoadedPairing() {
        cancelQrPhotoDecodeTask()
        formState.clearLoadedPairing()
        if let linkToken {
            model.clearConsumedP2pLinkInvite(linkToken)
        }
        identity.applyPrefill(nil)
        syncConfirmingInvite()
    }

    private func cancelQrPhotoDecodeTask() {
        teardownBox.cancelQrPhotoDecode()
    }

    private func performEditorTeardown() {
        model.unregisterModalTeardown(
            window: modalWindowId,
            modalId: AppModal.gatewayEditor(modalTarget).id,
            token: editorId
        )
        teardownBox.teardown(
            onDismissForm: {
                formState.markDismissed()
                clearPendingKeyImport()
                password = ""
                token = ""
            },
            deleteSshKey: { keyId in
                try? model.deleteSshKey(keyId: keyId)
            },
            unregisterOwner: {
                model.unregisterP2pRedeemOwner(editorId)
            }
        )
    }

    private func syncConfirmingInvite() {
        let inviteId = (pairsNewGateway && !pairedPending) ? formState.inviteCheck.preview?.inviteId : nil
        model.setP2pConfirmingInvite(inviteId, forOwner: editorId, inWindow: modalWindowId)
    }

    private func decodePickedQrPhoto(_ item: PhotosPickerItem) {
        cancelQrPhotoDecodeTask()
        guard let generation = formState.beginPhotoImport(isPairing: pairing, isPairedPending: pairedPending) else {
            return
        }
        teardownBox.qrPhotoDecodeTask = Task {
            let outcome = await QrPhotoPickerLoader.loadAndDecode(item)
            guard !Task.isCancelled, !teardownBox.didTeardown else { return }
            let applied = formState.applyPhotoOutcome(
                outcome,
                generation: generation,
                isPairing: pairing,
                isPairedPending: pairedPending
            )
            if formState.activePhotoGeneration == nil {
                teardownBox.qrPhotoDecodeTask = nil
            }
            if applied {
                syncPairNameFromPreview()
                syncConfirmingInvite()
            }
        }
    }

    private func resetProbe() {
        teardownBox.invalidateProbe()
        probe = .idle
    }

    private func test() {
        teardownBox.invalidateProbe()
        let gen = teardownBox.probeGeneration
        probe = .running
        let config = draft
        let creds: (username: String, password: String)? = showsPasswordFields ? (username.trimmed, password) : nil
        Task {
            do {
                let elapsed = try await model.testGateway(config, passwordCredentials: creds)
                guard teardownBox.probeGeneration == gen, editorAlive else { return }
                probe = .reachable(elapsed)
            } catch {
                guard teardownBox.probeGeneration == gen, editorAlive else { return }
                probe = .failed(error.hermesMessage)
            }
        }
    }

    /// Runs a UniFFI password auth call without `Task.cancel()`, dropping late results by generation.
    private func runAuth(_ work: @escaping @MainActor () async throws -> Void, onSuccess: @escaping @MainActor () -> Void) {
        password = ""
        error = nil
        resetProbe()
        teardownBox.authGeneration &+= 1
        let gen = teardownBox.authGeneration
        authBusy = true
        Task {
            do {
                try await work()
                guard teardownBox.authGeneration == gen, editorAlive else { return }
                authBusy = false
                onSuccess()
            } catch {
                guard teardownBox.authGeneration == gen, editorAlive else { return }
                authBusy = false
                self.error = error.hermesMessage
            }
        }
    }

    private func signIn() {
        guard canSignIn else { return }
        let (config, enteredUsername, enteredPassword) = (draft, username.trimmed, password)
        runAuth({ _ = try await model.signInGateway(config, username: enteredUsername, password: enteredPassword) }) {
            teardownBox.markSaved(keepingSshKeyId: nil) { try? model.deleteSshKey(keyId: $0) }
            dismiss()
        }
    }

    private func signOut() {
        guard let id = liveExisting?.id, !authBusy else { return }
        runAuth({ try await model.signOutGateway(id: id) }) {
            username = liveExisting?.authUsername ?? username
            signingInAgain = false
        }
    }

    private func generateKey() {
        do {
            let key = try model.generateSshKey()
            teardownBox.uncommittedSshKeyIds.insert(key.keyId)
            sshKeyId = key.keyId
            publicKey = key.publicKey
            error = nil
        } catch {
            self.error = error.hermesMessage
        }
    }

    private func importKey(_ result: Result<URL, Error>) {
        teardownBox.cancelKeyImport()
        keyBusy = true
        teardownBox.keyImportTask = Task {
            defer {
                if !Task.isCancelled {
                    keyBusy = false
                    teardownBox.keyImportTask = nil
                }
            }
            do {
                let url = try result.get()
                let data = try await Task.detached(priority: .userInitiated) {
                    let scoped = url.startAccessingSecurityScopedResource()
                    defer { if scoped { url.stopAccessingSecurityScopedResource() } }
                    return try BoundedFileReader.read(url: url, maxBytes: BoundedFileReader.maxSshKeyBytes)
                }.value
                guard !Task.isCancelled, editorAlive, !teardownBox.saved else { return }
                do {
                    let key = try await model.importSshKey(data: data, passphrase: nil)
                    guard !Task.isCancelled, editorAlive, !teardownBox.saved else {
                        try? model.deleteSshKey(keyId: key.keyId)
                        return
                    }
                    teardownBox.uncommittedSshKeyIds.insert(key.keyId)
                    sshKeyId = key.keyId
                    publicKey = key.publicKey
                    error = nil
                } catch where HermesAppModel.sshKeyImportNeedsPassphrase(error) {
                    guard !Task.isCancelled, editorAlive, !teardownBox.saved else { return }
                    pendingImportKeyData = data
                    importPassphrase = ""
                    importPassphraseError = nil
                    self.error = nil
                }
            } catch {
                guard !Task.isCancelled, editorAlive else { return }
                self.error = error.hermesMessage
            }
        }
    }

    private func submitImportPassphrase() {
        guard let data = pendingImportKeyData, !importPassphrase.isEmpty, !keyBusy else { return }
        let passphrase = importPassphrase
        importPassphrase = ""
        importPassphraseError = nil
        teardownBox.cancelKeyImport()
        keyBusy = true
        teardownBox.keyImportTask = Task {
            defer {
                if !Task.isCancelled {
                    keyBusy = false
                    teardownBox.keyImportTask = nil
                }
            }
            do {
                let key = try await model.importSshKey(data: data, passphrase: passphrase)
                guard !Task.isCancelled, editorAlive, !teardownBox.saved, pendingImportKeyData != nil else {
                    try? model.deleteSshKey(keyId: key.keyId)
                    return
                }
                teardownBox.uncommittedSshKeyIds.insert(key.keyId)
                sshKeyId = key.keyId
                publicKey = key.publicKey
                error = nil
                clearPendingKeyImport()
            } catch where HermesAppModel.sshKeyImportNeedsPassphrase(error) {
                guard !Task.isCancelled, editorAlive else { return }
                importPassphraseError = error.hermesMessage
            } catch {
                guard !Task.isCancelled, editorAlive else { return }
                self.error = error.hermesMessage
                clearPendingKeyImport()
            }
        }
    }

    private func clearPendingKeyImport() {
        teardownBox.cancelKeyImport()
        keyBusy = false
        pendingImportKeyData = nil
        importPassphrase = ""
        importPassphraseError = nil
    }

    private func clearToken() {
        guard let existing else { return }
        do {
            try model.clearGatewayToken(id: existing.id)
            dismiss()
        } catch {
            self.error = error.hermesMessage
        }
    }
}

private extension View {
    /// For addresses, hosts and secrets: no capitals or corrections.
    func plainEntry() -> some View {
        textInputAutocapitalization(.never).autocorrectionDisabled()
    }
}

private extension String {
    var trimmed: String { trimmingCharacters(in: .whitespacesAndNewlines) }
}
