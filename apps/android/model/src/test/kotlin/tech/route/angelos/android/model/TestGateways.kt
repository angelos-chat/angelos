package tech.route.angelos.android.model

import tech.route.angelos.android.core.GatewayConfig

/** A direct (`remote`) gateway with a placeholder session token. */
fun remoteGateway(id: String, endpoint: String) = GatewayConfig(
    id = id,
    name = "Test gateway",
    endpoint = endpoint,
    authToken = "placeholder-token",
    operatorName = "Ana",
    isActive = false,
    mode = "remote",
    sshHost = null,
    sshUser = null,
    sshPort = null,
    sshKeyPath = null,
    sshRemotePort = null,
    credentialKind = "session_token",
    runsOnThisMac = false,
)

/** An SSH-mode gateway with a stored key reference. */
fun sshGateway(id: String, host: String = "box.example.com") = GatewayConfig(
    id = id,
    name = "Test SSH gateway",
    endpoint = "wss://ignored/api/ws",
    authToken = null,
    operatorName = "Ana",
    isActive = false,
    mode = "ssh",
    sshHost = host,
    sshUser = "ana",
    sshPort = null,
    sshKeyPath = null,
    sshKeyId = "test-key-id",
    sshRemotePort = null,
    credentialKind = "session_token",
    runsOnThisMac = false,
)
