package tech.route.angelos.android.model

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class GatewayAddressTest {
    @Test
    fun parsesAddressesAndFullUrls() {
        val addresses = mapOf(
            "home.example.com" to GatewayAddress(null, "home.example.com", "/api/ws"),
            "home.example.com:8642" to GatewayAddress(null, "home.example.com:8642", "/api/ws"),
            "wss://host/api/ws" to GatewayAddress(true, "host", "/api/ws"),
            "https://host" to GatewayAddress(true, "host", "/api/ws"),
            "ws://192.168.1.5:8642/" to GatewayAddress(false, "192.168.1.5:8642", "/api/ws"),
            "http://nas.local/api/ws?token=abc" to GatewayAddress(false, "nas.local", "/api/ws?token=abc"),
            "host/custom/ws" to GatewayAddress(null, "host", "/custom/ws"),
            "  \t" to GatewayAddress(null, "", "/api/ws"),
            "  WSS://[::1]:8642/custom%2Fws?token=a%2Bb  " to
                GatewayAddress(true, "[::1]:8642", "/custom%2Fws?token=a%2Bb"),
            "https://host?token=abc" to GatewayAddress(true, "host", "/api/ws?token=abc"),
            "host/?token=abc" to GatewayAddress(null, "host", "/api/ws?token=abc"),
            "host/custom/ws?next=https://example.com" to
                GatewayAddress(null, "host", "/custom/ws?next=https://example.com"),
            "hermes_gw" to GatewayAddress(null, "hermes_gw", "/api/ws"),
            "hermes_gw." to GatewayAddress(null, "hermes_gw.", "/api/ws"),
            "hermes_gw:8642" to GatewayAddress(null, "hermes_gw:8642", "/api/ws"),
            "ws://hermes_gw:8642/api/ws" to GatewayAddress(false, "hermes_gw:8642", "/api/ws"),
            "wss://my_gw.example.com:8443/custom/ws?k=v" to
                GatewayAddress(true, "my_gw.example.com:8443", "/custom/ws?k=v"),
            "wss://my_gw.example.com.:8443/custom/ws" to
                GatewayAddress(true, "my_gw.example.com.:8443", "/custom/ws"),
        )
        for ((input, expected) in addresses) {
            assertEquals(input, expected, parseAddress(input))
        }
    }

    @Test
    fun rejectsUnsupportedSchemesUserInfoAndMalformedAuthorities() {
        for (invalid in listOf(
            "ftp://host",
            "wss://user:pw@host",
            "user@host",
            "::1",
            "fe80::1",
            "host:abc",
            ":8642",
            "host:99999",
            "host:65536",
            "host:0",
            "host:-1",
            "host:",
            "ws://",
            "ws:///api/ws",
            "hermes_gw:",
            "hermes_gw:0",
            "hermes_gw:65536",
            "hermes_gw:abc",
            "user@hermes_gw:8642",
            ".bad_host",
            "a..b_c",
            "hermes_gw..",
            "_..",
        )) {
            assertNull(invalid, parseAddress(invalid))
        }
    }

    @Test
    fun dropsUrlFragmentsAndValidatesPortBounds() {
        assertEquals(
            GatewayAddress(true, "host.example:65535", "/api/ws?x=1"),
            parseAddress("  WSS://host.example:65535?x=1#section "),
        )
        assertEquals(
            GatewayAddress(false, "host.example:1", "/api/ws"),
            parseAddress("ws://host.example:1"),
        )
    }

    @Test
    fun defaultsToSecureExceptForLocalHosts() {
        val defaults = mapOf(
            "home.example.com" to true,
            "home.example.com." to true,
            "nas.local" to false,
            "NAS.LOCAL." to false,
            "nas" to false,
            "localhost" to false,
            "localhost." to false,
            "192.168.1.5:8642" to false,
            "10.0.0.2" to false,
            "172.20.1.1" to false,
            "172.32.0.1" to true,
            "100.101.102.103" to false,
            "8.8.8.8" to true,
            "[::1]:8642" to false,
            "[2001:db8::1]" to true,
            "NAS.LAN:8642" to false,
            "router.lan." to false,
            "nas.home.arpa" to false,
            "pi.home.arpa." to false,
            "127.9.8.7" to false,
            "169.254.1.1" to false,
            "[fc00::1]" to false,
            "[febf::1]:8642" to false,
            "[fec0::1]" to true,
            "[::ffff:192.168.1.5]" to true,
            "gateway.example.ts.net" to true,
            "hermes_gw:8642" to false,
            "hermes_gw.local:8642" to false,
            "my_gw.example.com:8642" to true,
        )
        for ((hostPort, expected) in defaults) {
            assertEquals(hostPort, expected, defaultSecure(hostPort))
        }
    }

    @Test
    fun preservesThePermissionClassifierRules() {
        assertTrue(isLocalNetworkEndpoint("wss://gateway.example.ts.net/api/ws"))
        assertTrue(isLocalNetworkEndpoint("wss://[fec0::1]/api/ws"))
        assertFalse(isLocalNetworkEndpoint("ws://127.9.8.7/api/ws"))
        assertFalse(isLocalNetworkEndpoint("ws://localhost/api/ws"))
        assertFalse(isLocalNetworkEndpoint("ws://localhost./api/ws"))
        assertFalse(isLocalNetworkEndpoint("ws://[::1]:8642/api/ws"))
        assertFalse(isLocalNetworkEndpoint("ws://nas.lan:8642/api/ws"))
        assertTrue(isLocalNetworkEndpoint("ws://hermes_gw.local:8642/api/ws"))
        assertEquals("ssh://192.168.1.5", sshHostLocalNetworkUrl(" 192.168.1.5 "))
        assertEquals("ssh://[fe80::1]", sshHostLocalNetworkUrl("fe80::1"))
        assertEquals("ssh://[fe80::1]", sshHostLocalNetworkUrl("[fe80::1]"))
        assertNull(sshHostLocalNetworkUrl("   "))
    }

    @Test
    fun composesWebSocketEndpointsAndPreservesExplicitRootPath() {
        assertEquals("wss://home.example.com/api/ws", composeGatewayEndpoint(true, "home.example.com", "/api/ws"))
        assertEquals("ws://192.168.1.5:8642/api/ws", composeGatewayEndpoint(false, "192.168.1.5:8642", "/api/ws"))
        assertEquals("ws://[::1]:8642/custom/ws?k=v", composeGatewayEndpoint(false, "[::1]:8642", "/custom/ws?k=v"))

        assertEquals("/api/ws", normalizeGatewayApiPath(""))
        assertEquals("/api/ws?token=abc", normalizeGatewayApiPath("?token=abc"))
        assertEquals("/", normalizeGatewayApiPath("/"))
        assertEquals("/?token=abc", normalizeGatewayApiPath("/?token=abc"))
        assertEquals("/custom/ws", normalizeGatewayApiPath("custom/ws"))
    }

    @Test
    fun savedRootPathEndpointsRoundTripWithoutRewritingToDefaultPath() {
        for (saved in listOf(
            "wss://gateway.example/",
            "wss://gateway.example/?token=abc",
            "ws://192.168.1.5:8642/",
            "ws://192.168.1.5:8642/?token=a%2Bb",
            "wss://gateway.example/api/ws",
            "wss://gateway.example/custom/ws?k=v",
        )) {
            val state = DirectAddressState.initial(saved)
            assertEquals(saved, state.endpoint)
        }
        val rootState = DirectAddressState.initial("wss://gateway.example/")
        assertTrue(rootState.advancedExpanded)
        assertEquals("/", rootState.apiPath)
        assertEquals("wss://other.example/", rootState.onAddressChange("other.example").endpoint)

        val rootQueryState = DirectAddressState.initial("wss://gateway.example/?token=abc")
        assertTrue(rootQueryState.advancedExpanded)
        assertEquals("/?token=abc", rootQueryState.apiPath)
        assertEquals("wss://other.example/?token=abc", rootQueryState.onAddressChange("other.example").endpoint)

        // A bare origin saved without a trailing slash has root path `/` in Rust's Url parser.
        assertEquals("wss://gateway.example/", DirectAddressState.initial("wss://gateway.example").endpoint)
    }

    @Test
    fun resolveDirectAddressEnforcesSingleSchemePrecedenceAcrossAllCombinations() {
        val savedCases = listOf(
            null,
            "ws://192.168.1.5:8642/api/ws", // saved LAN default cleartext
            "wss://192.168.1.5:8642/api/ws", // saved LAN explicit TLS
            "wss://public.example/api/ws", // saved public TLS
            "ws://public.example/api/ws", // saved public explicit cleartext
        )
        val fieldCases = listOf(
            "192.168.1.6:8642" to Pair(null, false),
            "gateway.example.com" to Pair(null, true),
            "ws://192.168.1.6:8642/api/ws" to Pair(false, false),
            "wss://192.168.1.6:8642/api/ws" to Pair(true, false),
            "ws://gateway.example.com/api/ws" to Pair(false, true),
            "wss://gateway.example.com/api/ws" to Pair(true, true),
            "http://gateway.example.com/api/ws" to Pair(false, true),
            "https://192.168.1.6:8642/api/ws" to Pair(true, false),
            "hermes_gw:8642" to Pair(null, false),
            "my_gw.example.com:8642" to Pair(null, true),
        )
        val toggleCases = listOf(
            false to false,
            true to true,
            true to false,
        )

        for (saved in savedCases) {
            val savedParsed = saved?.let(::parseSavedGatewayEndpoint)
            val savedWasExplicitInsecure = savedParsed != null && savedParsed.secure == false && defaultSecure(savedParsed.hostPort)
            for ((field, fieldMeta) in fieldCases) {
                val (typedScheme, isPublic) = fieldMeta
                for ((toggled, toggleVal) in toggleCases) {
                    val resolved = resolveDirectAddress(
                        savedEndpoint = saved,
                        fieldText = field,
                        toggledThisSession = toggled,
                        toggleSecure = toggleVal,
                    )
                    val expectedSecure = when {
                        toggled -> toggleVal
                        typedScheme != null -> typedScheme
                        savedParsed?.secure == true -> true
                        savedWasExplicitInsecure -> false
                        else -> isPublic
                    }
                    val label = "saved=$saved field=$field toggled=$toggled($toggleVal)"
                    assertEquals(label, expectedSecure, resolved.secure)
                    assertEquals("warning $label", isPublic && !expectedSecure, resolved.insecurePublicHost)
                    // Invariant: a public host can never resolve to ws:// unless explicitly chosen insecure
                    // (session toggle off, explicit ws:///http:// typed, or already-saved insecure public gateway).
                    if (isPublic && !resolved.secure) {
                        assertTrue(
                            "Public host silently downgraded to ws:// for $label",
                            (toggled && !toggleVal) || typedScheme == false || savedWasExplicitInsecure,
                        )
                    }
                }
            }
        }

        // Mid-edit invalid authority keeps typed scheme stable instead of flickering.
        val midEdit = resolveDirectAddress(
            savedEndpoint = null,
            fieldText = "ws://gateway.example:",
            toggledThisSession = false,
            toggleSecure = true,
        )
        assertNull(midEdit.parsed)
        assertFalse(midEdit.secure)
        assertFalse(midEdit.insecurePublicHost)
    }

    @Test
    fun directAddressStatePreventsTlsDowngradeAcrossAllEditSequences() {
        // 1. Codex #1 / Agy #1: paste ws:// public -> warning shown -> toggle ON -> edit port keeps wss://.
        val pastedPublicWs = DirectAddressState.initial(null).onAddressChange("ws://gateway.example/api/ws")
        assertFalse(pastedPublicWs.secure)
        assertTrue(pastedPublicWs.insecurePublicHost)
        assertEquals("ws://gateway.example/api/ws", pastedPublicWs.endpoint)
        val toggledOn = pastedPublicWs.onSecureChange(true)
        assertTrue(toggledOn.secure)
        assertFalse(toggledOn.insecurePublicHost)
        assertEquals("wss://gateway.example/api/ws", toggledOn.endpoint)
        val editedPort = toggledOn.onAddressChange("ws://gateway.example:8643/api/ws")
        assertTrue(editedPort.secure)
        assertFalse(editedPort.insecurePublicHost)
        assertEquals("wss://gateway.example:8643/api/ws", editedPort.endpoint)

        // 2. Agy #1 LAN & reverse cases: explicit toggle persists across host typo edits on scheme-prefixed URLs.
        val lanToggledOn = DirectAddressState.initial(null)
            .onAddressChange("http://192.168.1.5:8642/api/ws")
            .onSecureChange(true)
            .onAddressChange("http://192.168.1.6:8642/api/ws")
        assertTrue(lanToggledOn.secure)
        assertEquals("wss://192.168.1.6:8642/api/ws", lanToggledOn.endpoint)

        val publicToggledOff = DirectAddressState.initial(null)
            .onAddressChange("https://203.0.113.7/custom/ws")
            .onSecureChange(false)
            .onAddressChange("https://203.0.113.8/custom/ws")
        assertFalse(publicToggledOff.secure)
        assertTrue(publicToggledOff.insecurePublicHost)
        assertEquals("ws://203.0.113.8/custom/ws", publicToggledOff.endpoint)

        // 3. Paste wss:// -> replace with bare LAN address:
        //    - New gateway falls back to LAN default (ws://) when switch was never toggled.
        val newPasteThenLan = DirectAddressState.initial(null)
            .onAddressChange("wss://public.example/api/ws")
            .onAddressChange("192.168.1.5:8642")
        assertFalse(newPasteThenLan.secure)
        assertFalse(newPasteThenLan.insecurePublicHost)
        assertEquals("ws://192.168.1.5:8642/api/ws", newPasteThenLan.endpoint)
        //    - Saved wss:// gateway keeps wss:// even after pasting another wss:// and replacing with bare LAN.
        val savedPasteThenLan = DirectAddressState.initial("wss://public.example/api/ws")
            .onAddressChange("wss://other.example/api/ws")
            .onAddressChange("192.168.1.5:8642")
        assertTrue(savedPasteThenLan.secure)
        assertEquals("wss://192.168.1.5:8642/api/ws", savedPasteThenLan.endpoint)

        // 4. Claude #1: saved ws:// LAN gateway edited to a public host upgrades to wss:// (never cleartext).
        val fromLanCleartext = DirectAddressState.initial("ws://192.168.1.5:8642/api/ws")
        assertFalse(fromLanCleartext.secure)
        assertFalse(fromLanCleartext.advancedExpanded)
        assertFalse(fromLanCleartext.insecurePublicHost)
        val lanToPublic = fromLanCleartext.onAddressChange("gateway.example.com")
        assertTrue(lanToPublic.secure)
        assertFalse(lanToPublic.insecurePublicHost)
        assertEquals("wss://gateway.example.com/api/ws", lanToPublic.endpoint)
        //    - Editing saved ws:// LAN to another LAN keeps ws://.
        val lanToLan = fromLanCleartext.onAddressChange("192.168.1.6:8642")
        assertFalse(lanToLan.secure)
        assertEquals("ws://192.168.1.6:8642/api/ws", lanToLan.endpoint)

        // 5. Saved wss:// public host -> host-only edits (to public or LAN) preserve wss://.
        val fromSecurePublic = DirectAddressState.initial("wss://public.example/api/ws")
        assertTrue(fromSecurePublic.secure)
        assertFalse(fromSecurePublic.advancedExpanded)
        assertEquals("wss://other.example/api/ws", fromSecurePublic.onAddressChange("other.example").endpoint)
        val editedToLan = fromSecurePublic.onAddressChange("192.168.1.5:8642")
        assertTrue(editedToLan.secure)
        assertEquals("wss://192.168.1.5:8642/api/ws", editedToLan.endpoint)
        // Pasting an explicit ws:// URL adopts cleartext; toggling back on restores wss://.
        val pastedWs = editedToLan.onAddressChange("ws://192.168.1.5:8642/api/ws")
        assertFalse(pastedWs.secure)
        assertEquals("ws://192.168.1.5:8642/api/ws", pastedWs.endpoint)
        assertEquals("wss://192.168.1.5:8642/api/ws", pastedWs.onSecureChange(true).endpoint)

        // 6. Saved explicit ws:// public gateway: keeps ws:// (with warning), pasting wss:// adopts TLS, toggle overrides.
        val fromPublicCleartext = DirectAddressState.initial("ws://public.example/api/ws")
        assertFalse(fromPublicCleartext.secure)
        assertTrue(fromPublicCleartext.advancedExpanded)
        assertTrue(fromPublicCleartext.insecurePublicHost)
        assertEquals("ws://other.example/api/ws", fromPublicCleartext.onAddressChange("other.example").endpoint)
        val pastedWss = fromPublicCleartext.onAddressChange("wss://secure.example/api/ws")
        assertTrue(pastedWss.secure)
        assertFalse(pastedWss.insecurePublicHost)
        assertEquals("wss://secure.example/api/ws", pastedWss.endpoint)
        val toggledOff = pastedWss.onSecureChange(false)
        assertFalse(toggledOff.secure)
        assertTrue(toggledOff.insecurePublicHost)
        assertEquals("ws://secure.example/api/ws", toggledOff.endpoint)

        // 7. Claude #2: saved underscore hostname round-trips cleanly.
        val savedUnderscore = DirectAddressState.initial("ws://hermes_gw:8642/api/ws")
        assertEquals("hermes_gw:8642", savedUnderscore.address)
        assertEquals("ws://hermes_gw:8642/api/ws", savedUnderscore.endpoint)
        assertFalse(savedUnderscore.insecurePublicHost)
    }

    @Test
    fun sshEndpointHelpersExtractAndComposePathsCleanly() {
        assertEquals("", sshApiPathFromEndpoint(null))
        assertEquals("", sshApiPathFromEndpoint("ws://127.0.0.1:8642/api/ws"))
        assertEquals("/custom/ws?x=1", sshApiPathFromEndpoint("ws://127.0.0.1:9000/custom/ws?x=1", 9000u))
        // Not rebuildable from the path alone: kept whole so an unchanged save keeps it.
        for ((saved, port) in listOf(
            "ws://127.0.0.1:9000/custom/ws?x=1" to null,
            "ws://127.0.0.1:9000/api/ws" to 8642.toUShort(),
            "ws://10.0.0.7:8642/api/ws" to null,
            "wss://127.0.0.1:8642/api/ws" to null,
        )) {
            val field = sshApiPathFromEndpoint(saved, port)
            assertEquals(saved, field)
            assertEquals(saved, composeSshGatewayEndpoint(field, port))
        }
        assertEquals("/", sshApiPathFromEndpoint("ws://127.0.0.1:8642/"))
        assertEquals("", sshApiPathFromEndpoint("/api/ws"))
        assertEquals("/custom/ws", sshApiPathFromEndpoint("/custom/ws"))

        assertEquals("", composeSshGatewayEndpoint("", null))
        assertEquals("", composeSshGatewayEndpoint("   ", 9000u))
        assertEquals("ws://127.0.0.1:8642/api/ws", composeSshGatewayEndpoint("/api/ws", null))
        assertEquals("ws://127.0.0.1:9000/custom/ws?x=1", composeSshGatewayEndpoint("/custom/ws?x=1", 9000u))
        assertEquals("ws://127.0.0.1:8642/", composeSshGatewayEndpoint("/", null))
        assertEquals("ws://127.0.0.1:8642/custom/ws", composeSshGatewayEndpoint("custom/ws", null))
        assertEquals("ws://127.0.0.1:8642/api/ws", composeSshGatewayEndpoint("ws://127.0.0.1:8642/api/ws", null))
    }
}
