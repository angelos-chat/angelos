package tech.route.angelos.android.model

import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.P2pInviteErrorKind
import tech.route.angelos.android.core.P2pPairingInputException
import tech.route.angelos.android.core.P2pRedeemListener
import tech.route.angelos.android.core.P2pRedeemStage
import tech.route.angelos.android.core.parseP2pInviteAt
import tech.route.angelos.android.core.parseP2pPairLink
import tech.route.angelos.android.core.parseP2pPairLinkAt
import tech.route.angelos.android.core.parseP2pPairingInput
import tech.route.angelos.android.core.parseP2pPairingInputAt
import java.io.File
import java.nio.file.Files
import java.security.MessageDigest
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/**
 * Runs the canonical `p2p-pairing-link-vectors.json` golden vectors through the real generated
 * UniFFI Kotlin bindings (`parseP2pPairingInput(_At)`, `parseP2pPairLink(_At)`).
 */
class P2pPairingInputTest {
    companion object {
        private const val EXPECTED_VECTORS_SHA256 =
            "9871d43d643f0f2b8b034c636d994df6dec82f2cbc751abc71d83adad029ad39"
        private const val FIXED_NOW_SECS: ULong = 1_800_000_000UL
        private const val MAX_INPUT_BYTES = 16_384
    }

    private fun locateVectorsFile(): File {
        val candidates = listOf(
            File("../../../core/tests/fixtures/p2p-pairing-link-vectors.json").canonicalFile,
            File("core/tests/fixtures/p2p-pairing-link-vectors.json").canonicalFile,
        )
        return candidates.firstOrNull { it.isFile }
            ?: error("Could not locate p2p-pairing-link-vectors.json; searched: ${candidates.joinToString()}")
    }

    private fun sha256Hex(bytes: ByteArray): String =
        MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }

    private fun inviteKindString(kind: P2pInviteErrorKind): String = when (kind) {
        P2pInviteErrorKind.TOO_LONG -> "too_long"
        P2pInviteErrorKind.BAD_PREFIX -> "bad_prefix"
        P2pInviteErrorKind.BAD_FORMAT -> "bad_format"
        P2pInviteErrorKind.BAD_CHECKSUM -> "bad_checksum"
        P2pInviteErrorKind.BAD_ENCODING -> "bad_encoding"
        P2pInviteErrorKind.BAD_JSON -> "bad_json"
        P2pInviteErrorKind.DUPLICATE_KEY -> "duplicate_key"
        P2pInviteErrorKind.UNSUPPORTED_VERSION -> "unsupported_version"
        P2pInviteErrorKind.BAD_FIELD -> "bad_field"
    }

    private fun errorCodeString(error: P2pPairingInputException): String = when (error) {
        is P2pPairingInputException.NotHermes -> "not_hermes"
        is P2pPairingInputException.MalformedLink -> "malformed_link"
        is P2pPairingInputException.UnsupportedLink -> "unsupported_link"
        is P2pPairingInputException.TooLong -> "too_long"
        is P2pPairingInputException.Invite -> "invite:${inviteKindString(error.kind)}"
    }

    private fun trimOuterAsciiWhitespace(text: String): String {
        fun isAsciiWs(c: Char): Boolean =
            c == ' ' || c == '\t' || c == '\n' || c == '\u000B' || c == '\u000C' || c == '\r'
        var start = 0
        var end = text.length
        while (start < end && isAsciiWs(text[start])) start++
        while (end > start && isAsciiWs(text[end - 1])) end--
        return text.substring(start, end)
    }

    private fun invitePayloadBody(canonicalCode: String): String {
        val prefix = "hermes-p2p-v1:"
        val dot = canonicalCode.lastIndexOf('.')
        if (!canonicalCode.startsWith(prefix) || dot <= prefix.length) return canonicalCode
        return canonicalCode.substring(prefix.length, dot)
    }

    @Suppress("UNCHECKED_CAST")
    @Test(timeout = 20_000)
    fun pairingLinkGoldenVectorsThroughGeneratedBindings() {
        val file = locateVectorsFile()
        val rawBytes = file.readBytes()
        assertEquals(
            "core/tests/fixtures/p2p-pairing-link-vectors.json sha256 drifted",
            EXPECTED_VECTORS_SHA256,
            sha256Hex(rawBytes),
        )

        val root = SettingsJson.parse(rawBytes.toString(Charsets.UTF_8)) as Map<String, Any?>
        assertEquals(1L, root["version"])

        val valid = root["valid"] as List<Map<String, Any?>>
        val invalid = root["invalid"] as List<Map<String, Any?>>
        assertTrue("valid vectors must not be empty", valid.isNotEmpty())
        assertTrue("invalid vectors must not be empty", invalid.isNotEmpty())

        val seenNames = HashSet<String>()
        for (entry in valid + invalid) {
            val name = entry["name"] as String
            assertTrue("vector name must not be empty", name.isNotEmpty())
            assertTrue("duplicate vector name: $name", seenNames.add(name))
        }

        // Valid vectors
        var firstLinkInput: String? = null
        for (vec in valid) {
            val name = vec["name"] as String
            val input = vec["input"] as String
            val wantCanonical = vec["canonical_code"] as String
            val wantFromLink = vec["from_link"] as Boolean

            val parsed = parseP2pPairingInputAt(input, FIXED_NOW_SECS)
            assertEquals("$name: secret.reveal()", wantCanonical, parsed.secret.reveal())
            assertEquals("$name: fromLink", wantFromLink, parsed.fromLink)

            // Neither P2pPairingInput.toString() nor P2pInviteSecret.toString() may leak the code
            // or invite payload body (even via Kotlin data class toString / string interpolation).
            val payloadBody = invitePayloadBody(wantCanonical)
            val parsedStr = parsed.toString()
            val parsedInterp = "$parsed"
            val secretStr = parsed.secret.toString()
            val secretInterp = "${parsed.secret}"
            for ((label, rendered) in listOf(
                "parsed.toString()" to parsedStr,
                "interpolated parsed" to parsedInterp,
                "secret.toString()" to secretStr,
                "interpolated secret" to secretInterp,
            )) {
                assertTrue("$name: $label missing redaction marker: $rendered", "<redacted>" in rendered)
                assertFalse("$name: $label leaked canonicalCode", wantCanonical in rendered)
                assertFalse("$name: $label leaked invite payload", payloadBody in rendered)
            }

            val wall = parseP2pPairingInput(input)
            assertEquals("$name: wall secret.reveal()", wantCanonical, wall.secret.reveal())
            assertEquals("$name: wall fromLink", wantFromLink, wall.fromLink)

            val rawPreview = parseP2pInviteAt(wantCanonical, FIXED_NOW_SECS)
            assertEquals("$name: preview(link) must equal preview(raw)", rawPreview, parsed.preview)

            if (wantFromLink) {
                assertFalse(
                    "$name: valid link vector must not declare link_only_error",
                    "link_only_error" in vec,
                )
                if (firstLinkInput == null) firstLinkInput = input
                val linkOnly = parseP2pPairLinkAt(input, FIXED_NOW_SECS)
                assertEquals("$name: parseP2pPairLinkAt secret mismatch", parsed.secret.reveal(), linkOnly.secret.reveal())
                assertEquals("$name: parseP2pPairLinkAt preview mismatch", parsed.preview, linkOnly.preview)
                assertEquals("$name: parseP2pPairLinkAt fromLink mismatch", parsed.fromLink, linkOnly.fromLink)
                val linkWall = parseP2pPairLink(input)
                assertEquals(wantCanonical, linkWall.secret.reveal())
                assertTrue(linkWall.fromLink)
            } else {
                val wantLinkOnly = vec["link_only_error"] as? String
                assertEquals("$name: raw vector must declare link_only_error", "not_hermes", wantLinkOnly)
                try {
                    parseP2pPairLinkAt(input, FIXED_NOW_SECS)
                    fail("$name: raw code must be rejected by parseP2pPairLinkAt")
                } catch (e: P2pPairingInputException) {
                    assertEquals("$name: expected $wantLinkOnly", wantLinkOnly, errorCodeString(e))
                }
            }
        }

        // Invalid vectors
        for (vec in invalid) {
            val name = vec["name"] as String
            val input = vec["input"] as String
            val wantErr = vec["error"] as String

            try {
                parseP2pPairingInputAt(input, FIXED_NOW_SECS)
                fail("$name: invalid vector unexpectedly passed parseP2pPairingInputAt")
            } catch (e: P2pPairingInputException) {
                assertEquals(
                    "$name: expected $wantErr, got ${errorCodeString(e)} (${e.message})",
                    wantErr,
                    errorCodeString(e),
                )
                val msg = e.message.orEmpty()
                assertTrue("$name: error message must not be empty", msg.isNotEmpty())
                assertEquals("$name: formatUserError mismatch", msg, formatUserError(e))
                assertFalse("$name: message leaked invite prefix", "hermes-p2p-v1:" in msg)
                assertFalse("$name: message leaked link prefix", "hermes-p2p://" in msg)
                if (input.length >= 16) {
                    assertFalse("$name: message echoed input", input.take(16) in msg)
                }
                if (wantErr == "unsupported_link") {
                    assertTrue(
                        "$name: unsupported_link must advise updating Angelos: $msg",
                        "update angelos" in msg.lowercase(),
                    )
                }
            }

            val trimmed = trimOuterAsciiWhitespace(input)
            val isRawInnerInvite =
                trimmed.toByteArray(Charsets.UTF_8).size <= MAX_INPUT_BYTES &&
                    trimmed.startsWith("hermes-p2p-v1:")
            val linkOnlyOverride = vec["link_only_error"] as? String
            if (isRawInnerInvite) {
                assertEquals("$name: raw invalid vector must declare link_only_error", "not_hermes", linkOnlyOverride)
            } else {
                assertEquals("$name: non-raw invalid vector must not declare link_only_error", null, linkOnlyOverride)
            }
            val expectedLinkErr = linkOnlyOverride ?: wantErr
            try {
                parseP2pPairLinkAt(input, FIXED_NOW_SECS)
                fail("$name: invalid vector unexpectedly passed parseP2pPairLinkAt")
            } catch (e: P2pPairingInputException) {
                assertEquals(
                    "$name: parseP2pPairLinkAt expected $expectedLinkErr",
                    expectedLinkErr,
                    errorCodeString(e),
                )
            }
        }

        // Clock-skew expiry boundary via parseP2pPairLinkAt
        val linkInput = requireNotNull(firstLinkInput)
        val parsedLink = parseP2pPairLinkAt(linkInput, FIXED_NOW_SECS)
        val preview = parsedLink.preview
        assertFalse(parseP2pPairLinkAt(linkInput, preview.expiresAt + 60UL).preview.likelyExpired)
        assertTrue(parseP2pPairLinkAt(linkInput, preview.expiresAt + 61UL).preview.likelyExpired)

        // Opaque P2pInviteSecret passes directly into redeemP2pInviteSecret over UniFFI without
        // revealing the bearer string: with no P2P transport attached it validates the secret and
        // fails at the transport check (`Unavailable`), never `InvalidConfig`.
        val tempDir = Files.createTempDirectory("hermes-pairing-secret-redeem-").toFile()
        try {
            val manager = MultiGatewayManager(tempDir.absolutePath)
            val client = HermesClient(manager)
            val listener = object : P2pRedeemListener {
                override fun onStage(stage: P2pRedeemStage) {}
            }
            try {
                runBlocking {
                    client.redeemP2pInviteSecret(
                        secret = parsedLink.secret,
                        gatewayName = null,
                        operatorName = "Victor",
                        makeActive = false,
                        timeoutMs = 5_000UL,
                        listener = listener,
                    )
                }
                fail("expected Unavailable when no P2P transport is attached")
            } catch (_: HermesException.Unavailable) {
                // Expected: secret validated cleanly on the Rust side before transport check.
            }
        } finally {
            tempDir.deleteRecursively()
        }
    }
}
