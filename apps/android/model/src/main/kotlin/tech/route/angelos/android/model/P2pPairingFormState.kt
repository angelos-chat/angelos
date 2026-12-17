package tech.route.angelos.android.model

import tech.route.angelos.android.core.P2pInvitePreview
import tech.route.angelos.android.core.P2pInviteSecret
import tech.route.angelos.android.core.P2pPairingInput
import tech.route.angelos.android.core.P2pPairingInputException
import tech.route.angelos.android.core.parseP2pPairingInput

/**
 * Validated P2P pairing candidate ready for explicit user confirmation (D3).
 *
 * Carries the opaque [P2pInviteSecret] inside [input] and always redacts it in [toString].
 */
data class P2pPairingCandidate(
    val input: P2pPairingInput,
    val source: P2pPairingSource,
) {
    val preview: P2pInvitePreview get() = input.preview
    val secret: P2pInviteSecret get() = input.secret
    val isExternalLink: Boolean get() = source == P2pPairingSource.ExternalLink

    fun sameInviteAs(other: P2pPairingCandidate): Boolean =
        preview.inviteId == other.preview.inviteId &&
            preview.serverFingerprint == other.preview.serverFingerprint

    override fun toString(): String =
        "P2pPairingCandidate(source=$source, inviteId=${preview.inviteId}, fromLink=${input.fromLink}, secret=<redacted>)"
}

/**
 * An incoming external link (or scan/image) staged while another invite is already confirmed under
 * an enabled Pair button, so a new input never silently replaces the active candidate (D3).
 */
sealed interface P2pPendingReplacement {
    data class Candidate(val candidate: P2pPairingCandidate) : P2pPendingReplacement {
        override fun toString(): String =
            "P2pPendingReplacement.Candidate(source=${candidate.source}, inviteId=${candidate.preview.inviteId}, secret=<redacted>)"
    }

    data class InvalidLink(val message: String) : P2pPendingReplacement
}

/**
 * Pure Kotlin state machine for the add-P2P-gateway form (D2, D3, D8).
 *
 * Unifies paste (raw invite or `hermes-p2p://pair` link), camera QR scan, photo import, and
 * external OS deep links onto ONE confirmation path:
 * - Never auto-redeems.
 * - Never reveals `P2pInviteSecret` into [pasteText] for scan/image/link sources.
 * - Never silently replaces an [activeCandidate] under an enabled Pair button when another input
 *   arrives (deduplicates identical invites; stages different ones into [pendingReplacement]).
 * - Defaults [makeActive] to `false` for [P2pPairingSource.ExternalLink] when other gateways exist.
 * - Redacts [pasteText] and secrets in [toString].
 */
data class P2pPairingFormState(
    val pasteText: String = "",
    val activeCandidate: P2pPairingCandidate? = null,
    val inputError: String? = null,
    val pendingReplacement: P2pPendingReplacement? = null,
    val busyNotice: String? = null,
    val gatewayName: String = "",
    val nameEditedByUser: Boolean = false,
    val makeActive: Boolean = false,
    val makeActiveEditedByUser: Boolean = false,
) {
    val canPair: Boolean get() = activeCandidate != null
    val showExternalLinkBanner: Boolean get() = activeCandidate?.isExternalLink == true

    /** D7: Pair requires a parsed invite candidate AND non-blank trimmed server and operator names. */
    fun canSubmitPair(operatorName: String): Boolean =
        activeCandidate != null && gatewayName.isNotBlank() && operatorName.isNotBlank()

    /**
     * Processes typed or pasted text in the invite input field via `parseP2pPairingInput` (accepting
     * both raw `hermes-p2p-v1:` codes and `hermes-p2p://pair?code=...` links).
     */
    fun onPasteTextChanged(
        text: String,
        hasOtherGateways: Boolean,
        defaultMakeActive: Boolean,
        parser: (String) -> P2pPairingInput = ::parseP2pPairingInput,
        fallbackErrorMessage: String = DEFAULT_INVALID_INPUT_MESSAGE,
    ): P2pPairingFormState {
        val trimmed = text.trim()
        if (trimmed.isEmpty()) {
            return copy(
                pasteText = text,
                activeCandidate = null,
                inputError = null,
                pendingReplacement = null,
                busyNotice = null,
                gatewayName = if (nameEditedByUser) gatewayName else "",
                nameEditedByUser = nameEditedByUser,
                makeActive = defaultMakeActive,
                makeActiveEditedByUser = false,
            )
        }
        return try {
            val parsed = parser(text)
            val candidate = P2pPairingCandidate(parsed, P2pPairingSource.Paste)
            val sameInvite = activeCandidate?.sameInviteAs(candidate) == true
            val keepNameEdit = nameEditedByUser
            val keepActiveEdit = sameInvite && makeActiveEditedByUser
            copy(
                pasteText = text,
                activeCandidate = candidate,
                inputError = null,
                pendingReplacement = null,
                busyNotice = null,
                gatewayName = if (keepNameEdit) gatewayName else parsed.preview.nameHint.orEmpty(),
                nameEditedByUser = keepNameEdit,
                makeActive = if (keepActiveEdit) {
                    makeActive
                } else {
                    defaultMakeActiveForSource(P2pPairingSource.Paste, hasOtherGateways, defaultMakeActive)
                },
                makeActiveEditedByUser = keepActiveEdit,
            )
        } catch (e: P2pPairingInputException) {
            copy(
                pasteText = text,
                activeCandidate = null,
                inputError = formatUserError(e),
                busyNotice = null,
                gatewayName = if (nameEditedByUser) gatewayName else "",
                nameEditedByUser = nameEditedByUser,
                makeActive = defaultMakeActive,
                makeActiveEditedByUser = false,
            )
        } catch (_: Throwable) {
            copy(
                pasteText = text,
                activeCandidate = null,
                inputError = fallbackErrorMessage,
                busyNotice = null,
                gatewayName = if (nameEditedByUser) gatewayName else "",
                nameEditedByUser = nameEditedByUser,
                makeActive = defaultMakeActive,
                makeActiveEditedByUser = false,
            )
        }
    }

    /**
     * Applies a parsed [P2pPairingInput] arriving from QR camera scan, photo import, or an external
     * `hermes-p2p://pair` deep link.
     *
     * Enforces D3 non-replacement:
     * - While [isPairingInProgress] is true, ignores the incoming input and surfaces [busyNotice].
     * - When an [activeCandidate] is already ready under an enabled Pair button:
     *   - If the incoming invite has the same `(inviteId, serverFingerprint)`, deduplicates silently.
     *   - Otherwise stages the incoming invite in [pendingReplacement] rather than overwriting.
     */
    fun onStructuredInput(
        input: P2pPairingInput,
        source: P2pPairingSource,
        isPairingInProgress: Boolean,
        hasOtherGateways: Boolean,
        defaultMakeActive: Boolean,
        busyMessage: String = DEFAULT_BUSY_NOTICE,
    ): P2pPairingFormState {
        if (isPairingInProgress) {
            return copy(busyNotice = busyMessage)
        }
        val incoming = P2pPairingCandidate(input, source)
        val current = activeCandidate
        if (current != null) {
            if (current.sameInviteAs(incoming)) {
                return copy(busyNotice = null)
            }
            return copy(
                pendingReplacement = P2pPendingReplacement.Candidate(incoming),
                busyNotice = null,
            )
        }
        return applyCandidate(
            candidate = incoming,
            hasOtherGateways = hasOtherGateways,
            defaultMakeActive = defaultMakeActive,
            resetUserOverrides = true,
        )
    }

    /**
     * Applies an external-link inbox item (`Valid` or `Invalid`) through the same unified state path.
     */
    fun onInboxItem(
        item: P2pPairingInboxItem,
        isPairingInProgress: Boolean,
        hasOtherGateways: Boolean,
        defaultMakeActive: Boolean,
        busyMessage: String = DEFAULT_BUSY_NOTICE,
    ): P2pPairingFormState = when (item) {
        is P2pPairingInboxItem.Valid -> onStructuredInput(
            input = item.input,
            source = P2pPairingSource.ExternalLink,
            isPairingInProgress = isPairingInProgress,
            hasOtherGateways = hasOtherGateways,
            defaultMakeActive = defaultMakeActive,
            busyMessage = busyMessage,
        )
        is P2pPairingInboxItem.Invalid -> onExternalInvalidLink(
            message = item.message,
            isPairingInProgress = isPairingInProgress,
            busyMessage = busyMessage,
        )
    }

    /** Routes a fixed error message from an invalid external link without clobbering an active invite. */
    fun onExternalInvalidLink(
        message: String,
        isPairingInProgress: Boolean,
        busyMessage: String = DEFAULT_BUSY_NOTICE,
    ): P2pPairingFormState = when {
        isPairingInProgress -> copy(busyNotice = busyMessage)
        activeCandidate != null -> copy(
            pendingReplacement = P2pPendingReplacement.InvalidLink(message),
            busyNotice = null,
        )
        else -> copy(
            inputError = message,
            busyNotice = null,
        )
    }

    /** Reports a fixed, non-secret error from photo import or scanner without clobbering an active invite. */
    fun onCaptureError(message: String): P2pPairingFormState =
        if (activeCandidate != null) {
            copy(busyNotice = message)
        } else {
            copy(inputError = message, busyNotice = null)
        }

    /** User explicitly chose to replace the active candidate with the staged [pendingReplacement]. */
    fun confirmPendingReplacement(
        hasOtherGateways: Boolean,
        defaultMakeActive: Boolean,
    ): P2pPairingFormState {
        val staged = (pendingReplacement as? P2pPendingReplacement.Candidate)?.candidate ?: return this
        return applyCandidate(
            candidate = staged,
            hasOtherGateways = hasOtherGateways,
            defaultMakeActive = defaultMakeActive,
            resetUserOverrides = true,
        )
    }

    /** User chose to keep the current candidate and dismiss the staged replacement notice. */
    fun dismissPendingReplacement(): P2pPairingFormState = copy(pendingReplacement = null)

    /** Dismisses any transient busy/capture notice. */
    fun dismissBusyNotice(): P2pPairingFormState = copy(busyNotice = null)

    /** Clears the currently loaded invite so the user can paste, scan, or pick another. */
    fun clearCandidate(defaultMakeActive: Boolean): P2pPairingFormState = P2pPairingFormState(
        gatewayName = if (nameEditedByUser) gatewayName else "",
        nameEditedByUser = nameEditedByUser,
        makeActive = defaultMakeActive,
    )

    fun onGatewayNameChanged(name: String): P2pPairingFormState =
        copy(gatewayName = name, nameEditedByUser = true)

    fun onMakeActiveChanged(value: Boolean): P2pPairingFormState =
        copy(makeActive = value, makeActiveEditedByUser = true)

    /**
     * Recomputes [makeActive] when the known gateway list updates (for example after cold-launch
     * registry loading completes) unless the user explicitly toggled the switch for the current
     * candidate.
     */
    fun syncGatewayDefaults(
        hasOtherGateways: Boolean,
        defaultMakeActive: Boolean,
    ): P2pPairingFormState {
        if (makeActiveEditedByUser) return this
        val desired = activeCandidate?.let {
            defaultMakeActiveForSource(it.source, hasOtherGateways, defaultMakeActive)
        } ?: defaultMakeActive
        return if (desired == makeActive) this else copy(makeActive = desired)
    }

    fun onStartPairing(): P2pPairingFormState =
        copy(pendingReplacement = null, busyNotice = null)

    private fun applyCandidate(
        candidate: P2pPairingCandidate,
        hasOtherGateways: Boolean,
        defaultMakeActive: Boolean,
        resetUserOverrides: Boolean,
    ): P2pPairingFormState {
        val forceResetActive = resetUserOverrides || candidate.source == P2pPairingSource.ExternalLink
        // Never overwrite a server name the user typed or deliberately cleared before importing an invite.
        val keepNameEdit = nameEditedByUser
        val keepActiveEdit = !forceResetActive && makeActiveEditedByUser
        return copy(
            pasteText = "",
            activeCandidate = candidate,
            inputError = null,
            pendingReplacement = null,
            busyNotice = null,
            gatewayName = if (keepNameEdit) gatewayName else candidate.preview.nameHint.orEmpty(),
            nameEditedByUser = keepNameEdit,
            makeActive = if (keepActiveEdit) {
                makeActive
            } else {
                defaultMakeActiveForSource(candidate.source, hasOtherGateways, defaultMakeActive)
            },
            makeActiveEditedByUser = keepActiveEdit,
        )
    }

    override fun toString(): String =
        "P2pPairingFormState(hasPasteText=${pasteText.isNotEmpty()}, activeCandidate=$activeCandidate, " +
            "hasInputError=${inputError != null}, pendingReplacement=$pendingReplacement, " +
            "hasBusyNotice=${busyNotice != null}, gatewayName=$gatewayName, makeActive=$makeActive)"

    companion object {
        const val DEFAULT_BUSY_NOTICE: String =
            "Pairing is already in progress. Finish or close it before opening another pairing link."
        const val DEFAULT_INVALID_INPUT_MESSAGE: String =
            "Invalid P2P pairing link or invite code."

        /**
         * Computes the default "make active" switch state for a pairing input source (D3):
         * external links default OFF when other gateways already exist.
         */
        fun defaultMakeActiveForSource(
            source: P2pPairingSource,
            hasOtherGateways: Boolean,
            defaultMakeActive: Boolean,
        ): Boolean = when {
            source == P2pPairingSource.ExternalLink && hasOtherGateways -> false
            else -> defaultMakeActive
        }

        fun initial(defaultMakeActive: Boolean): P2pPairingFormState =
            P2pPairingFormState(makeActive = defaultMakeActive)
    }
}
