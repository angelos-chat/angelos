package tech.route.angelos.android.model

import tech.route.angelos.android.core.BillingChargeStatus
import tech.route.angelos.android.core.BillingMutationOutcome
import tech.route.angelos.android.core.BillingState
import tech.route.angelos.android.core.SubscriptionPreview
import tech.route.angelos.android.core.SubscriptionState
import tech.route.angelos.android.core.SubscriptionUpgradeOutcome
import tech.route.angelos.android.core.safeExternalBrowserUrl
import tech.route.angelos.android.core.validateAutoReloadInputs
import tech.route.angelos.android.core.validateBillingAmount
import java.util.UUID
import kotlin.coroutines.cancellation.CancellationException
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.TimeSource
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

/** A top-up's progress (`BillingChargePhase`). Its charge id never prints. */
sealed interface BillingChargePhase {
    data object Idle : BillingChargePhase

    data object Charging : BillingChargePhase

    data class Polling(val chargeId: String) : BillingChargePhase {
        override fun toString(): String = "Polling(chargeId=<redacted>)"
    }

    data class Settled(val amountUsd: String, val settledAt: String?) : BillingChargePhase

    data class Failed(val message: String) : BillingChargePhase

    /** The card may have been charged but the gateway never said so (`use-charge-poller.ts` `ambiguous`). */
    data class Unconfirmed(val message: String) : BillingChargePhase
}

/**
 * An unresolved payment's idempotency key, kept per billing target ([ProfileScope.id]) so that
 * switching scope and back reuses the original key instead of charging twice (`PendingBillingCharge`).
 */
data class PendingBillingCharge(val idempotencyKey: String, val amountUsd: String) {
    override fun toString(): String = "PendingBillingCharge(amountUsd=$amountUsd, idempotencyKey=<redacted>)"
}

/** Same, for a plan upgrade's `charge_now` (`subscription.upgrade` idempotency key). */
data class PendingBillingUpgrade(val idempotencyKey: String, val tierId: String) {
    override fun toString(): String = "PendingBillingUpgrade(tierId=$tierId, idempotencyKey=<redacted>)"
}

/** Auto-Reload amounts waiting for their confirmation. */
data class BillingAutoReloadSave(val threshold: String, val reloadTo: String)

/** The one question Billing asks at a time (`AdminBillingView.BillingConfirmation`), in iOS's order. */
sealed interface BillingConfirmation {
    data class Charge(val amountUsd: String) : BillingConfirmation

    data class SaveAutoReload(val threshold: String, val reloadTo: String, val alreadyEnabled: Boolean) : BillingConfirmation

    data class KeepGoing(val enabled: Boolean) : BillingConfirmation

    data class PlanChange(val preview: SubscriptionPreview) : BillingConfirmation

    data object DisableAutoReload : BillingConfirmation

    data object CancelPlan : BillingConfirmation

    data object ResumePlan : BillingConfirmation

    /** Turning a recurring charge off or ending the plan reads as destructive. */
    val destructive: Boolean get() = this == DisableAutoReload || this == CancelPlan
}

/**
 * Settings ▸ Billing (`SettingsBillingState`): the Nous Portal account's credits and plan. The
 * idempotency keys, the charge id and the account's card never print ([toString]).
 */
data class SettingsBillingState(
    val billing: LoadState<BillingState>? = null,
    val subscription: LoadState<SubscriptionState>? = null,
    val busy: Boolean = false,
    // Top-up credits and poller (`use-charge-poller.ts`)
    val selectedPresetUsd: String? = null,
    val customAmountText: String = "",
    val activeChargeId: String? = null,
    val chargePhase: BillingChargePhase = BillingChargePhase.Idle,
    /** The current scope's unresolved charge; the controller keeps the other scopes'. */
    val lastIdempotencyKey: String? = null,
    val lastIdempotencyAmount: String? = null,
    val pendingChargeConfirmationAmount: String? = null,
    // Refusal, rate limit and step-up (`errors.ts`, `use-step-up.ts`)
    val refusalMessage: String? = null,
    val refusalPortalUrl: String? = null,
    val needsStepUp: Boolean = false,
    val stepUpInProgress: Boolean = false,
    val stepUpVerificationUrl: String? = null,
    val stepUpUserCode: String? = null,
    val stepUpError: String? = null,
    // Auto-Reload (`auto-reload-row.tsx`)
    val autoReloadThresholdText: String = "",
    val autoReloadTargetText: String = "",
    val pendingAutoReloadSave: BillingAutoReloadSave? = null,
    val pendingAutoReloadDisableConfirmation: Boolean = false,
    // Keep going (`keep-going-on-credits-row.tsx`)
    val keepGoingBusy: Boolean = false,
    val pendingKeepGoingConfirmation: Boolean? = null,
    // Plan management (`plans-view.tsx`, `use-subscription-change.ts`)
    val previewBusy: Boolean = false,
    val pendingPreview: SubscriptionPreview? = null,
    val pendingCancelConfirmation: Boolean = false,
    val pendingResumeConfirmation: Boolean = false,
    /** The current scope's unresolved upgrade; the controller keeps the other scopes'. */
    val lastUpgradeIdempotencyKey: String? = null,
    val lastUpgradeTierId: String? = null,
    val upgradeRecoveryUrl: String? = null,
    val notice: String? = null,
    val error: String? = null,
) {
    /** A charge is being sent or polled; starting another would cancel its poller. */
    val chargeInFlight: Boolean
        get() = chargePhase == BillingChargePhase.Charging || chargePhase is BillingChargePhase.Polling

    /** The question to ask now, if any (`activeConfirmation`). */
    val activeConfirmation: BillingConfirmation?
        get() {
            pendingChargeConfirmationAmount?.let { return BillingConfirmation.Charge(it) }
            pendingAutoReloadSave?.let {
                return BillingConfirmation.SaveAutoReload(it.threshold, it.reloadTo, billing?.value?.autoReload?.enabled == true)
            }
            pendingKeepGoingConfirmation?.let { return BillingConfirmation.KeepGoing(it) }
            pendingPreview?.let { return BillingConfirmation.PlanChange(it) }
            if (pendingAutoReloadDisableConfirmation) return BillingConfirmation.DisableAutoReload
            if (pendingCancelConfirmation) return BillingConfirmation.CancelPlan
            if (pendingResumeConfirmation) return BillingConfirmation.ResumePlan
            return null
        }

    override fun toString(): String =
        "SettingsBillingState(billing=${billing?.let { it::class.simpleName }}, subscription=${subscription?.let { it::class.simpleName }}, " +
            "busy=$busy, chargePhase=$chargePhase, hasPendingKey=${lastIdempotencyKey != null}, " +
            "hasPendingUpgradeKey=${lastUpgradeIdempotencyKey != null}, needsStepUp=$needsStepUp, " +
            "stepUpInProgress=$stepUpInProgress, confirmation=${activeConfirmation?.let { it::class.simpleName }}, " +
            "hasError=${error != null}, hasNotice=${notice != null})"
}

/** Cents as dollars ("$12.34"), for a plan change's charge (`AdminBilling.dollars`). */
fun billingDollars(cents: Long): String {
    val sign = if (cents < 0) "-" else ""
    val magnitude = if (cents < 0) (-(cents + 1)).toULong() + 1u else cents.toULong()
    val rest = magnitude % 100u
    return "$sign$${magnitude / 100u}.${if (rest < 10u) "0" else ""}$rest"
}

/**
 * The first candidate that reads as a positive dollar amount, cleaned of `$`, `,` and spaces
 * (`billing-amounts.ts` `initialAutoReloadAmount`).
 */
fun billingAutoReloadAmount(vararg candidates: String?): String? {
    for (raw in candidates) {
        if (raw == null) continue
        val cleaned = raw.filter { it != '$' && it != ',' && !it.isWhitespace() }
        if (!DECIMAL.matches(cleaned)) continue
        val value = cleaned.toDoubleOrNull() ?: continue
        if (value.isFinite() && value > 0) return cleaned
    }
    return null
}

private val DECIMAL = Regex("[+-]?(\\d+\\.?\\d*|\\.\\d+)([eE][+-]?\\d+)?")

/**
 * Billing's actions (`HermesAppModel+SettingsVaultBilling.swift`, Billing & Subscription). Every
 * charge and plan change asks first; a charge is followed until it settles, and one the gateway
 * can't confirm says so rather than "failed". A refusal that needs more permission offers the
 * step-up, whose code and page arrive as the gateway's `billing.step_up.verification` event.
 *
 * Money paths keep iOS's guards: a kept idempotency key per billing target survives a scope
 * switch so a retry replays the charge rather than making a second one; `busy` and
 * [SettingsBillingState.chargeInFlight] are set before the first suspension, so a second tap is a
 * no-op; every answer applies only while its scope and generation still hold ([SettingsController.stillScoped]).
 */
class SettingsBillingController internal constructor(private val settings: SettingsController) {
    private val client get() = settings.client
    private val _state = MutableStateFlow(SettingsBillingState())
    val state: StateFlow<SettingsBillingState> = _state.asStateFlow()
    private val current get() = _state.value

    /** Unresolved charges by billing target (gateway+profile); survive a scope switch. */
    private val pendingCharges = mutableMapOf<String, PendingBillingCharge>()
    private val pendingUpgrades = mutableMapOf<String, PendingBillingUpgrade>()

    /**
     * Outstanding step-up verifications, one per gateway: the scope and generation that started
     * each, so a late `billing.step_up.verification` is only shown on the Billing page that is
     * still current for it (review P2).
     */
    private val stepUpTargets = mutableMapOf<String, Pair<ProfileScope, Int>>()

    /** Each step-up's turn: leaving the page moves it on, so the abandoned one's late answer lands nowhere. */
    private var stepUpAttempt = 0

    private var pollJob: Job? = null

    /** Test hooks (`pollIntervalOverride`, `pollCapOverride`), and the backoff on its own so a test can tell them apart. */
    internal var pollIntervalOverrideMs: Long? = null
    internal var pollBackoffOverrideMs: Long? = null
    internal var pollCapOverrideMs: Long? = null

    internal fun pendingCharge(scope: ProfileScope): PendingBillingCharge? = pendingCharges[scope.id]

    internal fun pendingUpgrade(scope: ProfileScope): PendingBillingUpgrade? = pendingUpgrades[scope.id]

    /**
     * The scope switched (`clearForScopeSwitch` + `reconcilePendingPayments`): the poller stops and
     * the state goes, but the per-target records stay, and [next]'s fill the working mirrors so a
     * retry there can't charge twice.
     */
    internal fun clearForScopeSwitch(next: ProfileScope?) {
        pollJob?.cancel()
        pollJob = null
        stepUpTargets.clear()
        val charge = next?.let { pendingCharges[it.id] }
        val upgrade = next?.let { pendingUpgrades[it.id] }
        _state.value = SettingsBillingState(
            lastIdempotencyKey = charge?.idempotencyKey,
            lastIdempotencyAmount = charge?.amountUsd,
            lastUpgradeIdempotencyKey = upgrade?.idempotencyKey,
            lastUpgradeTierId = upgrade?.tierId,
        )
    }

    /** Billing is on screen ([SettingsShellState.shows]): only then may it ask a question or take a step-up. */
    private val onScreen: Boolean get() = settings.shell.value.shows(SettingsPaneId.Billing)

    /**
     * The page left the screen (`adminPaneLeft`). A step-up belongs to the page that asked for it:
     * its code and page go, a late verification event opens nothing, and its wait ends so it can be
     * asked again. Compose drops an open dialog without dismissing it, so the questions go here too.
     * A charge under way still finishes and is followed, and every kept idempotency key stays.
     */
    internal fun left() {
        stepUpTargets.clear()
        stepUpAttempt += 1
        _state.update {
            it.copy(
                pendingChargeConfirmationAmount = null,
                pendingAutoReloadSave = null,
                pendingKeepGoingConfirmation = null,
                pendingPreview = null,
                pendingAutoReloadDisableConfirmation = false,
                pendingCancelConfirmation = false,
                pendingResumeConfirmation = false,
                stepUpInProgress = false,
                stepUpUserCode = null,
                stepUpVerificationUrl = null,
            )
        }
    }

    // MARK: Load

    suspend fun load() {
        val scope = settings.ensureScope() ?: run {
            _state.update { it.copy(billing = LoadState.Failed("Select a gateway profile to inspect Billing & Plan.")) }
            return
        }
        val generation = settings.tasks.generation
        _state.update {
            it.copy(billing = it.billing ?: LoadState.Loading, subscription = it.subscription ?: LoadState.Loading, error = null)
        }
        try {
            val (billing, subscription) = coroutineScope {
                val b = async { client.billingState(scope.gatewayId, scope.profile) }
                val s = async { client.subscriptionState(scope.gatewayId, scope.profile) }
                b.await() to s.await()
            }
            if (!settings.stillScoped(scope, generation)) return
            _state.update { s ->
                val reload = billing.autoReload
                s.copy(
                    billing = LoadState.Loaded(billing),
                    subscription = LoadState.Loaded(subscription),
                    autoReloadThresholdText = s.autoReloadThresholdText.ifEmpty {
                        if (reload != null) reload.thresholdUsd ?: "10" else ""
                    },
                    autoReloadTargetText = s.autoReloadTargetText.ifEmpty {
                        if (reload != null) reload.reloadToUsd ?: "50" else ""
                    },
                    selectedPresetUsd = s.selectedPresetUsd ?: billing.chargePresets.firstOrNull(),
                )
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (!settings.stillScoped(scope, generation)) return
            val message = e.chatMessage()
            _state.update {
                if (it.billing is LoadState.Loaded) {
                    it.copy(error = message)
                } else {
                    it.copy(billing = LoadState.Failed(message), subscription = LoadState.Failed(message))
                }
            }
        }
    }

    fun launchLoad() = settings.launch { load() }

    // MARK: Step-up

    /**
     * Remember which scope and generation a step-up belongs to; a newer one per gateway replaces the
     * older. Only while Billing is on screen: a refusal that lands after the page left arms nothing,
     * so no later verification event can open the browser off the page (stricter than iOS, which
     * arms on any refusal and checks only `selectedPane`).
     */
    private fun noteStepUpNeeded(scope: ProfileScope, generation: Int) {
        if (!onScreen) return
        stepUpTargets[scope.gatewayId] = scope to generation
    }

    /**
     * The gateway's `billing.step_up.verification` (`billingGatewayEvent`): its code and page show
     * only while the Billing page that started the step-up is still current, and the page opens in
     * the browser for the user to approve. The app never approves anything itself; a late event
     * after the page closed or the scope moved opens nothing.
     */
    internal fun stepUpVerification(gatewayId: String, payloadJson: String) {
        val (scope, generation) = stepUpTargets[gatewayId] ?: return
        if (!onScreen) return
        if (!settings.stillScoped(scope, generation) || settings.writeScope() != scope) return
        val json = SettingsJson.parseOrNull(payloadJson) as? Map<*, *> ?: return
        (json["verification_url"] as? String)?.let { raw ->
            val safe = safeExternalBrowserUrl(raw)
            _state.update { it.copy(stepUpVerificationUrl = safe) }
            if (safe != null) settings.openValidatedExternalUrl(safe)
        }
        (json["user_code"] as? String)?.takeIf { it.isNotEmpty() }?.let { code ->
            _state.update { it.copy(stepUpUserCode = code) }
        }
    }

    /** Ask the gateway for more billing permission; it waits while the user approves in the browser. */
    suspend fun startStepUp() {
        if (current.stepUpInProgress) return
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(stepUpError = SettingsController.WRITE_SCOPE_LOST) }
            return
        }
        val generation = settings.tasks.generation
        val attempt = ++stepUpAttempt
        fun stillCurrent() = settings.stillScoped(scope, generation) && attempt == stepUpAttempt
        noteStepUpNeeded(scope, generation)
        _state.update { it.copy(stepUpInProgress = true, stepUpError = null, stepUpUserCode = null, stepUpVerificationUrl = null) }
        try {
            val outcome = client.billingStepUp(scope.gatewayId, scope.profile)
            if (!stillCurrent()) return
            if (outcome.ok) {
                stepUpTargets.remove(scope.gatewayId)
                _state.update {
                    it.copy(
                        needsStepUp = false,
                        stepUpUserCode = null,
                        stepUpVerificationUrl = null,
                        refusalMessage = null,
                        notice = outcome.message ?: "Billing scope authorized.",
                    )
                }
                load()
            } else {
                _state.update { it.copy(stepUpError = outcome.message ?: outcome.error ?: "Step-up verification did not complete.") }
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (stillCurrent()) _state.update { it.copy(stepUpError = e.chatMessage()) }
        } finally {
            if (stillCurrent()) _state.update { it.copy(stepUpInProgress = false) }
        }
    }

    fun launchStartStepUp() = settings.launch { startStepUp() }

    /** A refusal: its words, the portal, and the step-up when it needs more permission. */
    private fun refused(scope: ProfileScope, generation: Int, message: String, portalUrl: String?, error: String?) {
        val stepUp = error == "insufficient_scope"
        if (stepUp) noteStepUpNeeded(scope, generation)
        _state.update { it.copy(refusalMessage = message, refusalPortalUrl = portalUrl, needsStepUp = stepUp) }
    }

    // MARK: Top-up

    /** The top-up bounds the gateway sent, else $5 to $2,000 (`billingBounds`). */
    fun bounds(): Pair<Double, Double> {
        val b = current.billing?.value ?: return 5.0 to 2000.0
        return (b.minUsd?.toDoubleOrNull() ?: 5.0) to (b.maxUsd?.toDoubleOrNull() ?: 2000.0)
    }

    fun selectPreset(preset: String) = _state.update { it.copy(selectedPresetUsd = preset, customAmountText = "") }

    /** Another amount: typing one leaves the presets. */
    fun setCustomAmount(text: String) = _state.update {
        if (text.isBlank()) it.copy(customAmountText = text) else it.copy(customAmountText = text, selectedPresetUsd = null)
    }

    /** Validate the amount, then ask (`requestTopUpConfirmation`). Nothing is charged here. */
    fun requestTopUpConfirmation() {
        val s = current
        if (s.chargeInFlight) return
        val raw = if (s.customAmountText.isBlank()) s.selectedPresetUsd.orEmpty() else s.customAmountText
        val (min, max) = bounds()
        val check = validateBillingAmount(raw, min, max)
        val normalized = check.normalizedUsd
        if (!check.valid || normalized == null) {
            _state.update { it.copy(error = check.error ?: "Enter a valid top-up amount.") }
            return
        }
        _state.update { it.copy(error = null, refusalMessage = null, pendingChargeConfirmationAmount = normalized) }
    }

    /** The dialog clears the pending amount as it closes, so the confirmed amount travels with the call. */
    suspend fun executeConfirmedCharge(confirmed: String? = null) {
        val amountUsd = confirmed ?: current.pendingChargeConfirmationAmount ?: return
        if (current.busy || current.chargeInFlight) return
        _state.update { it.copy(pendingChargeConfirmationAmount = null) }
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(error = SettingsController.WRITE_SCOPE_LOST) }
            return
        }
        performCharge(scope, amountUsd)
    }

    private suspend fun performCharge(scope: ProfileScope, amountUsd: String) {
        val generation = settings.tasks.generation
        // A kept key only resends a charge the gateway never took (`shouldReuseIdempotencyKey`);
        // it is dropped once a charge is accepted. It is kept per billing target, so switching
        // scope and back still reuses it.
        val kept = current.lastIdempotencyKey.takeIf { current.lastIdempotencyAmount == amountUsd }
        val key = kept ?: "chg-${UUID.randomUUID().toString().lowercase()}"
        _state.update {
            it.copy(
                busy = true,
                chargePhase = BillingChargePhase.Charging,
                error = null,
                notice = null,
                refusalMessage = null,
                refusalPortalUrl = null,
                lastIdempotencyKey = key,
                lastIdempotencyAmount = amountUsd,
            )
        }
        pendingCharges[scope.id] = PendingBillingCharge(key, amountUsd)
        try {
            val outcome = client.billingCharge(scope.gatewayId, amountUsd, key, scope.profile)
            // Reconcile the stored record and the shown key BEFORE the scope check: after A → B → A
            // while the charge was out, A's key was reloaded, and leaving it would replay a spent key.
            val errCode = outcome.error ?: "charge_refused"
            val clearsPending = outcome.ok || (errCode !in RETRYABLE_ERRORS && errCode != "insufficient_scope")
            reconcileCompletedCharge(scope, key, amountUsd, outcome.idempotencyKey, clearsPending)
            if (!settings.stillScoped(scope, generation)) return
            if (outcome.ok) {
                // Accepted: a later top-up of the same amount is a new charge, not a replay of this one.
                _state.update { it.copy(lastIdempotencyKey = null, lastIdempotencyAmount = null, needsStepUp = false) }
                val chargeId = outcome.chargeId
                if (chargeId.isNullOrEmpty()) {
                    _state.update {
                        it.copy(
                            chargePhase = BillingChargePhase.Unconfirmed(
                                "The gateway took the charge but sent no charge id, so it can't be tracked. Check the billing portal before trying again.",
                            ),
                        )
                    }
                    return
                }
                _state.update { it.copy(activeChargeId = chargeId, chargePhase = BillingChargePhase.Polling(chargeId)) }
                startChargePolling(chargeId, scope, generation)
                return
            }
            val message = outcome.message ?: "Charge failed ($errCode)."
            refused(scope, generation, message, outcome.portalUrl, errCode)
            _state.update {
                val failed = it.copy(chargePhase = BillingChargePhase.Failed(message))
                if (clearsPending) failed.copy(lastIdempotencyKey = null, lastIdempotencyAmount = null) else failed
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (!settings.stillScoped(scope, generation)) return
            // The request may have reached the gateway. The key is kept (per target), so the same
            // amount again replays it instead of charging twice.
            _state.update {
                it.copy(
                    chargePhase = BillingChargePhase.Unconfirmed(
                        "Couldn't confirm the charge: ${e.chatMessage()}. Check the billing portal before trying again.",
                    ),
                )
            }
        } finally {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(busy = false) }
        }
    }

    /**
     * Settle a finished charge against the stored record and the shown key, matching by scope and
     * key, so a round trip never leaves a spent key active and a newer charge's key survives.
     */
    private fun reconcileCompletedCharge(scope: ProfileScope, sentKey: String, amountUsd: String, echoedKey: String?, clearsPending: Boolean) {
        val shown = settings.scope == scope && current.lastIdempotencyKey == sentKey
        if (clearsPending) {
            if (pendingCharges[scope.id]?.idempotencyKey == sentKey) pendingCharges.remove(scope.id)
            if (shown) _state.update { it.copy(lastIdempotencyKey = null, lastIdempotencyAmount = null) }
        } else if (!echoedKey.isNullOrEmpty()) {
            if (pendingCharges[scope.id]?.idempotencyKey == sentKey) pendingCharges[scope.id] = PendingBillingCharge(echoedKey, amountUsd)
            if (shown) _state.update { it.copy(lastIdempotencyKey = echoedKey) }
        }
    }

    /**
     * Follow a charge like desktop (`use-charge-poller.ts`): every 2 s for up to 5 minutes, waiting
     * out `retry_after` on a rate limit. Only `settled` and `failed` end it as such; a refusal
     * mid-poll or the time cap is "unconfirmed", since the card may still be charged.
     */
    private fun startChargePolling(chargeId: String, scope: ProfileScope, generation: Int) {
        pollJob?.cancel()
        val interval = pollIntervalOverrideMs ?: 2_000L
        val backoff = pollBackoffOverrideMs ?: 5_000L
        val deadline = TimeSource.Monotonic.markNow() + (pollCapOverrideMs ?: 300_000L).milliseconds
        pollJob = settings.launch {
            var wait = 0L
            var lastProblem: String? = null
            while (deadline.hasNotPassedNow()) {
                if (wait > 0) delay(wait)
                if (!settings.stillScoped(scope, generation)) return@launch
                wait = interval
                val status: BillingChargeStatus = try {
                    client.billingChargeStatus(scope.gatewayId, chargeId, scope.profile)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    // A failed read says nothing about the charge; keep asking until the cap.
                    lastProblem = e.chatMessage()
                    continue
                }
                if (!settings.stillScoped(scope, generation)) return@launch
                if (!status.ok) {
                    val kind = status.error ?: "error"
                    lastProblem = status.message ?: kind
                    if (kind in TRANSIENT_POLL_ERRORS) {
                        wait = status.retryAfter?.let { (it.coerceIn(0.0, 30.0) * 1000).toLong() } ?: backoff
                        continue
                    }
                    _state.update {
                        it.copy(
                            chargePhase = BillingChargePhase.Unconfirmed(
                                "Couldn't confirm the charge ($lastProblem). It may still go through; check the billing portal before trying again.",
                            ),
                        )
                    }
                    return@launch
                }
                when (status.status) {
                    "settled" -> {
                        val amount = status.amountUsd ?: "credits"
                        _state.update {
                            it.copy(chargePhase = BillingChargePhase.Settled(amount, status.settledAt), notice = "Added $$amount to your credit balance.")
                        }
                        load()
                        return@launch
                    }
                    "failed" -> {
                        val message = status.reason ?: status.message ?: "Charge failed to settle."
                        _state.update { it.copy(chargePhase = BillingChargePhase.Failed(message)) }
                        return@launch
                    }
                    else -> lastProblem = null
                }
            }
            if (!settings.stillScoped(scope, generation)) return@launch
            val detail = lastProblem?.let { " (last error: $it)" } ?: ""
            _state.update {
                it.copy(
                    chargePhase = BillingChargePhase.Unconfirmed(
                        "Still processing after 5 minutes$detail. The charge may still go through; check the billing portal before trying again.",
                    ),
                )
            }
        }
    }

    // MARK: Auto-Reload

    fun setAutoReloadThreshold(text: String) = _state.update { it.copy(autoReloadThresholdText = text) }

    fun setAutoReloadTarget(text: String) = _state.update { it.copy(autoReloadTargetText = text) }

    fun requestSaveAutoReload() {
        val (min, max) = bounds()
        val check = validateAutoReloadInputs(current.autoReloadThresholdText, current.autoReloadTargetText, min, max)
        val threshold = check.thresholdUsd
        val reloadTo = check.reloadToUsd
        if (!check.valid || threshold == null || reloadTo == null) {
            _state.update { it.copy(error = check.error ?: "Enter valid Auto-Reload amounts.") }
            return
        }
        _state.update { it.copy(error = null, pendingAutoReloadSave = BillingAutoReloadSave(threshold, reloadTo)) }
    }

    /** The dialog clears the pending amounts as it closes, so the confirmed ones travel with the call. */
    suspend fun executeConfirmedSaveAutoReload(confirmed: BillingAutoReloadSave? = null) {
        val pending = confirmed ?: current.pendingAutoReloadSave ?: return
        if (current.busy) return
        _state.update { it.copy(pendingAutoReloadSave = null) }
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(error = SettingsController.WRITE_SCOPE_LOST) }
            return
        }
        performAutoReload(scope, enabled = true, threshold = pending.threshold, reloadTo = pending.reloadTo)
    }

    fun requestDisableAutoReload() = _state.update { it.copy(pendingAutoReloadDisableConfirmation = true) }

    /**
     * Turning it off still needs both amounts (`methods_session.py:1911-1912`); desktop sends the
     * stored ones (`auto-reload-row.tsx` `disable`), never what is typed in the fields.
     */
    suspend fun executeDisableAutoReload() {
        _state.update { it.copy(pendingAutoReloadDisableConfirmation = false) }
        if (current.busy) return
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(error = SettingsController.WRITE_SCOPE_LOST) }
            return
        }
        val reload = current.billing?.value?.autoReload
        val threshold = reload?.let { billingAutoReloadAmount(it.thresholdUsd, it.thresholdDisplay) }
        val reloadTo = reload?.let { billingAutoReloadAmount(it.reloadToUsd, it.reloadToDisplay) }
        if (threshold == null || reloadTo == null) {
            _state.update { it.copy(error = "The current Auto-Reload amounts aren't loaded. Refresh and try again.") }
            return
        }
        performAutoReload(scope, enabled = false, threshold = threshold, reloadTo = reloadTo)
    }

    private suspend fun performAutoReload(scope: ProfileScope, enabled: Boolean, threshold: String, reloadTo: String) {
        mutation(scope, ::busyOn, ::busyOff) { generation ->
            val outcome = client.billingAutoReload(scope.gatewayId, enabled, threshold, reloadTo, scope.profile)
            applyMutation(scope, generation, outcome, if (enabled) "Auto-Reload saved." else "Auto-Reload disabled.", "Auto-Reload update refused.")
        }
    }

    // MARK: Keep going

    fun requestKeepGoingChange(enabled: Boolean) = _state.update { it.copy(pendingKeepGoingConfirmation = enabled) }

    /** The dialog clears the pending value as it closes, so the confirmed value travels with the call. */
    suspend fun executeConfirmedKeepGoingChange(confirmed: Boolean? = null) {
        val enabled = confirmed ?: current.pendingKeepGoingConfirmation ?: return
        if (current.keepGoingBusy) return
        _state.update { it.copy(pendingKeepGoingConfirmation = null) }
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(error = SettingsController.WRITE_SCOPE_LOST) }
            return
        }
        mutation(scope, { it.copy(keepGoingBusy = true) }, { it.copy(keepGoingBusy = false) }) { generation ->
            val outcome = client.billingKeepGoingOnCredits(scope.gatewayId, enabled, scope.profile)
            applyMutation(scope, generation, outcome, "Updated overage credit setting.", "Unable to update overage setting.")
        }
    }

    // MARK: Plan

    /** Preview a plan change: nothing changes until its quote is confirmed. */
    suspend fun beginPlanChange(tierId: String) {
        val scope = settings.writeScope() ?: return
        if (current.previewBusy) return
        val generation = settings.tasks.generation
        _state.update { it.copy(previewBusy = true, error = null, notice = null, upgradeRecoveryUrl = null) }
        try {
            val preview = client.subscriptionPreview(scope.gatewayId, tierId, scope.profile)
            if (!settings.stillScoped(scope, generation)) return
            if (!preview.ok) {
                refused(scope, generation, preview.message ?: preview.error ?: "Unable to preview plan change.", preview.portalUrl, preview.error)
                return
            }
            when (preview.effect) {
                "no_op" -> _state.update { it.copy(notice = "You are already on this plan.") }
                "blocked" -> _state.update { it.copy(error = preview.reason ?: preview.message ?: "This plan change is not available.") }
                // A quote that lands after the page left asks nothing when it comes back.
                else -> if (onScreen) _state.update { it.copy(pendingPreview = preview) }
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(error = e.chatMessage()) }
        } finally {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(previewBusy = false) }
        }
    }

    fun launchBeginPlanChange(tierId: String) = settings.launch { beginPlanChange(tierId) }

    /** The dialog clears the pending quote as it closes, so the confirmed quote travels with the call. */
    suspend fun executeConfirmedPlanChange(confirmed: SubscriptionPreview? = null) {
        val preview = confirmed ?: current.pendingPreview ?: return
        val targetTierId = preview.targetTierId ?: return
        if (current.busy) return
        _state.update { it.copy(pendingPreview = null) }
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(error = SettingsController.WRITE_SCOPE_LOST) }
            return
        }
        val generation = settings.tasks.generation
        _state.update {
            it.copy(busy = true, error = null, notice = null, refusalMessage = null, refusalPortalUrl = null, upgradeRecoveryUrl = null)
        }
        try {
            if (preview.effect == "charge_now") {
                val kept = current.lastUpgradeIdempotencyKey.takeIf { current.lastUpgradeTierId == targetTierId }
                val key = kept ?: "sub-${UUID.randomUUID().toString().lowercase()}"
                _state.update { it.copy(lastUpgradeIdempotencyKey = key, lastUpgradeTierId = targetTierId) }
                pendingUpgrades[scope.id] = PendingBillingUpgrade(key, targetTierId)
                val res = client.subscriptionUpgrade(scope.gatewayId, targetTierId, key, scope.profile)
                // Reconcile before the scope check, as for a charge.
                val clears = res.ok && (res.status == "upgraded" || res.status == "already_on_tier" || res.status == "payment_failed")
                reconcileCompletedUpgrade(scope, key, targetTierId, res.idempotencyKey, clears)
                if (!settings.stillScoped(scope, generation)) return
                applyUpgradeOutcome(res, res.targetTierName ?: preview.targetTierName ?: targetTierId, scope, generation)
            } else {
                val res = client.subscriptionChange(scope.gatewayId, targetTierId, false, scope.profile)
                if (!settings.stillScoped(scope, generation)) return
                applyMutation(scope, generation, res, "Scheduled plan change.", "Unable to schedule plan change.")
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (!settings.stillScoped(scope, generation)) return
            val message = if (preview.effect == "charge_now") {
                // The upgrade may have gone through; the key is kept so a retry can't charge twice.
                "Couldn't confirm the upgrade: ${e.chatMessage()}. Refresh to check your plan before trying again."
            } else {
                e.chatMessage()
            }
            _state.update { it.copy(error = message) }
        } finally {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(busy = false) }
        }
    }

    private fun reconcileCompletedUpgrade(scope: ProfileScope, sentKey: String, tierId: String, echoedKey: String?, clears: Boolean) {
        val shown = settings.scope == scope && current.lastUpgradeIdempotencyKey == sentKey
        if (clears) {
            if (pendingUpgrades[scope.id]?.idempotencyKey == sentKey) pendingUpgrades.remove(scope.id)
            if (shown) _state.update { it.copy(lastUpgradeIdempotencyKey = null, lastUpgradeTierId = null) }
        } else if (!echoedKey.isNullOrEmpty()) {
            if (pendingUpgrades[scope.id]?.idempotencyKey == sentKey) pendingUpgrades[scope.id] = PendingBillingUpgrade(echoedKey, tierId)
            if (shown) _state.update { it.copy(lastUpgradeIdempotencyKey = echoedKey) }
        }
    }

    /** Write the shown upgrade key through to the per-target record (`rememberPendingUpgrade`). */
    private fun rememberPendingUpgrade(scope: ProfileScope) {
        val key = current.lastUpgradeIdempotencyKey
        val tier = current.lastUpgradeTierId
        if (key != null && tier != null) pendingUpgrades[scope.id] = PendingBillingUpgrade(key, tier) else pendingUpgrades.remove(scope.id)
    }

    private fun forgetPendingUpgrade(scope: ProfileScope) {
        pendingUpgrades.remove(scope.id)
        _state.update { it.copy(lastUpgradeIdempotencyKey = null, lastUpgradeTierId = null) }
    }

    /**
     * `subscription.upgrade` answers `ok: true` even when the plan did not change; `status` says
     * what happened (`methods_session.py:1887-1891`). Only "upgraded" and "already_on_tier" read as done.
     */
    private suspend fun applyUpgradeOutcome(res: SubscriptionUpgradeOutcome, name: String, scope: ProfileScope, generation: Int) {
        if (!res.ok) {
            // Refused before any charge (such as `insufficient_scope`); the key is kept for the retry.
            refused(scope, generation, res.message ?: res.error ?: "Plan upgrade refused.", res.portalUrl, res.error)
            rememberPendingUpgrade(scope)
            return
        }
        val reason = res.reason?.let { " ($it)" } ?: ""
        when (res.status) {
            "upgraded", "already_on_tier" -> {
                forgetPendingUpgrade(scope)
                _state.update { it.copy(notice = if (res.status == "upgraded") "Upgraded to $name." else "You're already on $name.") }
                load()
            }
            "requires_action" -> {
                // Keep the key: trying again replays this upgrade rather than starting a second one.
                rememberPendingUpgrade(scope)
                _state.update {
                    it.copy(
                        upgradeRecoveryUrl = res.recoveryUrl,
                        refusalMessage = "Your bank needs you to approve the payment for $name$reason. Finish it in the browser; the plan changes once it's approved.",
                        refusalPortalUrl = res.portalUrl,
                    )
                }
            }
            "payment_failed" -> {
                forgetPendingUpgrade(scope)
                _state.update {
                    it.copy(
                        upgradeRecoveryUrl = res.recoveryUrl,
                        refusalMessage = "The payment for $name failed$reason. Your plan hasn't changed. Fix the payment in the browser, then try again.",
                        refusalPortalUrl = res.portalUrl,
                    )
                }
            }
            else -> {
                // Missing or unknown status: the charge may have happened, so never say "upgraded".
                rememberPendingUpgrade(scope)
                _state.update {
                    it.copy(
                        refusalMessage = "Couldn't confirm the upgrade to $name. Refresh to check your plan before trying again.",
                        refusalPortalUrl = res.portalUrl,
                    )
                }
                load()
            }
        }
    }

    fun requestCancelPlan() = _state.update { it.copy(pendingCancelConfirmation = true) }

    suspend fun executeCancelSubscription() {
        _state.update { it.copy(pendingCancelConfirmation = false) }
        if (current.busy) return
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(error = SettingsController.WRITE_SCOPE_LOST) }
            return
        }
        mutation(scope, ::busyOn, ::busyOff) { generation ->
            val res = client.subscriptionChange(scope.gatewayId, null, true, scope.profile)
            applyMutation(scope, generation, res, "Subscription cancellation scheduled for period end.", "Unable to schedule cancellation.")
        }
    }

    /** Undoing a scheduled downgrade or cancellation turns recurring charges back on, so it asks first. */
    fun requestResumeSubscription() = _state.update { it.copy(pendingResumeConfirmation = true) }

    suspend fun executeResumeSubscription() {
        _state.update { it.copy(pendingResumeConfirmation = false) }
        if (current.busy) return
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(error = SettingsController.WRITE_SCOPE_LOST) }
            return
        }
        mutation(scope, ::busyOn, ::busyOff) { generation ->
            val res = client.subscriptionResume(scope.gatewayId, scope.profile)
            applyMutation(scope, generation, res, "Resumed current subscription.", "Unable to resume subscription.")
        }
    }

    // MARK: Confirmations

    /** The dialog closed without confirming: only [confirmation]'s question goes. */
    fun dismiss(confirmation: BillingConfirmation) = _state.update {
        when (confirmation) {
            is BillingConfirmation.Charge -> it.copy(pendingChargeConfirmationAmount = null)
            is BillingConfirmation.SaveAutoReload -> it.copy(pendingAutoReloadSave = null)
            is BillingConfirmation.KeepGoing -> it.copy(pendingKeepGoingConfirmation = null)
            is BillingConfirmation.PlanChange -> it.copy(pendingPreview = null)
            BillingConfirmation.DisableAutoReload -> it.copy(pendingAutoReloadDisableConfirmation = false)
            BillingConfirmation.CancelPlan -> it.copy(pendingCancelConfirmation = false)
            BillingConfirmation.ResumePlan -> it.copy(pendingResumeConfirmation = false)
        }
    }

    /** [confirmation]'s question is still open (not yet answered or dismissed). */
    private fun isPending(confirmation: BillingConfirmation): Boolean {
        val s = current
        return when (confirmation) {
            is BillingConfirmation.Charge -> s.pendingChargeConfirmationAmount == confirmation.amountUsd
            is BillingConfirmation.SaveAutoReload ->
                s.pendingAutoReloadSave == BillingAutoReloadSave(confirmation.threshold, confirmation.reloadTo)
            is BillingConfirmation.KeepGoing -> s.pendingKeepGoingConfirmation == confirmation.enabled
            is BillingConfirmation.PlanChange -> s.pendingPreview == confirmation.preview
            BillingConfirmation.DisableAutoReload -> s.pendingAutoReloadDisableConfirmation
            BillingConfirmation.CancelPlan -> s.pendingCancelConfirmation
            BillingConfirmation.ResumePlan -> s.pendingResumeConfirmation
        }
    }

    /**
     * The user confirmed: the question closes first, then its write runs with the confirmed value.
     * A second tap on a question already answered does nothing (null); the write also marks itself
     * busy before it first waits, so a second write can't start while it is out.
     */
    fun confirm(confirmation: BillingConfirmation): Job? {
        if (!isPending(confirmation)) return null
        dismiss(confirmation)
        return settings.launch {
            when (confirmation) {
                is BillingConfirmation.Charge -> executeConfirmedCharge(confirmation.amountUsd)
                is BillingConfirmation.SaveAutoReload ->
                    executeConfirmedSaveAutoReload(BillingAutoReloadSave(confirmation.threshold, confirmation.reloadTo))
                is BillingConfirmation.KeepGoing -> executeConfirmedKeepGoingChange(confirmation.enabled)
                is BillingConfirmation.PlanChange -> executeConfirmedPlanChange(confirmation.preview)
                BillingConfirmation.DisableAutoReload -> executeDisableAutoReload()
                BillingConfirmation.CancelPlan -> executeCancelSubscription()
                BillingConfirmation.ResumePlan -> executeResumeSubscription()
            }
        }
    }

    // MARK: Shared

    private fun busyOn(s: SettingsBillingState) = s.copy(busy = true)

    private fun busyOff(s: SettingsBillingState) = s.copy(busy = false)

    /** One billing write: [start] before the call, [end] and errors only while its scope holds. */
    private suspend fun mutation(
        scope: ProfileScope,
        start: (SettingsBillingState) -> SettingsBillingState,
        end: (SettingsBillingState) -> SettingsBillingState,
        work: suspend (Int) -> Unit,
    ) {
        val generation = settings.tasks.generation
        _state.update { start(it).copy(error = null, notice = null) }
        try {
            work(generation)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(error = e.chatMessage()) }
        } finally {
            if (settings.stillScoped(scope, generation)) _state.update(end)
        }
    }

    /** A mutation's answer: its notice and a reload, or its refusal (with the step-up when it needs one). */
    private suspend fun applyMutation(scope: ProfileScope, generation: Int, outcome: BillingMutationOutcome, done: String, refusedText: String) {
        if (!settings.stillScoped(scope, generation)) return
        if (outcome.ok) {
            _state.update { it.copy(notice = outcome.message ?: done) }
            load()
        } else {
            refused(scope, generation, outcome.message ?: outcome.error ?: refusedText, outcome.portalUrl, outcome.error)
        }
    }

    private companion object {
        val RETRYABLE_ERRORS = setOf("endpoint_unavailable", "rate_limited", "temporarily_unavailable", "timeout", "transport")

        /** Refusals a status read backs off from and retries (`use-charge-poller.test.ts`). */
        val TRANSIENT_POLL_ERRORS = RETRYABLE_ERRORS + "stripe_unavailable"
    }
}
