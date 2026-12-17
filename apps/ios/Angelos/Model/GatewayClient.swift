import Foundation
import HermesCore

/// What `HermesAppModel` needs from the core: the generated `HermesClientProtocol` plus top-level
/// client-scoped UniFFI helpers, shareable across concurrency domains. `HermesClient` is the real
/// one; tests inject a recording double.
protocol GatewayClient: HermesClientProtocol, Sendable {
    /// Sweep every room's in-memory state and persisted send-journal entry for `gatewayId`,
    /// including rooms never opened in this session (`HermesCore.groupForgetGateway`).
    func groupForgetGateway(gatewayId: String)

    /// Atomically drop a handed-back group send journal entry only if its `eventId` still matches
    /// (`HermesCore.groupDropSendIfMatching`).
    func groupDropSendIfMatching(
        gatewayId: String,
        profile: String?,
        roomId: String,
        expectedEventId: String
    ) throws -> Bool

    func signInGateway(gateway: GatewayConfig, username: String, password: String) async throws -> GatewayConfig
    func signOutGateway(gatewayId: String) async throws
    func probePasswordGateway(gateway: GatewayConfig, username: String, password: String, timeoutMs: UInt64) async throws -> UInt64
}

extension GatewayClient {
    func groupForgetGateway(gatewayId: String) {}

    func groupDropSendIfMatching(
        gatewayId: String,
        profile: String?,
        roomId: String,
        expectedEventId: String
    ) throws -> Bool {
        try groupDropSend(gatewayId: gatewayId, profile: profile, roomId: roomId)
    }
}

extension HermesClient: GatewayClient {
    func groupForgetGateway(gatewayId: String) {
        HermesCore.groupForgetGateway(client: self, gatewayId: gatewayId)
    }

    func groupDropSendIfMatching(
        gatewayId: String,
        profile: String?,
        roomId: String,
        expectedEventId: String
    ) throws -> Bool {
        try HermesCore.groupDropSendIfMatching(
            client: self,
            gatewayId: gatewayId,
            profile: profile,
            roomId: roomId,
            expectedEventId: expectedEventId
        )
    }

    func signInGateway(gateway: GatewayConfig, username: String, password: String) async throws -> GatewayConfig {
        try await HermesCore.signInGateway(client: self, gateway: gateway, username: username, password: password)
    }
    func signOutGateway(gatewayId: String) async throws { try await HermesCore.signOutGateway(client: self, gatewayId: gatewayId) }
    func probePasswordGateway(gateway: GatewayConfig, username: String, password: String, timeoutMs: UInt64) async throws -> UInt64 {
        try await HermesCore.probePasswordGateway(gateway: gateway, username: username, password: password, timeoutMs: timeoutMs)
    }
}
