package tech.route.angelos.android.model

import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.P2pInviteException
import tech.route.angelos.android.core.P2pPairingInputException
import tech.route.angelos.android.core.p2pKeyFingerprint
import java.net.Inet4Address
import java.net.Inet6Address
import java.net.InetAddress
import java.net.URI
import java.security.MessageDigest
import java.util.Base64
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

/** Connection state of a single configured gateway. */
sealed interface ConnectionState {
    data object Disconnected : ConnectionState
    data object Connecting : ConnectionState
    data object Connected : ConnectionState
    data class Reconnecting(val attempt: Int, val message: String?) : ConnectionState
    data class Failed(val message: String) : ConnectionState
}

/**
 * A question `connect_ssh` needs answered before an SSH gateway can connect, raised only for a
 * connection explicitly started from the UI the user is looking at (never a background redial).
 */
sealed interface SshPrompt {
    data class HostKeyUnknown(val algorithm: String, val fingerprintSha256: String) : SshPrompt
    data class HostKeyChanged(val algorithm: String, val fingerprintSha256: String) : SshPrompt
    data class PassphraseRequired(val keyId: String, val incorrect: Boolean) : SshPrompt
}

const val CREDENTIAL_PASSWORD = "password"

val GatewayConfig.isSsh: Boolean get() = mode == "ssh"
val GatewayConfig.isP2p: Boolean get() = mode == "p2p"
val GatewayConfig.isTicket: Boolean get() = credentialKind == "ticket"
val GatewayConfig.isPassword: Boolean get() = credentialKind == CREDENTIAL_PASSWORD

/** True when a password gateway has no stored session and Keystore itself is readable (D8). */
val GatewayConfig.isSignedOutPassword: Boolean
    get() = isPassword && !hasAuthToken && tokenUnreadableReason == null

val GatewayConfig.addressSummary: String
    get() = when {
        isP2p -> {
            val fp = p2pServerKey?.takeIf { it.isNotBlank() }?.let(::p2pKeyFingerprint) ?: "paired"
            "P2P · $fp"
        }
        isSsh -> {
            val userPrefix = sshUser?.takeIf { it.isNotBlank() }?.let { "$it@" }.orEmpty()
            val host = sshHost?.takeIf { it.isNotBlank() } ?: endpoint
            val portSuffix = sshPort?.let { ":$it" }.orEmpty()
            "$userPrefix$host$portSuffix"
        }
        else -> endpoint
    }

/** POSIX single-quote a string safely for display in shell copy-paste commands. */
fun posixShellSingleQuote(value: String): String =
    "'" + value.replace("'", "'\\''") + "'"

/**
 * Suggested server-side command to revoke this device's pairing on the Hermes host (N7, Item K).
 * Targets the default instance so it runs as pasted (dialog text notes `--instance NAME` for
 * non-default instances), POSIX shell-quotes the target, and falls back to the full 64-hex device
 * public key when label is unknown.
 */
fun GatewayConfig.p2pUnpairCommandHint(): String? {
    if (!isP2p) return null
    val target = p2pLabel?.trim()?.takeIf { it.isNotEmpty() }
        ?: p2pDevicePublicKey?.trim()?.takeIf { it.isNotEmpty() }
        ?: return null
    return "hermes-p2p unpair ${posixShellSingleQuote(target)}"
}

/** Map typed UniFFI core errors (including `HermesException.Timeout`) to clean user-facing text. */
fun formatUserError(error: Throwable): String = when (error) {
    is HermesException.Timeout -> {
        val detail = error.method.trim()
        when {
            detail.isEmpty() -> "Request timed out."
            detail.endsWith('.') || detail.startsWith("Timed out", ignoreCase = true) -> detail
            else -> "Timed out waiting for $detail."
        }
    }
    is HermesException.Connection -> error.message
    is HermesException.P2p -> error.message
    is HermesException.InvalidConfig -> error.message
    is HermesException.Refused -> error.message.takeIf { it.isNotBlank() } ?: "Request refused (${error.reason})."
    is HermesException.Unavailable -> error.message
    is HermesException.Storage -> error.message
    is HermesException.Protocol -> error.message
    is HermesException.Rpc -> error.message
    is P2pInviteException -> error.message ?: "Invalid P2P invite code."
    is P2pPairingInputException -> error.message ?: "Invalid P2P pairing link or invite code."
    else -> error.message?.takeIf { it.isNotBlank() } ?: error.toString()
}

/**
 * True when two configs have identical connection settings (ignoring display name, focus,
 * operator name, `runsOnThisMac`, and `p2pPending`).
 */
fun sameGatewayConnection(a: GatewayConfig, b: GatewayConfig): Boolean =
    a.copy(
        name = b.name,
        isActive = b.isActive,
        operatorName = b.operatorName,
        runsOnThisMac = b.runsOnThisMac,
        p2pPending = b.p2pPending,
        p2pInviteId = b.p2pInviteId,
        paused = b.paused,
    ) == b

/**
 * Extracts the first PEM certificate block from [pem] and computes its SHA-256 fingerprint
 * formatted as `AA:BB:CC:...`, or `null` if [pem] contains no valid certificate block.
 */
fun caFingerprintSha256(pem: String): String? {
    val begin = "-----BEGIN CERTIFICATE-----"
    val end = "-----END CERTIFICATE-----"
    val startIdx = pem.indexOf(begin)
    if (startIdx < 0) return null
    val endIdx = pem.indexOf(end, startIdx + begin.length)
    if (endIdx < 0) return null
    val base64Body = pem.substring(startIdx + begin.length, endIdx)
        .filterNot(Char::isWhitespace)
    if (base64Body.isEmpty()) return null
    val der = runCatching { Base64.getDecoder().decode(base64Body) }.getOrNull() ?: return null
    val digest = MessageDigest.getInstance("SHA-256").digest(der)
    return digest.joinToString(":") { "%02X".format(it) }
}

/**
 * True when [endpoint]'s host is a local-network address (RFC 1918 IPv4, link-local IPv4/IPv6,
 * unique-local IPv6 `fc00::/7`, or `.local` mDNS), which Android 17+ (`targetSdk = 37`) gates
 * behind `ACCESS_LOCAL_NETWORK`. Loopback (`127.0.0.1`, `localhost`, `::1`) returns `false`.
 */
private fun extractNormalizedHost(endpoint: String): String? {
    val uri = runCatching { URI(endpoint.trim()) }.getOrNull() ?: return null
    val rawHost = uri.host ?: parseUnderscoreHost(uri.rawAuthority) ?: return null
    return rawHost.trimStart('[').trimEnd(']').substringBefore('%').lowercase()
}

private fun isLoopbackHost(host: String): Boolean =
    host == "localhost" || host == "localhost."

private fun isNumericIpLiteral(host: String): Boolean {
    if (!host.any { it == '.' || it == ':' }) return false
    val isNumericIpv4 = host.all { it in '0'..'9' || it == '.' }
    val isNumericIpv6 = host.contains(':') &&
        host.all { it in '0'..'9' || it in 'a'..'f' || it == ':' || it == '.' }
    return isNumericIpv4 || isNumericIpv6
}

/** Returns true when [addr] is a non-loopback LAN, link-local, ULA, or CGNAT/Tailscale address. */
fun isLocalNetworkAddress(addr: InetAddress): Boolean = isLocalNetworkAddress(addr, forSecureDefault = false)

private fun isLocalNetworkAddress(addr: InetAddress, forSecureDefault: Boolean): Boolean {
    if (addr.isLoopbackAddress) return forSecureDefault
    return when (addr) {
        is Inet4Address -> {
            if (addr.isSiteLocalAddress || addr.isLinkLocalAddress) return true
            val bytes = addr.address
            val b0 = bytes[0].toInt() and 0xFF
            val b1 = bytes[1].toInt() and 0xFF
            b0 == 100 && b1 in 64..127 // 100.64.0.0/10 CGNAT / Tailscale IPv4
        }
        is Inet6Address -> {
            if (addr.isLinkLocalAddress || (!forSecureDefault && addr.isSiteLocalAddress)) return true
            val firstByte = addr.address[0].toInt() and 0xFF
            (firstByte and 0xFE) == 0xFC // fc00::/7 ULA (includes Tailscale fd7a:115c:a1e0::/48)
        }
        else -> false
    }
}

/**
 * Fast syntactic check (no DNS) for whether [endpoint] targets a local or Tailscale address.
 * Covers numeric RFC 1918, link-local, ULA (`fc00::/7` / `fd7a:115c:a1e0::/48`), CGNAT
 * (`100.64.0.0/10`), `.local`, and `.ts.net` hosts while excluding loopback.
 */
fun isLocalNetworkEndpoint(endpoint: String): Boolean {
    val host = extractNormalizedHost(endpoint) ?: return false
    return isLocalNetworkHost(host, forSecureDefault = false)
}

/** Builds an `ssh://` URL for local-network classification, bracketing bare IPv6 literals. */
fun sshHostLocalNetworkUrl(sshHost: String?): String? {
    val host = sshHost?.trim()?.takeIf { it.isNotEmpty() } ?: return null
    val bracketed = if (':' in host && !host.startsWith('[')) "[$host]" else host
    return "ssh://$bracketed"
}

private fun normalizedPasswordEndpointKey(endpoint: String): Triple<Boolean, String, String>? {
    val parsed = parseSavedGatewayEndpoint(endpoint) ?: return null
    val secure = parsed.secure ?: return null
    val host = extractHostFromHostPort(parsed.hostPort).ifEmpty { return null }
    val portText = when {
        parsed.hostPort.startsWith('[') -> parsed.hostPort.substringAfter(']', "").removePrefix(":")
        parsed.hostPort.count { it == ':' } == 1 -> parsed.hostPort.substringAfter(':')
        else -> ""
    }
    val port = portText.toIntOrNull() ?: if (secure) 443 else 80
    val prefix = parsed.path.substringBefore('?').trimEnd('/').removeSuffix("/api/ws").trimEnd('/')
    return Triple(secure, "$host:$port", prefix)
}

/** True when [draftEndpoint] and [draftPinnedCaPem] match [saved]'s origin, prefix, and CA (D10). */
fun samePasswordTarget(saved: GatewayConfig, draftEndpoint: String?, draftPinnedCaPem: String?): Boolean =
    saved.mode == "remote" && draftEndpoint != null &&
        normalizedPasswordEndpointKey(saved.endpoint)?.let { it == normalizedPasswordEndpointKey(draftEndpoint) } == true &&
        saved.pinnedCaPem?.trim()?.ifEmpty { null } == draftPinnedCaPem?.trim()?.ifEmpty { null }

private fun extractHostFromHostPort(hostPort: String): String = when {
    hostPort.startsWith('[') -> hostPort.substringAfter('[').substringBefore(']').substringBefore('%')
    hostPort.count { it == ':' } > 1 -> hostPort.substringBefore('%')
    else -> hostPort.substringBefore(':')
}.lowercase()

internal fun isLoopbackGatewayHost(hostPort: String): Boolean {
    val host = extractHostFromHostPort(hostPort).trimEnd('.').ifEmpty { return false }
    return isLoopbackHost(host) || (isNumericIpLiteral(host) && runCatching { InetAddress.getByName(host).isLoopbackAddress }.getOrDefault(false))
}

/** Host classification for the Direct editor's WebSocket scheme default. */
internal fun isLocalGatewayHost(hostPort: String): Boolean =
    isLocalNetworkHost(extractHostFromHostPort(hostPort), forSecureDefault = true)

private fun isLocalNetworkHost(host: String, forSecureDefault: Boolean): Boolean {
    val normalized = if (forSecureDefault) host.trimEnd('.') else host
    if (normalized.isEmpty()) return false
    if (isLoopbackHost(normalized)) return forSecureDefault
    if (normalized.endsWith(".local")) return true
    if (forSecureDefault) {
        if (normalized.endsWith(".lan") || normalized.endsWith(".home.arpa") || ('.' !in normalized && ':' !in normalized)) return true
    } else if (normalized.endsWith(".local.") || normalized.endsWith(".ts.net") || normalized.endsWith(".ts.net.")) {
        return true
    }
    if (!isNumericIpLiteral(normalized)) return false
    val addr = if (forSecureDefault && ':' !in normalized) {
        val octets = normalized.split('.')
        if (octets.size != 4) return false
        InetAddress.getByAddress(octets.map { octet ->
            val number = octet.toIntOrNull()?.takeIf { it in 0..255 } ?: return false
            number.toByte()
        }.toByteArray())
    } else {
        runCatching { InetAddress.getByName(normalized) }.getOrNull() ?: return false
    }
    // InetAddress converts IPv4-mapped IPv6 literals to IPv4 addresses.
    if (forSecureDefault && ':' in normalized && addr is Inet4Address) return false
    return isLocalNetworkAddress(addr, forSecureDefault)
}

/**
 * Checks whether [endpoint] may require Android's local-network permission, resolving non-numeric
 * hostnames off the main thread on [ioDispatcher] with a short [timeoutMs] timeout.
 */
suspend fun endpointMayNeedLocalNetwork(
    endpoint: String,
    ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    timeoutMs: Long = 1_500L,
    resolver: (String) -> Array<InetAddress> = { InetAddress.getAllByName(it) },
): Boolean {
    val host = extractNormalizedHost(endpoint) ?: return false
    if (host.isEmpty() || isLoopbackHost(host)) return false
    if (isLocalNetworkEndpoint(endpoint)) return true
    if (isNumericIpLiteral(host)) return false
    return withContext(ioDispatcher) {
        withTimeoutOrNull(timeoutMs) {
            runCatching { resolver(host).any(::isLocalNetworkAddress) }.getOrDefault(false)
        } ?: false
    }
}

/**
 * Legacy permission-denial heuristic for direct gateway connections and probes.
 */
fun isLocalNetworkPermissionError(message: String): Boolean {
    val lower = message.lowercase()
    return "operation not permitted" in lower ||
        "permission denied" in lower ||
        "eperm" in lower ||
        "eacces" in lower
}

/**
 * Returns true when a connect failure is a timeout — on Android 17+, revoked
 * `ACCESS_LOCAL_NETWORK` can drop packets until the dial timeout expires rather than failing
 * immediately with `EPERM`.
 */
fun isConnectionTimeoutError(message: String): Boolean {
    val lower = message.lowercase()
    return "did not answer" in lower ||
        "timed out" in lower ||
        "timeout" in lower
}

/** Matches the TCP dial timeout from the core in both the exception and the status callback. */
internal fun isSshTcpConnectTimeoutError(message: String): Boolean =
    message.removePrefix("connection error: ") == "The SSH host did not answer the TCP connection in time."
