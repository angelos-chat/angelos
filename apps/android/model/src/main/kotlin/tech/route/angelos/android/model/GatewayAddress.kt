package tech.route.angelos.android.model

import java.net.URI
import java.net.URISyntaxException

const val DEFAULT_GATEWAY_API_PATH = "/api/ws"
private const val DEFAULT_SSH_REMOTE_PORT = 8642
private val UNDERSCORE_HOST_AUTHORITY = Regex("^([A-Za-z0-9._-]+)(?::(\\d{1,5}))?$")

data class GatewayAddress(val secure: Boolean?, val hostPort: String, val path: String)

/**
 * Extracts a valid hostname containing underscores (e.g. Docker service names like `hermes_gw` or
 * `hermes_gw:8642`) from a URI `rawAuthority` when `java.net.URI` falls back to registry-based
 * authority parsing (`uri.host == null`). Rejects userinfo, trailing colons, empty labels, and
 * ports outside `1..65535`.
 */
internal fun parseUnderscoreHost(rawAuthority: String?): String? {
    if (rawAuthority.isNullOrEmpty() || '@' in rawAuthority || rawAuthority.endsWith(':')) return null
    val match = UNDERSCORE_HOST_AUTHORITY.matchEntire(rawAuthority) ?: return null
    val host = match.groupValues[1]
    if ('_' !in host) return null
    val labels = host.removeSuffix(".").split('.')
    if (labels.any { it.isEmpty() }) return null
    val portText = match.groupValues[2]
    if (portText.isNotEmpty()) {
        val port = portText.toIntOrNull() ?: return null
        if (port !in 1..65535) return null
    }
    return host
}

/**
 * Extracts the scheme prefix (`ws`/`http` -> `false`, `wss`/`https` -> `true`) from raw address
 * text regardless of whether the authority is currently valid (so mid-edit states like `ws://host:`
 * do not flicker the Secure switch).
 */
internal fun extractDirectSchemeSecure(input: String): Boolean? {
    val text = input.trim()
    val schemeEnd = text.indexOf("://")
    if (schemeEnd < 0 || text.take(schemeEnd).any { it == '/' || it == '?' || it == '#' }) return null
    return when (text.substring(0, schemeEnd).lowercase()) {
        "ws", "http" -> false
        "wss", "https" -> true
        else -> null
    }
}

private fun parseGatewayUri(input: String): Pair<Boolean?, URI>? {
    val text = input.trim()
    if (text.isEmpty()) return null

    val schemeEnd = text.indexOf("://")
    val hasScheme = schemeEnd >= 0 && text.take(schemeEnd).none { it == '/' || it == '?' || it == '#' }
    val secure = if (hasScheme) {
        when (text.substring(0, schemeEnd).lowercase()) {
            "ws", "http" -> false
            "wss", "https" -> true
            else -> return null
        }
    } else {
        null
    }
    val uri = try {
        URI(if (hasScheme) text else "ws://$text")
    } catch (_: URISyntaxException) {
        return null
    }
    val hostPort = uri.rawAuthority ?: return null
    if ('@' in hostPort || hostPort.endsWith(':')) return null
    if (uri.host != null) {
        if (uri.port != -1 && uri.port !in 1..65535) return null
    } else {
        if (parseUnderscoreHost(hostPort) == null) return null
    }
    return secure to uri
}

/**
 * Parses a Direct address typed or pasted by the user, preserving its authority and any encoded
 * path and query. Fragments are dropped (matching WebSocket RFC 6455 and Desktop's address parser).
 */
fun parseAddress(input: String): GatewayAddress? {
    val text = input.trim()
    if (text.isEmpty()) return GatewayAddress(null, "", DEFAULT_GATEWAY_API_PATH)
    val (secure, uri) = parseGatewayUri(text) ?: return null
    val hostPort = uri.rawAuthority ?: return null
    val rawPath = uri.rawPath.orEmpty()
    val pathPart = if (rawPath.isEmpty() || rawPath == "/") DEFAULT_GATEWAY_API_PATH else rawPath
    val path = pathPart + (uri.rawQuery?.let { "?$it" } ?: "")
    return GatewayAddress(secure, hostPort, path)
}

/**
 * Parses an already-saved gateway endpoint for editing, preserving an explicit root path (`/`,
 * `/?query`, or a bare origin URL whose WebSocket path is `/`).
 */
fun parseSavedGatewayEndpoint(endpoint: String): GatewayAddress? {
    val (secure, uri) = parseGatewayUri(endpoint) ?: return null
    val hostPort = uri.rawAuthority ?: return null
    val rawPath = uri.rawPath.orEmpty()
    val pathPart = if (rawPath.isEmpty()) "/" else rawPath
    val path = pathPart + (uri.rawQuery?.let { "?$it" } ?: "")
    return GatewayAddress(secure, hostPort, path)
}

fun defaultSecure(hostPort: String): Boolean = !isLocalGatewayHost(hostPort)

/**
 * Normalizes an API path entered in Advanced or SSH settings. An empty path defaults to
 * [DEFAULT_GATEWAY_API_PATH]; an explicit `/` (with or without a query) is preserved.
 */
fun normalizeGatewayApiPath(input: String): String {
    val text = input.trim()
    val rawPath = text.substringBefore('?')
    val path = when {
        rawPath.isEmpty() -> DEFAULT_GATEWAY_API_PATH
        rawPath.startsWith('/') -> rawPath
        else -> "/$rawPath"
    }
    return path + text.substring(rawPath.length)
}

fun composeGatewayEndpoint(secure: Boolean, hostPort: String, path: String): String =
    (if (secure) "wss://" else "ws://") + hostPort + path

/** Clean host name extracted from a Direct address input for Server name prefill (D8). */
fun suggestedDirectServerName(input: String): String? {
    val hostPort = parseAddress(input)?.hostPort?.takeIf { it.isNotEmpty() } ?: return null
    val host = when {
        hostPort.startsWith('[') -> {
            val close = hostPort.indexOf(']')
            if (close > 1) hostPort.substring(1, close) else hostPort
        }
        hostPort.indexOf(':').let { c -> c >= 0 && hostPort.indexOf(':', c + 1) < 0 } ->
            hostPort.substringBefore(':')
        else -> hostPort
    }.trim()
    return host.ifEmpty { null }
}

/**
 * Extracts the editable API path from a saved SSH gateway's endpoint, returning `""` when it is
 * the default `/api/ws` so the field shows the `/api/ws` placeholder. An endpoint that
 * [composeSshGatewayEndpoint] would not rebuild from its path alone (another host, scheme, or a
 * port other than [remotePort]) is returned whole, so an unchanged save keeps it.
 */
fun sshApiPathFromEndpoint(savedEndpoint: String?, remotePort: UShort? = null): String {
    val trimmed = savedEndpoint?.trim().orEmpty()
    if (trimmed.isEmpty()) return ""
    val parsed = parseSavedGatewayEndpoint(trimmed)
        ?: return if (normalizeGatewayApiPath(trimmed) == DEFAULT_GATEWAY_API_PATH) "" else trimmed
    val expected = "127.0.0.1:" + (remotePort?.takeIf { it > 0u }?.toInt() ?: DEFAULT_SSH_REMOTE_PORT)
    if (parsed.secure != false || parsed.hostPort != expected) return trimmed
    return if (parsed.path == DEFAULT_GATEWAY_API_PATH) "" else parsed.path
}

/**
 * Composes the endpoint sent to core for an SSH gateway. Blank input stays `""` so core applies
 * `default_ssh_endpoint(remote_port)`; a relative API path like `/api/ws`, `/custom/ws`, or `/`
 * becomes `ws://127.0.0.1:<port><path>`; an explicit URL with `://` is passed through for core
 * validation.
 */
fun composeSshGatewayEndpoint(apiPathInput: String, remotePort: UShort?): String {
    val trimmed = apiPathInput.trim()
    if (trimmed.isEmpty()) return ""
    if ("://" in trimmed) return trimmed
    val port = remotePort?.takeIf { it > 0u }?.toInt() ?: DEFAULT_SSH_REMOTE_PORT
    return "ws://127.0.0.1:$port${normalizeGatewayApiPath(trimmed)}"
}

/**
 * Resolved Direct gateway address and TLS scheme derived from the single precedence rule in
 * [resolveDirectAddress].
 *
 * [insecurePublicHost] is `true` whenever a valid non-local (public) host resolves to cleartext
 * `ws://`, so the editor can always display a visible unencrypted-token warning.
 */
data class ResolvedDirectAddress(
    val parsed: GatewayAddress?,
    val secure: Boolean,
    val insecurePublicHost: Boolean,
)

/**
 * Pure single-rule scheme resolver for Direct gateways.
 *
 * Effective scheme precedence:
 * (a) the user's explicit Secure-toggle choice made in this editing session ([toggledThisSession]);
 * (b) a scheme explicitly typed or pasted in [fieldText];
 * (c) the saved gateway's scheme ([savedEndpoint]) when only host/port/path changed — except a
 *     saved `ws://` on a local host (which was just the local default, not an explicit insecure
 *     choice) is never carried over to a non-local (public) host;
 * (d) the host default: secure (`wss://`) for any non-local host, cleartext (`ws://`) allowed only
 *     for loopback / RFC 1918 / link-local / ULA / CGNAT / `.local` / `.lan` / `.home.arpa` /
 *     single-label hosts.
 */
fun resolveDirectAddress(
    savedEndpoint: String?,
    fieldText: String,
    toggledThisSession: Boolean,
    toggleSecure: Boolean,
): ResolvedDirectAddress {
    val saved = savedEndpoint?.let(::parseSavedGatewayEndpoint)
    val parsed = parseAddress(fieldText)
    val typedScheme = parsed?.secure ?: extractDirectSchemeSecure(fieldText)
    val hostPort = parsed?.hostPort?.takeIf { it.isNotEmpty() }
    val hostDefaultSecure = hostPort?.let(::defaultSecure) ?: true

    val secure = when {
        toggledThisSession -> toggleSecure
        typedScheme != null -> typedScheme
        saved?.secure != null -> {
            val savedWasExplicitInsecure = !saved.secure && defaultSecure(saved.hostPort)
            when {
                saved.secure -> true
                savedWasExplicitInsecure -> false
                !hostDefaultSecure -> false
                else -> true
            }
        }
        else -> hostDefaultSecure
    }
    val insecurePublicHost = hostPort != null && !secure && hostDefaultSecure
    return ResolvedDirectAddress(
        parsed = parsed,
        secure = secure,
        insecurePublicHost = insecurePublicHost,
    )
}

/**
 * Editable state for a Direct gateway's address, TLS scheme, and API path.
 *
 * Scheme resolution is delegated entirely to the pure [resolveDirectAddress] function: address
 * edits never mutate or clear [toggledThisSession] / [toggleSecure], and editing never silently
 * flips the scheme.
 */
data class DirectAddressState(
    val savedEndpoint: String?,
    val address: String,
    val toggledThisSession: Boolean,
    val toggleSecure: Boolean,
    val apiPath: String,
    val advancedExpanded: Boolean,
) {
    val resolved: ResolvedDirectAddress
        get() = resolveDirectAddress(
            savedEndpoint = savedEndpoint,
            fieldText = address,
            toggledThisSession = toggledThisSession,
            toggleSecure = toggleSecure,
        )

    val parsedAddress: GatewayAddress? get() = resolved.parsed

    val secure: Boolean get() = resolved.secure

    val insecurePublicHost: Boolean get() = resolved.insecurePublicHost

    /** Non-HTTPS and non-loopback address (D13 warning on Password form, incl. LAN/VPN). */
    val insecureNonLoopback: Boolean
        get() = parsedAddress?.hostPort?.takeIf { it.isNotEmpty() }?.let { !secure && !isLoopbackGatewayHost(it) } == true

    val endpoint: String?
        get() = parsedAddress?.takeIf { it.hostPort.isNotEmpty() }?.let {
            composeGatewayEndpoint(secure, it.hostPort, normalizeGatewayApiPath(apiPath))
        }

    fun onAddressChange(input: String): DirectAddressState {
        val next = parseAddress(input)
        var nextApiPath = apiPath
        if (next != null) {
            val previous = parseAddress(address)
            val pathChanged = next.path != (previous?.path ?: DEFAULT_GATEWAY_API_PATH)
            val addedScheme = next.secure != null && previous?.secure == null
            val addedPath = address.trim() == previous?.hostPort && input.trim() != next.hostPort
            if (pathChanged || addedScheme || addedPath) {
                nextApiPath = next.path
            }
        }
        return copy(
            address = input,
            apiPath = nextApiPath,
        )
    }

    fun onSecureChange(secure: Boolean): DirectAddressState = copy(
        toggledThisSession = true,
        toggleSecure = secure,
    )

    fun onApiPathChange(path: String): DirectAddressState = copy(apiPath = path)

    companion object {
        fun initial(savedDirectEndpoint: String?): DirectAddressState {
            val saved = savedDirectEndpoint?.let(::parseSavedGatewayEndpoint)
            val savedApiPath = saved?.path ?: DEFAULT_GATEWAY_API_PATH
            val differsFromDefaultScheme = saved?.let {
                it.secure != null && it.secure != defaultSecure(it.hostPort)
            } ?: false
            return DirectAddressState(
                savedEndpoint = savedDirectEndpoint,
                address = saved?.hostPort ?: savedDirectEndpoint.orEmpty(),
                toggledThisSession = false,
                toggleSecure = saved?.secure ?: true,
                apiPath = savedApiPath,
                advancedExpanded = differsFromDefaultScheme || savedApiPath != DEFAULT_GATEWAY_API_PATH,
            )
        }
    }
}
