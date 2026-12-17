package tech.route.angelos.android.model

import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.P2pInviteSecret
import tech.route.angelos.android.core.P2pRedeemListener
import tech.route.angelos.android.core.P2pRedeemOutcome
import tech.route.angelos.android.core.P2pRedeemStage
import tech.route.angelos.android.core.SecretStore
import tech.route.angelos.android.core.parseP2pPairLink
import tech.route.angelos.android.core.parseP2pPairingInput
import java.io.File
import java.nio.file.Files
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class P2pPairingInboxAndFormTest {
    private fun fixtureLink(name: String): String {
        val candidates = listOf(
            File("../../../core/tests/fixtures/qr/$name.link.txt").canonicalFile,
            File("core/tests/fixtures/qr/$name.link.txt").canonicalFile,
        )
        val file = candidates.firstOrNull { it.isFile }
            ?: error("Could not locate fixture $name.link.txt")
        return file.readText().trim()
    }

    private fun extractPayloadBody(link: String): String {
        val code = link.substringAfter("code=")
        val prefix = "hermes-p2p-v1:"
        val dot = code.lastIndexOf('.')
        return code.substring(prefix.length, dot)
    }

    @Test(timeout = 15_000)
    fun inboxOneShotConsumeExpiryDedupAndSingleSlotOverwrite() {
        var nowMs = 1_000L
        val inbox = P2pPairingInbox(ttlMs = 600_000L, clockMs = { nowMs })
        val linkA = fixtureLink("minimal")
        val linkB = fixtureLink("bootstrap")
        val payloadA = extractPayloadBody(linkA)

        assertNull(inbox.pendingToken.value)
        assertFalse(inbox.hasUnexpiredPending())

        // Submit linkA -> valid, single-shot consume
        val tokenA1 = inbox.submitExternalLink(linkA)
        assertEquals(tokenA1, inbox.pendingToken.value)
        assertTrue(inbox.hasUnexpiredPending())

        // Duplicate delivery of the exact same invite deduplicates without changing token
        val tokenA2 = inbox.submitExternalLink(linkA)
        assertEquals(tokenA1, tokenA2)

        // Wrong expected token does not consume
        assertNull(inbox.consume(expectedToken = tokenA1 + 99))
        assertEquals(tokenA1, inbox.pendingToken.value)

        // Inbox toString never leaks the secret or payload
        val inboxStr = inbox.toString()
        assertFalse(payloadA in inboxStr)
        assertFalse(linkA in inboxStr)

        // One-shot consume returns Valid and clears slot
        val consumed = inbox.consume(expectedToken = tokenA1)
        assertTrue(consumed is P2pPairingInboxItem.Valid)
        val validItem = consumed as P2pPairingInboxItem.Valid
        assertTrue(validItem.input.fromLink)
        assertNull(inbox.pendingToken.value)
        assertFalse(inbox.hasUnexpiredPending())
        assertNull(inbox.consume())

        // Item toString is redacted
        val itemStr = validItem.toString()
        assertTrue("<redacted>" in itemStr)
        assertFalse(payloadA in itemStr)
        assertFalse(linkA in itemStr)

        // Single-slot overwrite when a different link arrives before consumption
        val token1 = inbox.submitExternalLink(linkA)
        val token2 = inbox.submitExternalLink(linkB)
        assertNotEquals(token1, token2)
        assertEquals(token2, inbox.pendingToken.value)
        val consumedB = inbox.consume() as P2pPairingInboxItem.Valid
        assertEquals(parseP2pPairLink(linkB).preview.inviteId, consumedB.input.preview.inviteId)

        // Expiry at TTL boundary
        val tokenExp = inbox.submitExternalLink(linkA)
        nowMs += 599_999L
        assertTrue(inbox.hasUnexpiredPending())
        nowMs += 1L // exactly ttlMs elapsed -> expired
        assertFalse(inbox.hasUnexpiredPending())
        assertNull(inbox.pendingToken.value)
        assertNull(inbox.consume(expectedToken = tokenExp))
    }

    @Test(timeout = 15_000)
    fun inboxRoutesInvalidExternalLinksWithFixedNonEchoingMessages() {
        val inbox = P2pPairingInbox()
        val rawCode = fixtureLink("minimal").substringAfter("code=")

        // Raw code rejected by strict parse_p2p_pair_link
        inbox.submitExternalLink(rawCode)
        val rawErr = inbox.consume() as P2pPairingInboxItem.Invalid
        assertFalse("hermes-p2p-v1:" in rawErr.message)
        assertFalse(extractPayloadBody(fixtureLink("minimal")) in rawErr.message)

        // Unknown host -> unsupported_link ("Update Angelos")
        inbox.submitExternalLink("hermes-p2p://v2pair?code=$rawCode")
        val unsupported = inbox.consume() as P2pPairingInboxItem.Invalid
        assertTrue("update angelos" in unsupported.message.lowercase())
        assertFalse(extractPayloadBody(fixtureLink("minimal")) in unsupported.message)

        // Malformed link (fragment)
        inbox.submitExternalLink("${fixtureLink("minimal")}#frag")
        val malformed = inbox.consume() as P2pPairingInboxItem.Invalid
        assertTrue(malformed.message.isNotBlank())
        assertFalse("#frag" in malformed.message)
        assertFalse(extractPayloadBody(fixtureLink("minimal")) in malformed.message)
    }

    @Test(timeout = 15_000)
    fun formStateMachineUnifiesPasteScanImageAndLinkAndEnforcesD3() {
        val linkBootstrap = fixtureLink("bootstrap")
        val rawBootstrap = linkBootstrap.substringAfter("code=")
        val linkMinimal = fixtureLink("minimal")
        val payloadBootstrap = extractPayloadBody(linkBootstrap)
        val payloadMinimal = extractPayloadBody(linkMinimal)

        // 1. Paste raw code vs paste link produce the exact same preview and no external-link banner
        val pastedRaw = P2pPairingFormState.initial(defaultMakeActive = true).onPasteTextChanged(
            text = rawBootstrap,
            hasOtherGateways = false,
            defaultMakeActive = true,
        )
        val pastedLink = P2pPairingFormState.initial(defaultMakeActive = true).onPasteTextChanged(
            text = linkBootstrap,
            hasOtherGateways = false,
            defaultMakeActive = true,
        )
        assertTrue(pastedRaw.canPair)
        assertTrue(pastedLink.canPair)
        assertEquals(pastedRaw.activeCandidate!!.preview, pastedLink.activeCandidate!!.preview)
        assertFalse(pastedRaw.showExternalLinkBanner)
        assertFalse(pastedLink.showExternalLinkBanner)
        assertEquals(P2pPairingSource.Paste, pastedLink.activeCandidate.source)

        // Form toString NEVER leaks pastedText or secret
        val pastedStr = pastedRaw.toString()
        assertFalse(rawBootstrap in pastedStr)
        assertFalse(payloadBootstrap in pastedStr)
        assertTrue("<redacted>" in pastedStr)

        // 2. Scan and Image never populate pasteText and never show external-link banner
        val scanned = P2pPairingFormState.initial(defaultMakeActive = true).onStructuredInput(
            input = parseP2pPairingInput(linkBootstrap),
            source = P2pPairingSource.Scan,
            isPairingInProgress = false,
            hasOtherGateways = true,
            defaultMakeActive = true,
        )
        assertTrue(scanned.canPair)
        assertEquals("", scanned.pasteText)
        assertFalse(scanned.showExternalLinkBanner)
        assertTrue(scanned.makeActive)

        val fromImage = P2pPairingFormState.initial(defaultMakeActive = false).onStructuredInput(
            input = parseP2pPairingInput(linkBootstrap),
            source = P2pPairingSource.Image,
            isPairingInProgress = false,
            hasOtherGateways = true,
            defaultMakeActive = false,
        )
        assertTrue(fromImage.canPair)
        assertEquals("", fromImage.pasteText)
        assertFalse(fromImage.showExternalLinkBanner)
        assertEquals(scanned.activeCandidate!!.preview, fromImage.activeCandidate!!.preview)

        // 3. External link with other gateways -> banner ON, makeActive defaults OFF (even if defaultMakeActive=true)
        val extWithOthers = P2pPairingFormState.initial(defaultMakeActive = true).onInboxItem(
            item = P2pPairingInboxItem.Valid(parseP2pPairLink(linkBootstrap)),
            isPairingInProgress = false,
            hasOtherGateways = true,
            defaultMakeActive = true,
        )
        assertTrue(extWithOthers.canPair)
        assertTrue(extWithOthers.showExternalLinkBanner)
        assertFalse("makeActive must default OFF for external links when other gateways exist", extWithOthers.makeActive)
        assertEquals("", extWithOthers.pasteText)

        // External link as first gateway (no other gateways) -> banner ON, makeActive defaults ON
        val extFirst = P2pPairingFormState.initial(defaultMakeActive = true).onInboxItem(
            item = P2pPairingInboxItem.Valid(parseP2pPairLink(linkBootstrap)),
            isPairingInProgress = false,
            hasOtherGateways = false,
            defaultMakeActive = true,
        )
        assertTrue(extFirst.showExternalLinkBanner)
        assertTrue(extFirst.makeActive)

        // 4. Deduplication: delivering the exact same invite again leaves active candidate intact with no replacement banner
        val bootstrapInviteId = extWithOthers.activeCandidate!!.preview.inviteId
        val afterDup = extWithOthers.onInboxItem(
            item = P2pPairingInboxItem.Valid(parseP2pPairLink(linkBootstrap)),
            isPairingInProgress = false,
            hasOtherGateways = true,
            defaultMakeActive = true,
        )
        assertEquals(bootstrapInviteId, afterDup.activeCandidate!!.preview.inviteId)
        assertNull(afterDup.pendingReplacement)

        // 5. Non-silent replacement: a DIFFERENT link never overwrites the candidate under an enabled Pair button
        val staged = extWithOthers.onInboxItem(
            item = P2pPairingInboxItem.Valid(parseP2pPairLink(linkMinimal)),
            isPairingInProgress = false,
            hasOtherGateways = true,
            defaultMakeActive = true,
        )
        assertEquals(
            "active candidate must remain bootstrap until user explicitly confirms replacement",
            bootstrapInviteId,
            staged.activeCandidate!!.preview.inviteId,
        )
        assertTrue(staged.pendingReplacement is P2pPendingReplacement.Candidate)
        assertFalse(payloadBootstrap in staged.toString())
        assertFalse(payloadMinimal in staged.toString())

        // Dismiss keeps original
        val kept = staged.dismissPendingReplacement()
        assertNull(kept.pendingReplacement)
        assertEquals(bootstrapInviteId, kept.activeCandidate!!.preview.inviteId)

        // Confirm replaces cleanly and preserves makeActive default OFF for external link with other gateways
        val replaced = staged.confirmPendingReplacement(hasOtherGateways = true, defaultMakeActive = true)
        assertNull(replaced.pendingReplacement)
        assertEquals(parseP2pPairLink(linkMinimal).preview.inviteId, replaced.activeCandidate!!.preview.inviteId)
        assertTrue(replaced.showExternalLinkBanner)
        assertFalse(replaced.makeActive)

        // 6. Pairing in progress blocks replacement and shows busyNotice
        val whileBusy = extWithOthers.onInboxItem(
            item = P2pPairingInboxItem.Valid(parseP2pPairLink(linkMinimal)),
            isPairingInProgress = true,
            hasOtherGateways = true,
            defaultMakeActive = true,
        )
        assertEquals(bootstrapInviteId, whileBusy.activeCandidate!!.preview.inviteId)
        assertNull(whileBusy.pendingReplacement)
        assertNotNull(whileBusy.busyNotice)

        // 7. Invalid external link does not clear an already-active candidate
        val invalidWhileActive = extWithOthers.onInboxItem(
            item = P2pPairingInboxItem.Invalid("Bad link."),
            isPairingInProgress = false,
            hasOtherGateways = true,
            defaultMakeActive = true,
        )
        assertEquals(bootstrapInviteId, invalidWhileActive.activeCandidate!!.preview.inviteId)
        assertEquals(P2pPendingReplacement.InvalidLink("Bad link."), invalidWhileActive.pendingReplacement)
    }

    @Test(timeout = 15_000)
    fun externalLinkAlwaysResetsMakeActiveOffAfterPasteToggleAndClearOrBreak() {
        val rawBootstrap = fixtureLink("bootstrap").substringAfter("code=")
        val linkMinimal = fixtureLink("minimal")
        val minimalHint = parseP2pPairLink(linkMinimal).preview.nameHint.orEmpty()

        // Case 1: paste invite A -> toggle makeActive ON + type custom name -> clear text (backspace) ->
        // external link B arrives while other gateways exist -> makeActive MUST be OFF, while the user's
        // typed Server name stays preserved (D7/D8: visible top-level field is never overwritten by an invite).
        val pastedA = P2pPairingFormState.initial(defaultMakeActive = false)
            .onPasteTextChanged(rawBootstrap, hasOtherGateways = true, defaultMakeActive = false)
            .onMakeActiveChanged(true)
            .onGatewayNameChanged("Custom Name")
        assertTrue(pastedA.makeActive)
        assertTrue(pastedA.makeActiveEditedByUser)
        assertTrue(pastedA.nameEditedByUser)

        val clearedByBackspace = pastedA.onPasteTextChanged("", hasOtherGateways = true, defaultMakeActive = false)
        assertNull(clearedByBackspace.activeCandidate)
        assertFalse("backspacing pasted text must reset makeActiveEditedByUser", clearedByBackspace.makeActiveEditedByUser)
        assertTrue("user-typed server name remains protected across invite clear", clearedByBackspace.nameEditedByUser)
        assertFalse(clearedByBackspace.makeActive)
        assertEquals("Custom Name", clearedByBackspace.gatewayName)

        val extAfterClear = clearedByBackspace.onInboxItem(
            item = P2pPairingInboxItem.Valid(parseP2pPairLink(linkMinimal)),
            isPairingInProgress = false,
            hasOtherGateways = true,
            defaultMakeActive = true,
        )
        assertTrue(extAfterClear.showExternalLinkBanner)
        assertFalse("external link must default makeActive OFF when other gateways exist", extAfterClear.makeActive)
        assertFalse(extAfterClear.makeActiveEditedByUser)
        assertEquals("Custom Name", extAfterClear.gatewayName)

        // Case 2: paste invite A -> toggle makeActive ON + type custom name -> break pasted text ->
        // external link B arrives while other gateways exist -> makeActive MUST be OFF and custom name preserved.
        val brokenPaste = pastedA.onPasteTextChanged("hermes-p2p-v1:broken", hasOtherGateways = true, defaultMakeActive = false)
        assertNull(brokenPaste.activeCandidate)
        assertNotNull(brokenPaste.inputError)
        assertFalse(brokenPaste.makeActiveEditedByUser)
        assertTrue(brokenPaste.nameEditedByUser)

        val extAfterBreak = brokenPaste.onInboxItem(
            item = P2pPairingInboxItem.Valid(parseP2pPairLink(linkMinimal)),
            isPairingInProgress = false,
            hasOtherGateways = true,
            defaultMakeActive = true,
        )
        assertTrue(extAfterBreak.showExternalLinkBanner)
        assertFalse("external link after broken paste must default makeActive OFF", extAfterBreak.makeActive)
        assertEquals("Custom Name", extAfterBreak.gatewayName)

        // Untouched (never manually edited) name clears on invite clear and adopts the new invite's hint.
        val untouched = P2pPairingFormState.initial(defaultMakeActive = false)
            .onPasteTextChanged(rawBootstrap, hasOtherGateways = true, defaultMakeActive = false)
        assertFalse(untouched.nameEditedByUser)
        val untouchedCleared = untouched.onPasteTextChanged("", hasOtherGateways = true, defaultMakeActive = false)
        assertEquals("", untouchedCleared.gatewayName)
        val untouchedNext = untouchedCleared.onInboxItem(
            item = P2pPairingInboxItem.Valid(parseP2pPairLink(linkMinimal)),
            isPairingInProgress = false,
            hasOtherGateways = true,
            defaultMakeActive = true,
        )
        assertEquals(minimalHint, untouchedNext.gatewayName)

        // Case 3: unexpected non-P2pPairingInputException throwable in onPasteTextChanged maps to fixed fallback.
        val fallbackMsg = "Localized invalid input."
        val unexpectedErr = P2pPairingFormState.initial(defaultMakeActive = false).onPasteTextChanged(
            text = "sensitive-token-secret",
            hasOtherGateways = true,
            defaultMakeActive = false,
            parser = { throw IllegalStateException("echo sensitive-token-secret") },
            fallbackErrorMessage = fallbackMsg,
        )
        assertNull(unexpectedErr.activeCandidate)
        assertEquals(fallbackMsg, unexpectedErr.inputError)
        assertFalse("sensitive-token-secret" in unexpectedErr.inputError.orEmpty())
    }

    @Test(timeout = 15_000)
    fun syncGatewayDefaultsResetsExternalLinkMakeActiveWhenGatewaysLoadAfterColdLaunch() {
        val link = fixtureLink("bootstrap")
        // Initial cold-launch state before gateways finish loading: hasOtherGateways=false -> makeActive=true.
        val coldLoaded = P2pPairingFormState.initial(defaultMakeActive = true).onInboxItem(
            item = P2pPairingInboxItem.Valid(parseP2pPairLink(link)),
            isPairingInProgress = false,
            hasOtherGateways = false,
            defaultMakeActive = true,
        )
        assertTrue(coldLoaded.makeActive)
        assertFalse(coldLoaded.makeActiveEditedByUser)

        // Once registry emits existing gateways, syncGatewayDefaults flips external link makeActive OFF.
        val synced = coldLoaded.syncGatewayDefaults(hasOtherGateways = true, defaultMakeActive = false)
        assertFalse(synced.makeActive)

        // Explicit user toggle on the active candidate is preserved by subsequent syncs.
        val userToggled = synced.onMakeActiveChanged(true)
        val afterUserSync = userToggled.syncGatewayDefaults(hasOtherGateways = true, defaultMakeActive = false)
        assertTrue(afterUserSync.makeActive)
    }

    @Test(timeout = 15_000)
    fun inboxUsesInjectedFallbackErrorMessageWithoutEchoingUnexpectedThrowable() {
        val inbox = P2pPairingInbox()
        inbox.submitExternalLink(
            rawLink = "hermes-p2p://pair?code=secret-payload-xyz",
            parser = { throw RuntimeException("leaked secret-payload-xyz") },
            fallbackErrorMessage = "رابط إقران P2P غير صالح.",
        )
        val item = inbox.consume() as P2pPairingInboxItem.Invalid
        assertEquals("رابط إقران P2P غير صالح.", item.message)
        assertFalse("secret-payload-xyz" in item.message)
    }

    @Test(timeout = 15_000)
    fun appModelStartP2pRedeemUsesOpaqueSecretWithoutStringRedeem() = runBlocking {
        val dir = Files.createTempDirectory("hermes-appmodel-secret-redeem-").toFile()
        val store = object : SecretStore {
            private val map = ConcurrentHashMap<String, ByteArray>()
            override fun read(name: String): ByteArray? = map[name]
            override fun write(name: String, value: ByteArray) { map[name] = value }
            override fun delete(name: String) { map.remove(name) }
        }
        val manager = GatewayRegistry.open(dir, store)
        val core = HermesClient(manager)
        val receivedSecret = AtomicReference<P2pInviteSecret?>(null)
        val stringRedeemCalled = AtomicBoolean(false)
        val pairedGateway = GatewayConfig(
            id = "p2p-secret-1",
            name = "Home Server",
            endpoint = "p2p://abcd",
            authToken = null,
            operatorName = "Victor",
            isActive = false,
            mode = "p2p",
            sshHost = null,
            sshUser = null,
            sshPort = null,
            sshKeyPath = null,
            sshRemotePort = null,
            credentialKind = "session_token",
        )
        val fakeClient = object : HermesClientInterface by core {
            override suspend fun connect(gatewayId: String) = Unit
            override suspend fun redeemP2pInvite(
                inviteCode: String,
                gatewayName: String?,
                operatorName: String,
                makeActive: Boolean,
                timeoutMs: ULong,
                listener: P2pRedeemListener,
            ): P2pRedeemOutcome {
                stringRedeemCalled.set(true)
                error("legacy string redeemP2pInvite must not be called")
            }

            override suspend fun redeemP2pInviteSecret(
                secret: P2pInviteSecret,
                gatewayName: String?,
                operatorName: String,
                makeActive: Boolean,
                timeoutMs: ULong,
                listener: P2pRedeemListener,
            ): P2pRedeemOutcome {
                receivedSecret.set(secret)
                listener.onStage(P2pRedeemStage.REDEEMING)
                return P2pRedeemOutcome.Paired(pairedGateway)
            }
        }
        val model = AppModel(
            manager = manager,
            client = fakeClient,
            mainDispatcher = Dispatchers.Unconfined,
            ioDispatcher = Dispatchers.IO,
        )
        try {
            val parsed = model.parseP2pPairingInput(fixtureLink("minimal"))
            val job = model.startP2pRedeem(
                secret = parsed.secret,
                gatewayName = "Home Server",
                operatorName = "Victor",
                makeActive = false,
            )
            job.join()
            assertFalse("legacy string redeem must not be invoked", stringRedeemCalled.get())
            assertSame(parsed.secret, receivedSecret.get())
            assertEquals(AppModel.P2pRedeemState.Paired(pairedGateway), model.p2pRedeemState.value)
        } finally {
            model.close()
            core.close()
            manager.close()
            dir.deleteRecursively()
        }
    }
}
