import Foundation
import HermesCore
import XCTest
@testable import Angelos

@MainActor
final class GatewayPasswordTests: XCTestCase {
    private final class MemorySecretStore: SecretStore, @unchecked Sendable {
        private let lock = NSLock()
        private var items: [String: Data] = [:]
        var unreadableSlots: Set<String> = []

        func read(name: String) throws -> Data? {
            try lock.withLock {
                if unreadableSlots.contains(name) {
                    throw SecretStoreError.Unreadable(message: "Keychain locked")
                }
                return items[name]
            }
        }

        func write(name: String, value: Data) throws {
            lock.withLock { items[name] = value }
        }

        func delete(name: String) throws {
            lock.withLock { items.removeValue(forKey: name) }
        }

        func seedSession(gatewayId: String, origin: String = "https://gw.example", prefix: String = "", username: String = "alice") {
            let json = #"{"v":1,"access_token":"at-test","refresh_token":"rt-test","expires_at":4102444800,"refresh_after":4102444500,"provider":"basic","username":"\#(username)","origin":"\#(origin)","path_prefix":"\#(prefix)"}"#
            lock.withLock { items["gateway-session/\(gatewayId)"] = Data(json.utf8) }
        }

        func removeSession(gatewayId: String) {
            lock.withLock { items.removeValue(forKey: "gateway-session/\(gatewayId)") }
        }

        func setUnreadable(gatewayId: String, unreadable: Bool) {
            lock.withLock {
                let slot = "gateway-session/\(gatewayId)"
                if unreadable { unreadableSlots.insert(slot) } else { unreadableSlots.remove(slot) }
            }
        }
    }

    private var configDir: URL!
    private var suite: String!
    private var defaults: UserDefaults!
    private var store: MemorySecretStore!
    private var manager: MultiGatewayManager!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent("gw-password-\(UUID().uuidString)")
        suite = "hermes-gw-password-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)!
        store = MemorySecretStore()
        manager = try MultiGatewayManager.withSecretStore(configDir: configDir.path, secretStore: store)
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: manager, client: fake, defaults: defaults)
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    private func gateway(
        _ id: String,
        endpoint: String = "wss://gw.example/api/ws",
        kind: GatewayConfig.CredentialKind = .password,
        mode: String = "remote",
        hasAuthToken: Bool = false,
        tokenUnreadableReason: String? = nil,
        authUsername: String? = "alice",
        pinnedCaPem: String? = nil
    ) -> GatewayConfig {
        GatewayConfig(
            id: id, name: id.uppercased(), endpoint: endpoint, authToken: nil, operatorName: "ops",
            isActive: false, mode: mode, sshHost: mode == "ssh" ? "box.example" : nil, sshUser: nil,
            sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: kind.rawValue,
            hasAuthToken: hasAuthToken, tokenUnreadableReason: tokenUnreadableReason,
            pinnedCaPem: pinnedCaPem, authUsername: authUsername
        )
    }

    // MARK: - Kind default & picker order (D9)

    func testCredentialKindDefaultsAndPickerOrder() async {
        XCTAssertEqual(GatewayConfig.CredentialKind.allCases, [.password, .sessionToken, .ticket])
        XCTAssertEqual(GatewayConfig.CredentialKind.sshCases, [.sessionToken, .ticket])

        // New gateways: Direct defaults to Password, SSH stays Session token.
        XCTAssertEqual(GatewayConfig.CredentialKind.initial(for: nil, mode: .remote), .password)
        XCTAssertEqual(GatewayConfig.CredentialKind.initial(for: nil, mode: .p2p), .password)
        XCTAssertEqual(GatewayConfig.CredentialKind.initial(for: nil, mode: .ssh), .sessionToken)

        // Existing gateways keep their kind; SSH coerces password to session token.
        XCTAssertEqual(GatewayConfig.CredentialKind.initial(for: gateway("g", kind: .sessionToken), mode: .remote), .sessionToken)
        XCTAssertEqual(GatewayConfig.CredentialKind.initial(for: gateway("g", kind: .ticket), mode: .remote), .ticket)
        XCTAssertEqual(GatewayConfig.CredentialKind.initial(for: gateway("g", kind: .password), mode: .remote), .password)
        XCTAssertEqual(GatewayConfig.CredentialKind.initial(for: gateway("g", kind: .password), mode: .ssh), .sessionToken)

        // Unknown raw kind still falls back to session token (core's registry default).
        var unknown = gateway("u", kind: .password)
        unknown.credentialKind = "future_kind"
        XCTAssertEqual(unknown.credential, .sessionToken)
    }

    // MARK: - Signed-out predicate including unreadable Keychain (D8)

    func testSignedOutPredicateDistinguishesSignedOutSignedInAndUnreadableKeychain() async throws {
        XCTAssertTrue(gateway("g1", kind: .password, hasAuthToken: false, tokenUnreadableReason: nil).isSignedOutPassword)
        XCTAssertFalse(gateway("g2", kind: .password, hasAuthToken: true, tokenUnreadableReason: nil).isSignedOutPassword)
        XCTAssertFalse(
            gateway("g3", kind: .password, hasAuthToken: false, tokenUnreadableReason: "Keychain locked").isSignedOutPassword,
            "an unreadable Keychain is unknown, never signed out"
        )
        XCTAssertFalse(gateway("g4", kind: .sessionToken, hasAuthToken: false, tokenUnreadableReason: nil).isSignedOutPassword)
        XCTAssertFalse(gateway("g5", kind: .ticket, hasAuthToken: false, tokenUnreadableReason: nil).isSignedOutPassword)

        // Verify through the real Rust MultiGatewayManager + SecretStore.
        try manager.addGateway(config: gateway("pw", kind: .password))
        model.reloadGateways()
        XCTAssertTrue(try XCTUnwrap(model.gateway("pw")).isSignedOutPassword)

        store.seedSession(gatewayId: "pw")
        model.reloadGateways()
        XCTAssertFalse(try XCTUnwrap(model.gateway("pw")).isSignedOutPassword)
        XCTAssertTrue(try XCTUnwrap(model.gateway("pw")).hasAuthToken)

        store.setUnreadable(gatewayId: "pw", unreadable: true)
        model.reloadGateways()
        let unreadable = try XCTUnwrap(model.gateway("pw"))
        XCTAssertFalse(unreadable.hasAuthToken)
        XCTAssertNotNil(unreadable.tokenUnreadableReason)
        XCTAssertFalse(unreadable.isSignedOutPassword)
    }

    // MARK: - Refusal error mapping (D9)

    func testPasswordRefusalErrorsUseCoreCopyWithoutWrapperPrefix() async {
        let reasons = [
            "wrong_password": "Wrong username or password.",
            "rate_limited": "Too many sign-in attempts. Wait a few minutes and try again.",
            "no_password_login": "This gateway doesn't offer password sign-in. Use Session token, or set one up with `hermes webapp password`.",
            "no_sign_in": "This gateway has no sign-in. Choose Session token and leave it empty.",
            "auth_unavailable": "The gateway couldn't check your password right now. Try again later.",
            "sign_in_interrupted": "Sign-in was interrupted. Try again.",
            "wrong_host": "This gateway signs in at auth.example.com. Use that address.",
            "browser_sign_in_only": "This gateway signs in through a browser, which this app doesn't support yet.",
            "needs_secure_storage": "Password sign-in needs secure storage on this device.",
            "sign_in_required": "Your sign-in to GW expired. Sign in again.",
        ]
        for (reason, message) in reasons {
            let error = HermesError.Refused(reason: reason, message: message)
            XCTAssertEqual(error.hermesMessage, message, "reason=\(reason)")
        }
        let unknown = HermesError.Refused(reason: "other_code", message: "details")
        XCTAssertEqual(unknown.hermesMessage, "The gateway refused (other_code): details")
    }

    // MARK: - ConnectionDisplay banner & unreadable guard (D8)

    func testConnectionBannerOffersSignInOnlyWhenSignedOutAndNotUnreadable() async throws {
        let expired = ConnectionDisplay.resolve(
            status: .failed(message: "Your sign-in to GW expired. Sign in again."),
            isOnline: true, elapsed: 0, needsSignIn: true
        )
        XCTAssertEqual(expired.level, .failed)
        XCTAssertEqual(expired.actionTitle, "Sign in")
        XCTAssertTrue(expired.requiresSignIn)
        XCTAssertTrue(expired.isError)

        let signedOut = ConnectionDisplay.resolve(
            status: .disconnected, isOnline: true, elapsed: 0, needsSignIn: true
        )
        XCTAssertEqual(signedOut.level, .disconnected)
        XCTAssertEqual(signedOut.title, "Signed out")
        XCTAssertEqual(signedOut.actionTitle, "Sign in")
        XCTAssertTrue(signedOut.requiresSignIn)

        let pausedOverrides = ConnectionDisplay.resolve(
            status: .failed(message: "expired"), isOnline: true, elapsed: 0, paused: true, needsSignIn: true
        )
        XCTAssertEqual(pausedOverrides.level, .paused)
        XCTAssertFalse(pausedOverrides.requiresSignIn)

        // Unreadable Keychain must NOT prompt Sign in.
        try manager.addGateway(config: gateway("pw", kind: .password))
        store.setUnreadable(gatewayId: "pw", unreadable: true)
        model.reloadGateways()
        model.apply(.connection(gatewayId: "pw", status: .failed(message: "Keychain locked")))
        let unreadableBanner = model.connectionBanner(for: "pw")
        XCTAssertEqual(unreadableBanner.actionTitle, "Reconnect")
        XCTAssertFalse(unreadableBanner.requiresSignIn)
    }

    // MARK: - Redial exclusion & expiry reload (D8)

    func testSignedOutPasswordGatewayExcludedFromAutomaticRedialWhileSignedInRedials() async throws {
        try manager.addGateway(config: gateway("signed-out", kind: .password))
        try manager.addGateway(config: gateway("signed-in", kind: .password))
        store.seedSession(gatewayId: "signed-in")
        try manager.addGateway(config: gateway("token-gw", kind: .sessionToken))
        model.reloadGateways()

        XCTAssertEqual(model.gatewaysOrderedForConnect().map(\.id), ["signed-in", "token-gw"])

        // Launch, foreground, and network change all skip the signed-out gateway.
        fake.fail["connect"] = HermesError.Connection(message: "offline")
        await model.start()
        XCTAssertEqual(fake.calls("connect signed-out").count, 0)
        XCTAssertEqual(fake.calls("connect signed-in").count, 1)
        XCTAssertEqual(fake.calls("connect token-gw").count, 1)

        // Simulate expired session reported as Failed on signed-out gateway too.
        model.apply(.connection(gatewayId: "signed-out", status: .failed(message: "Your sign-in to SIGNED-OUT expired. Sign in again.")))
        fake.fail["connect"] = nil
        model.appDidBecomeActive()
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(fake.calls("connect signed-out").count, 0, "foreground redial must skip signed-out password gateway")
        XCTAssertEqual(fake.calls("connect signed-in").count, 2, "signed-in password gateway still redials")

        await model.enqueueNetworkChange().value
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(fake.calls("connect signed-out").count, 0, "network change must skip signed-out password gateway")

        // When signed-in gateway expires mid-session, Failed reloads gateways and stops further redials.
        store.removeSession(gatewayId: "signed-in")
        model.apply(.connection(gatewayId: "signed-in", status: .failed(message: "Your sign-in to SIGNED-IN expired. Sign in again.")))
        XCTAssertTrue(model.isGatewaySignedOutPassword("signed-in"))
        let banner = model.connectionBanner(for: "signed-in")
        XCTAssertEqual(banner.actionTitle, "Sign in")
        XCTAssertTrue(banner.requiresSignIn)

        model.connectIdleGateways()
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(fake.calls("connect signed-in").count, 2, "newly expired gateway is excluded from redial")
    }

    // MARK: - Sign-in, failed re-sign-in, and sign-out flows (D9, D11)

    func testSignInReloadsAndForceReconnectsAndFailedReSignInKeepsSessionIntact() async throws {
        try manager.addGateway(config: gateway("pw", kind: .password))
        store.seedSession(gatewayId: "pw", username: "alice")
        model.reloadGateways()
        await model.connect(gatewayId: "pw")
        XCTAssertTrue(model.isConnected("pw"))
        XCTAssertEqual(fake.calls("connect pw").count, 1)

        // Failed re-sign-in leaves existing gateway and connection untouched.
        fake.fail["signInGateway"] = .Refused(reason: "wrong_password", message: "Wrong username or password.")
        do {
            _ = try await model.signInGateway(try XCTUnwrap(model.gateway("pw")), username: "alice", password: "bad")
            XCTFail("expected wrong_password")
        } catch {
            XCTAssertEqual(error.hermesMessage, "Wrong username or password.")
        }
        XCTAssertTrue(model.isConnected("pw"), "failed re-sign-in must not disconnect")
        XCTAssertTrue(try XCTUnwrap(model.gateway("pw")).hasAuthToken)
        XCTAssertEqual(fake.calls("disconnect pw").count, 0)

        // Successful re-sign-in reloads and force-reconnects even with unchanged visible config.
        fake.fail["signInGateway"] = nil
        fake.signInGatewayHandler = { [manager, store] draft, user, _ in
            store!.seedSession(gatewayId: draft.id, username: user)
            var updated = draft
            updated.authUsername = user
            try manager!.updateGateway(config: updated)
            return try XCTUnwrap(manager!.listGateways().first { $0.id == draft.id })
        }
        let saved = try await model.signInGateway(try XCTUnwrap(model.gateway("pw")), username: "bob", password: "good")
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(saved.authUsername, "bob")
        XCTAssertEqual(model.gateway("pw")?.authUsername, "bob")
        XCTAssertEqual(fake.calls("disconnect pw").count, 1)
        XCTAssertEqual(fake.calls("connect pw").count, 2)
    }

    func testSignOutDeletesSessionKeepsConfigAndDoesNotAutoRedial() async throws {
        try manager.addGateway(config: gateway("pw", kind: .password))
        store.seedSession(gatewayId: "pw", username: "alice")
        model.reloadGateways()
        await model.connect(gatewayId: "pw")
        XCTAssertTrue(model.isConnected("pw"))

        fake.signOutGatewayHandler = { [store] id in
            store!.removeSession(gatewayId: id)
        }
        try await model.signOutGateway(id: "pw")
        await model.waitForAllConnectsSettled()

        XCTAssertEqual(fake.calls("signOutGateway pw"), ["signOutGateway pw"])
        XCTAssertEqual(model.state(for: "pw"), .disconnected)
        let after = try XCTUnwrap(model.gateway("pw"))
        XCTAssertEqual(after.authUsername, "alice", "config and username stay for re-sign-in prefill")
        XCTAssertFalse(after.hasAuthToken)
        XCTAssertTrue(after.isSignedOutPassword)
        XCTAssertEqual(fake.calls("connect pw").count, 1, "sign-out must not auto-redial")

        // Foreground + network change + selecting gateway still do not redial.
        model.appDidBecomeActive()
        await model.enqueueNetworkChange().value
        model.selectGateway(id: "pw")
        await model.waitForAllConnectsSettled()
        XCTAssertEqual(fake.calls("connect pw").count, 1)
    }

    // MARK: - D10 Test connection & D13 insecure-host warning

    func testPasswordProbeUsesTypedCredentialsAndRefusesMismatchedSavedTarget() async throws {
        try manager.addGateway(config: gateway("pw", endpoint: "wss://gw.example/hermes/api/ws", kind: .password))
        store.seedSession(gatewayId: "pw", origin: "https://gw.example", prefix: "/hermes")
        model.reloadGateways()

        // Typed unsaved credentials go through probePasswordGateway with authToken cleared.
        let seenAuthToken = TestLocked<String?>(wrappedValue: "sentinel")
        fake.probePasswordGatewayHandler = { config, _, _, _ in
            seenAuthToken.wrappedValue = config.authToken
            return 37
        }
        let draft = gateway("new-pw", endpoint: "https://other.example/hermes", kind: .password)
        let elapsed = try await model.testGateway(draft, passwordCredentials: ("alice", "secret"))
        XCTAssertEqual(elapsed, .milliseconds(37))
        XCTAssertNil(seenAuthToken.wrappedValue)
        XCTAssertEqual(fake.calls("probePasswordGateway new-pw alice"), ["probePasswordGateway new-pw alice"])

        // Target equality mirrors core (base prefix & default port normalized; host/prefix/CA change detected).
        let saved = try XCTUnwrap(model.gateway("pw"))
        XCTAssertTrue(GatewayAddress.samePasswordTarget(saved, gateway("pw", endpoint: "https://gw.example/hermes")))
        XCTAssertTrue(GatewayAddress.samePasswordTarget(saved, gateway("pw", endpoint: "wss://gw.example:443/hermes/api/ws")))
        XCTAssertFalse(GatewayAddress.samePasswordTarget(saved, gateway("pw", endpoint: "https://other.example/hermes")))
        XCTAssertFalse(GatewayAddress.samePasswordTarget(saved, gateway("pw", endpoint: "https://gw.example/other")))
        XCTAssertFalse(GatewayAddress.samePasswordTarget(saved, gateway("pw", endpoint: "http://gw.example/hermes")))
        XCTAssertFalse(GatewayAddress.samePasswordTarget(saved, gateway("pw", endpoint: "wss://gw.example/hermes/api/ws", pinnedCaPem: "CERT")))

        // Mismatched draft without typed credentials is refused before probing saved session.
        let movedDraft = gateway("pw", endpoint: "wss://other.example/hermes/api/ws", kind: .password)
        do {
            _ = try await model.testGateway(movedDraft)
            XCTFail("expected sign_in_required on target mismatch")
        } catch let error as HermesError {
            if case .Refused(let reason, _) = error {
                XCTAssertEqual(reason, "sign_in_required")
            } else {
                XCTFail("unexpected error: \(error)")
            }
        }
    }

    func testInsecureHostWarningForPasswordModeExcludesLoopbackAndHttps() async {
        XCTAssertTrue(GatewayAddress.isLoopback("localhost:8642"))
        XCTAssertTrue(GatewayAddress.isLoopback("127.0.0.1:8642"))
        XCTAssertTrue(GatewayAddress.isLoopback("[::1]:8642"))
        XCTAssertFalse(GatewayAddress.isLoopback("192.168.1.5:8642"))
        XCTAssertFalse(GatewayAddress.isLoopback("gw.example"))

        // Password mode warns for any non-HTTPS, non-loopback address (incl. LAN/VPN).
        XCTAssertTrue(GatewayAddress.isInsecureHost(secure: false, hostPort: "192.168.1.5:8642", isPassword: true))
        XCTAssertTrue(GatewayAddress.isInsecureHost(secure: false, hostPort: "gw.example", isPassword: true))
        XCTAssertFalse(GatewayAddress.isInsecureHost(secure: false, hostPort: "127.0.0.1:8642", isPassword: true))
        XCTAssertFalse(GatewayAddress.isInsecureHost(secure: false, hostPort: "localhost:8642", isPassword: true))
        XCTAssertFalse(GatewayAddress.isInsecureHost(secure: false, hostPort: "[::1]:8642", isPassword: true))
        XCTAssertFalse(GatewayAddress.isInsecureHost(secure: true, hostPort: "gw.example", isPassword: true))

        // Session token keeps existing public-host-only warning behavior.
        XCTAssertFalse(GatewayAddress.isInsecureHost(secure: false, hostPort: "192.168.1.5:8642", isPassword: false))
        XCTAssertTrue(GatewayAddress.isInsecureHost(secure: false, hostPort: "gw.example", isPassword: false))
    }

    // MARK: - GPI1 regressions

    func testUnreadableKeychainProbePropagatesStorageErrorAndConnectRefreshesState() async throws {
        try manager.addGateway(config: gateway("pw", kind: .password))
        store.seedSession(gatewayId: "pw")
        store.setUnreadable(gatewayId: "pw", unreadable: true)
        model.reloadGateways()

        let unreadable = try XCTUnwrap(model.gateway("pw"))
        XCTAssertFalse(unreadable.hasAuthToken)
        XCTAssertNotNil(unreadable.tokenUnreadableReason)

        do {
            _ = try await model.testGateway(unreadable)
            XCTFail("expected storage error when Keychain is unreadable")
        } catch HermesError.Storage {
            // Expected: unreadable storage surfaces its error rather than prompting for credentials.
        }

        // Later successful connect refreshes gateways so the unreadable state clears.
        store.setUnreadable(gatewayId: "pw", unreadable: false)
        await model.connect(gatewayId: "pw")
        XCTAssertNil(model.gateway("pw")?.tokenUnreadableReason)
        XCTAssertTrue(model.gateway("pw")?.hasAuthToken == true)

        // Core-driven reconnect (.connected event) also clears a previously unreadable state.
        store.setUnreadable(gatewayId: "pw", unreadable: true)
        model.reloadGateways()
        XCTAssertNotNil(model.gateway("pw")?.tokenUnreadableReason)
        store.setUnreadable(gatewayId: "pw", unreadable: false)
        model.apply(.connection(gatewayId: "pw", status: .connected))
        XCTAssertNil(model.gateway("pw")?.tokenUnreadableReason)
        XCTAssertTrue(model.gateway("pw")?.hasAuthToken == true)
    }

    func testPaletteAndShortcutOfferSignInInsteadOfReconnectForSignedOutGateway() async throws {
        model.windowActivated("main")
        try manager.addGateway(config: gateway("pw", kind: .password))
        model.reloadGateways()

        let signedOutIds = model.phonePaletteItems().map(\.id)
        XCTAssertTrue(signedOutIds.contains("sign-in-pw"))
        XCTAssertFalse(signedOutIds.contains("reconnect-pw"))
        XCTAssertFalse(model.canRunShortcut(.reconnect))

        model.runPaletteItem(.reconnect("pw"))
        XCTAssertEqual(model.activeModal(), .gatewayEditor(.edit(gatewayId: "pw")))
        XCTAssertTrue(fake.calls("connect pw").isEmpty)

        model.dismissActiveModal()
        await model.reconnect()
        XCTAssertEqual(model.activeModal(), .gatewayEditor(.edit(gatewayId: "pw")))
        XCTAssertTrue(fake.calls("connect pw").isEmpty)

        store.seedSession(gatewayId: "pw")
        model.reloadGateways()
        let signedInIds = model.phonePaletteItems().map(\.id)
        XCTAssertTrue(signedInIds.contains("reconnect-pw"))
        XCTAssertFalse(signedInIds.contains("sign-in-pw"))
        XCTAssertTrue(model.canRunShortcut(.reconnect))
    }

    func testSavedSessionProbeExpiryReloadsGatewaysWhenDisconnected() async throws {
        try manager.addGateway(config: gateway("pw", kind: .password))
        store.seedSession(gatewayId: "pw")
        model.reloadGateways()
        let saved = try XCTUnwrap(model.gateway("pw"))
        XCTAssertTrue(saved.hasAuthToken)

        // Session removed/expired without any live connection emitting `.failed`.
        store.removeSession(gatewayId: "pw")
        do {
            _ = try await model.testGateway(saved)
            XCTFail("expected sign_in_required")
        } catch HermesError.Refused(let reason, _) {
            XCTAssertEqual(reason, "sign_in_required")
        }
        XCTAssertFalse(try XCTUnwrap(model.gateway("pw")).hasAuthToken)
        XCTAssertTrue(model.isGatewaySignedOutPassword("pw"))
    }
}
