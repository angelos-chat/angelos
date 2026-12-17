package tech.route.angelos.android.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.BillingState
import tech.route.angelos.android.core.SubscriptionPreview
import tech.route.angelos.android.core.UsageBar
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.BillingChargePhase
import tech.route.angelos.android.model.BillingConfirmation
import tech.route.angelos.android.model.SettingsBillingController
import tech.route.angelos.android.model.SettingsBillingState
import tech.route.angelos.android.model.billingDollars
import tech.route.angelos.android.platform.copySensitiveToClipboard
import java.text.NumberFormat

/** Test tag on Billing's "Other amount" field. */
internal const val BILLING_AMOUNT_TAG = "settings-billing-amount"

/** Test tag on Billing's "Add credits…" row. */
internal const val BILLING_ADD_CREDITS_TAG = "settings-billing-add-credits"

/** Test tag on the top-up's progress line (charging, waiting, added, failed, unconfirmed). */
internal const val BILLING_CHARGE_PHASE_TAG = "settings-billing-charge-phase"

/** Test tag on "Allow billing changes…". */
internal const val BILLING_STEP_UP_TAG = "settings-billing-step-up"

/** Test tag on the step-up's device code. */
internal const val BILLING_STEP_UP_CODE_TAG = "settings-billing-step-up-code"

/** Test tag on a plan's row. */
internal fun billingTierTag(tierId: String) = "settings-billing-tier-$tierId"

/**
 * Settings ▸ Billing (`AdminBillingView`): the Nous Portal account's credits and plan. Every charge
 * and plan change asks first; a charge is followed until it settles, and one the gateway can't
 * confirm says so rather than "failed". A refusal that needs more permission offers the step-up,
 * whose code and page arrive from the gateway; the user approves it in the browser. The page is
 * under `FLAG_SECURE` (the core's `holds_secrets`).
 */
@Composable
internal fun SettingsBillingPane(model: AppModel, modifier: Modifier = Modifier) {
    val settings = model.settings
    val billing = settings.billing
    val state by billing.state.collectAsStateWithLifecycle()
    val shell by settings.shell.collectAsStateWithLifecycle()
    LaunchedEffect(shell.scope) { billing.load() }

    state.activeConfirmation?.let { BillingConfirmationDialog(billing, it) }

    Column(modifier) {
        SettingsScopeHeader(state.busy || state.billing?.isLoading == true) { billing.launchLoad() }
        if (settings.scopeOptions.isEmpty()) {
            NoConnectedGateway(stringResource(R.string.settings_page_billing))
            return@Column
        }
        MonoPage(Modifier.fillMaxSize()) {
            MonoBanner(state.error, state.notice)
            BillingRefusal(model, state)
            val account = state.billing?.value
            if (account != null) {
                BillingAccount(model, account)
                if (account.loggedIn) {
                    if (account.canCharge) BillingTopUp(billing, account, state)
                    BillingAutoReload(billing, account, state)
                    account.keepGoingOnCredits?.let { keepGoing ->
                        MonoGroup(note = stringResource(R.string.settings_billing_keep_going_note)) {
                            MonoSwitchRow(
                                stringResource(R.string.settings_billing_keep_going),
                                checked = keepGoing,
                                onCheckedChange = billing::requestKeepGoingChange,
                                enabled = !state.keepGoingBusy && !state.previewBusy,
                                modifier = Modifier.testTag("settings-billing-keep-going"),
                            )
                        }
                    }
                }
            } else {
                MonoGroup { MonoLoadRow(state.billing?.error) { billing.launchLoad() } }
            }
            BillingPlan(billing, state)
        }
    }
}

/**
 * The one question Billing asks at a time. Confirming closes it and runs its write with the value
 * it asked about; a second tap on it does nothing.
 */
@Composable
private fun BillingConfirmationDialog(billing: SettingsBillingController, confirmation: BillingConfirmation) {
    val title: String
    val message: String
    val confirmLabel: String
    when (confirmation) {
        is BillingConfirmation.Charge -> {
            title = stringResource(R.string.settings_billing_charge_title, confirmation.amountUsd)
            message = stringResource(R.string.settings_billing_charge_message, confirmation.amountUsd)
            confirmLabel = stringResource(R.string.settings_billing_charge_confirm)
        }
        is BillingConfirmation.SaveAutoReload -> {
            title = stringResource(
                if (confirmation.alreadyEnabled) R.string.settings_billing_update_auto_reload_title else R.string.settings_billing_turn_on_auto_reload_title,
            )
            message = stringResource(R.string.settings_billing_auto_reload_message, confirmation.threshold, confirmation.reloadTo)
            confirmLabel = stringResource(R.string.settings_billing_save)
        }
        is BillingConfirmation.KeepGoing -> {
            title = stringResource(if (confirmation.enabled) R.string.settings_billing_keep_going_on_title else R.string.settings_billing_keep_going_off_title)
            message = stringResource(
                if (confirmation.enabled) R.string.settings_billing_keep_going_on_message else R.string.settings_billing_keep_going_off_message,
            )
            confirmLabel = stringResource(R.string.settings_billing_change)
        }
        is BillingConfirmation.PlanChange -> {
            title = stringResource(
                R.string.settings_billing_plan_change_title,
                confirmation.preview.targetTierName ?: stringResource(R.string.settings_billing_this_plan),
            )
            message = planChangeMessage(confirmation.preview)
            confirmLabel = stringResource(R.string.settings_billing_change_plan)
        }
        BillingConfirmation.DisableAutoReload -> {
            title = stringResource(R.string.settings_billing_turn_off_title)
            message = stringResource(R.string.settings_billing_turn_off_message)
            confirmLabel = stringResource(R.string.settings_billing_turn_off)
        }
        BillingConfirmation.CancelPlan -> {
            title = stringResource(R.string.settings_billing_cancel_plan_title)
            message = stringResource(R.string.settings_billing_cancel_plan_message)
            confirmLabel = stringResource(R.string.settings_billing_cancel_plan_confirm)
        }
        BillingConfirmation.ResumePlan -> {
            title = stringResource(R.string.settings_billing_undo_title)
            message = stringResource(R.string.settings_billing_undo_message)
            confirmLabel = stringResource(R.string.settings_billing_undo)
        }
    }
    ConfirmDialog(
        title = title,
        message = message,
        confirmLabel = confirmLabel,
        destructive = confirmation.destructive,
        onConfirm = { billing.confirm(confirmation) },
        onDismiss = { billing.dismiss(confirmation) },
    )
}

/** What a plan change costs and when (`planChangeMessage`). */
@Composable
private fun planChangeMessage(preview: SubscriptionPreview): String {
    val parts = mutableListOf<String>()
    when (preview.effect) {
        "charge_now" -> parts += stringResource(
            R.string.settings_billing_charged_now,
            preview.amountDueNowCents?.let(::billingDollars) ?: stringResource(R.string.settings_billing_the_difference),
        )
        "scheduled" -> parts += stringResource(
            R.string.settings_billing_takes_effect,
            settingsDate(preview.effectiveAt) ?: stringResource(R.string.settings_billing_end_of_period),
        )
    }
    preview.monthlyCreditsDelta?.takeIf { it.isNotEmpty() }?.let { parts += stringResource(R.string.settings_billing_credits_delta, it) }
    preview.reason?.takeIf { it.isNotEmpty() }?.let { parts += it }
    return if (parts.isEmpty()) stringResource(R.string.settings_billing_plan_changes) else parts.joinToString(" ")
}

/**
 * A refusal from the billing server and what can be done about it: the step-up (approved by the
 * user in the browser), finishing a payment there, or the portal.
 */
@Composable
private fun ColumnScope.BillingRefusal(model: AppModel, state: SettingsBillingState) {
    if (state.refusalMessage == null && !state.needsStepUp && state.upgradeRecoveryUrl == null) return
    val settings = model.settings
    val billing = settings.billing
    val context = LocalContext.current
    val colors = AngelosTheme.colors
    MonoGroup(note = stringResource(R.string.settings_billing_step_up_note).takeIf { state.needsStepUp }) {
        var rows = 0
        fun gap() = rows++ > 0
        state.refusalMessage?.let {
            if (gap()) MonoDivider()
            MonoTextRow(it, color = colors.warning)
        }
        if (state.needsStepUp) {
            if (gap()) MonoDivider()
            MonoActionRow(
                stringResource(if (state.stepUpInProgress) R.string.settings_billing_waiting_approval else R.string.settings_billing_allow_changes),
                onClick = { billing.launchStartStepUp() },
                icon = Icons.Filled.Lock,
                enabled = !state.stepUpInProgress,
                modifier = Modifier.testTag(BILLING_STEP_UP_TAG),
            )
            state.stepUpUserCode?.let { code ->
                val label = stringResource(R.string.settings_billing_code)
                if (gap()) MonoDivider()
                MonoRow(label, value = code, mono = true, modifier = Modifier.testTag(BILLING_STEP_UP_CODE_TAG))
                if (gap()) MonoDivider()
                MonoActionRow(stringResource(R.string.settings_billing_copy_code), onClick = { copySensitiveToClipboard(context, label, code) })
            }
            state.stepUpVerificationUrl?.let { page ->
                if (gap()) MonoDivider()
                MonoActionRow(stringResource(R.string.settings_billing_open_approval), onClick = { settings.openValidatedExternalUrl(page) })
            }
            state.stepUpError?.let {
                if (gap()) MonoDivider()
                MonoTextRow(it, color = colors.danger)
            }
        }
        state.upgradeRecoveryUrl?.let { recovery ->
            if (gap()) MonoDivider()
            MonoActionRow(stringResource(R.string.settings_billing_finish_payment), onClick = { settings.openValidatedExternalUrl(recovery) })
        }
        state.refusalPortalUrl?.let { portal ->
            if (gap()) MonoDivider()
            MonoActionRow(stringResource(R.string.settings_billing_open_portal), onClick = { settings.openValidatedExternalUrl(portal) })
        }
    }
}

/** The account: who it is, what is left, the card, the monthly cap and usage. */
@Composable
private fun ColumnScope.BillingAccount(model: AppModel, account: BillingState) {
    MonoGroup(header = stringResource(R.string.settings_billing_account)) {
        if (!account.loggedIn) {
            MonoTextRow(stringResource(R.string.settings_billing_not_signed_in), muted = true)
            return@MonoGroup
        }
        var rows = 0
        fun gap() = rows++ > 0
        account.balanceDisplay?.let {
            if (gap()) MonoDivider()
            MonoRow(stringResource(R.string.settings_billing_credits), value = it)
        }
        account.orgName?.let { org ->
            if (gap()) MonoDivider()
            MonoRow(stringResource(R.string.settings_billing_account), value = listOfNotNull(org, account.role).joinToString(" · "))
        }
        val card = account.card
        val method = account.paymentMethod
        if (card != null) {
            if (gap()) MonoDivider()
            MonoRow(stringResource(R.string.settings_billing_card), value = card.display ?: card.masked)
        } else if (method != null) {
            if (gap()) MonoDivider()
            MonoRow(
                stringResource(R.string.settings_billing_pays_with),
                value = listOfNotNull(method.brand, method.last4?.let { "•••• $it" }, method.email).joinToString(" "),
            )
        }
        account.monthlyCap?.let { cap ->
            if (gap()) MonoDivider()
            MonoRow(stringResource(R.string.settings_billing_this_month), value = stringResource(R.string.settings_billing_of, cap.spentDisplay, cap.limitDisplay))
        }
        if (account.freeTierAccount) {
            if (gap()) MonoDivider()
            MonoTextRow(
                account.freeTierModel?.let { stringResource(R.string.settings_billing_free_tier_model, it) }
                    ?: stringResource(R.string.settings_billing_free_tier),
                muted = true,
            )
        }
        account.usage?.takeIf { it.available }?.let { usage ->
            usage.planBar?.let { bar ->
                if (gap()) MonoDivider()
                UsageBarRow(usage.planName ?: stringResource(R.string.settings_billing_plan), bar)
            }
            usage.topupBar?.let { bar ->
                if (gap()) MonoDivider()
                UsageBarRow(stringResource(R.string.settings_billing_top_up_bar), bar)
            }
            usage.renewsDisplay?.let {
                if (gap()) MonoDivider()
                MonoRow(stringResource(R.string.settings_billing_renews), value = it)
            }
        }
        account.planUsage?.gauges?.forEach { gauge ->
            if (gap()) MonoDivider()
            val left = NumberFormat.getPercentInstance().apply { maximumFractionDigits = 0 }.format(gauge.leftFraction)
            MeterRow(gauge.title.ifEmpty { gauge.label }, stringResource(R.string.settings_billing_percent_left, left), gauge.leftFraction)
        }
        account.portalUrl?.let { portal ->
            if (gap()) MonoDivider()
            MonoActionRow(stringResource(R.string.settings_billing_open_portal), onClick = { model.settings.openValidatedExternalUrl(portal) })
        }
    }
}

@Composable
private fun UsageBarRow(title: String, bar: UsageBar) =
    MeterRow(title, stringResource(R.string.settings_billing_left_of, bar.remainingDisplay, bar.totalDisplay), bar.fillFraction)

/** A title, what is left on its right, and a bar under them (`AdminUsageBarRow`). Static: it does not animate. */
@Composable
private fun MeterRow(title: String, detail: String, fraction: Double) {
    val colors = AngelosTheme.colors
    Column(Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 11.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(title, style = MaterialTheme.typography.bodyLarge, color = colors.text, modifier = Modifier.weight(1f))
            Text(detail, style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace, color = colors.muted)
        }
        LinearProgressIndicator(
            progress = { fraction.toFloat().coerceIn(0f, 1f) },
            color = colors.accent,
            trackColor = colors.border,
            modifier = Modifier.fillMaxWidth(),
        )
    }
}

/** Add credits: a preset or another amount, asked first, then followed until it settles. */
@Composable
private fun ColumnScope.BillingTopUp(billing: SettingsBillingController, account: BillingState, state: SettingsBillingState) {
    val (min, max) = billing.bounds()
    val amounts = NumberFormat.getNumberInstance().apply { maximumFractionDigits = 2 }
    val colors = AngelosTheme.colors
    MonoGroup(
        header = stringResource(R.string.settings_billing_add_credits_header),
        note = stringResource(R.string.settings_billing_top_up_note, amounts.format(min), amounts.format(max)),
    ) {
        if (account.chargePresets.isNotEmpty()) {
            MonoField {
                MonoSegmented(
                    options = account.chargePresets,
                    selected = state.selectedPresetUsd,
                    label = { preset ->
                        val index = account.chargePresets.indexOf(preset)
                        account.chargePresetsDisplay.getOrNull(index) ?: "$$preset"
                    },
                    onSelect = billing::selectPreset,
                    modifier = Modifier.testTag("settings-billing-presets"),
                )
            }
            MonoDivider()
        }
        MonoField {
            OutlinedTextField(
                state.customAmountText,
                billing::setCustomAmount,
                label = { Text(stringResource(R.string.settings_billing_other_amount)) },
                placeholder = { Text(stringResource(R.string.settings_billing_other_amount_prompt)) },
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal),
                singleLine = true,
                modifier = Modifier.fillMaxWidth().testTag(BILLING_AMOUNT_TAG),
            )
        }
        MonoDivider()
        MonoActionRow(
            stringResource(R.string.settings_billing_add_credits),
            onClick = billing::requestTopUpConfirmation,
            icon = Icons.Filled.Add,
            enabled = !state.busy && !state.chargeInFlight && !state.previewBusy,
            modifier = Modifier.testTag(BILLING_ADD_CREDITS_TAG),
        )
        val phase = state.chargePhase
        val (text, color) = when (phase) {
            BillingChargePhase.Idle -> null to null
            BillingChargePhase.Charging -> stringResource(R.string.settings_billing_charging) to colors.muted
            is BillingChargePhase.Polling -> stringResource(R.string.settings_billing_waiting) to colors.muted
            is BillingChargePhase.Settled -> stringResource(R.string.settings_billing_added, phase.amountUsd) to colors.success
            is BillingChargePhase.Failed -> phase.message to colors.danger
            is BillingChargePhase.Unconfirmed -> phase.message to colors.warning
        }
        if (text != null) {
            MonoDivider()
            MonoTextRow(text, color = color, modifier = Modifier.testTag(BILLING_CHARGE_PHASE_TAG))
        }
    }
}

/** Auto-Reload: below a threshold, the card tops credits back up to an amount. Saving and turning it off ask first. */
@Composable
private fun ColumnScope.BillingAutoReload(billing: SettingsBillingController, account: BillingState, state: SettingsBillingState) {
    val reload = account.autoReload
    val on = reload?.enabled == true
    MonoGroup(header = stringResource(R.string.settings_billing_auto_reload), note = stringResource(R.string.settings_billing_amounts_note)) {
        MonoRow(
            stringResource(R.string.settings_billing_status),
            value = if (reload != null && on) {
                stringResource(R.string.settings_billing_auto_reload_on, reload.thresholdDisplay, reload.reloadToDisplay)
            } else {
                stringResource(R.string.settings_value_off)
            },
        )
        reload?.card?.takeIf { it.kind != "none" }?.let { card ->
            MonoDivider()
            MonoRow(stringResource(R.string.settings_billing_card), value = listOfNotNull(card.brand, card.last4?.let { "•••• $it" }).joinToString(" "))
        }
        MonoDivider()
        MonoField {
            OutlinedTextField(
                state.autoReloadThresholdText,
                billing::setAutoReloadThreshold,
                label = { Text(stringResource(R.string.settings_billing_below)) },
                placeholder = { Text("10") },
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal),
                singleLine = true,
                modifier = Modifier.fillMaxWidth().testTag("settings-billing-reload-below"),
            )
        }
        MonoField {
            OutlinedTextField(
                state.autoReloadTargetText,
                billing::setAutoReloadTarget,
                label = { Text(stringResource(R.string.settings_billing_back_to)) },
                placeholder = { Text("50") },
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal),
                singleLine = true,
                modifier = Modifier.fillMaxWidth().testTag("settings-billing-reload-back-to"),
            )
        }
        MonoDivider()
        MonoActionRow(
            stringResource(if (on) R.string.settings_billing_save_auto_reload else R.string.settings_billing_turn_on_auto_reload),
            onClick = billing::requestSaveAutoReload,
            icon = Icons.Filled.Refresh,
            enabled = !state.busy && !state.previewBusy,
            modifier = Modifier.testTag("settings-billing-reload-save"),
        )
        if (on) {
            MonoDivider()
            MonoActionRow(
                stringResource(R.string.settings_billing_turn_off_auto_reload),
                onClick = billing::requestDisableAutoReload,
                destructive = true,
                enabled = !state.busy && !state.previewBusy,
                modifier = Modifier.testTag("settings-billing-reload-off"),
            )
        }
    }
}

/** The plan: the current one and what is scheduled, the plans on offer (previewed, then asked), and cancelling. */
@Composable
private fun ColumnScope.BillingPlan(billing: SettingsBillingController, state: SettingsBillingState) {
    val colors = AngelosTheme.colors
    val idle = !state.busy && !state.previewBusy
    MonoGroup(header = stringResource(R.string.settings_billing_plan), note = stringResource(R.string.settings_billing_plan_note)) {
        val subscription = state.subscription?.value
        if (subscription == null) {
            MonoLoadRow(state.subscription?.error) { billing.launchLoad() }
            return@MonoGroup
        }
        var rows = 0
        fun gap() = rows++ > 0
        val current = subscription.current
        if (current != null) {
            if (gap()) MonoDivider()
            MonoRow(stringResource(R.string.settings_billing_plan), value = current.tierName ?: stringResource(R.string.settings_billing_plan_none))
            current.creditsRemaining?.let {
                if (gap()) MonoDivider()
                MonoRow(stringResource(R.string.settings_billing_credits_left), value = it)
            }
            settingsDate(current.cycleEndsAt)?.let {
                if (gap()) MonoDivider()
                MonoRow(stringResource(R.string.settings_billing_renews), value = it)
            }
            (current.pendingDowngradeDisplay ?: current.pendingDowngradeTierName)?.let { pending ->
                if (gap()) MonoDivider()
                val whenText = settingsDate(current.pendingDowngradeAt)
                MonoTextRow(
                    if (whenText != null) {
                        stringResource(R.string.settings_billing_changes_to_on, pending, whenText)
                    } else {
                        stringResource(R.string.settings_billing_changes_to, pending)
                    },
                    muted = true,
                )
            }
            if (current.cancelAtPeriodEnd) {
                if (gap()) MonoDivider()
                val ends = current.cancellationEffectiveDisplay ?: settingsDate(current.cancellationEffectiveAt)
                    ?: stringResource(R.string.settings_billing_ends_with_period)
                MonoTextRow(stringResource(R.string.settings_billing_ends, ends), color = colors.warning)
            }
            if (current.cancelAtPeriodEnd || current.pendingDowngradeTierName != null) {
                if (gap()) MonoDivider()
                MonoActionRow(
                    stringResource(R.string.settings_billing_undo_change),
                    onClick = billing::requestResumeSubscription,
                    enabled = idle,
                    modifier = Modifier.testTag("settings-billing-undo"),
                )
            }
        }
        for (tier in subscription.tiers) {
            if (gap()) MonoDivider()
            MonoRow(
                tier.name,
                subtitle = listOfNotNull(
                    tier.dollarsPerMonthDisplay,
                    tier.monthlyCredits?.let { stringResource(R.string.settings_billing_tier_credits, it) },
                ).joinToString(" · "),
                enabled = !tier.isCurrent && tier.isEnabled && subscription.canChangePlan && idle,
                onClick = { billing.launchBeginPlanChange(tier.tierId) },
                modifier = Modifier.testTag(billingTierTag(tier.tierId)),
                trailing = if (tier.isCurrent) {
                    { Icon(Icons.Filled.Check, contentDescription = null, tint = colors.accent, modifier = Modifier.size(20.dp)) }
                } else {
                    null
                },
            )
        }
        if (current?.tierId != null && !current.cancelAtPeriodEnd && subscription.canChangePlan) {
            if (gap()) MonoDivider()
            MonoActionRow(
                stringResource(R.string.settings_billing_cancel_plan),
                onClick = billing::requestCancelPlan,
                destructive = true,
                enabled = idle,
                modifier = Modifier.testTag("settings-billing-cancel-plan"),
            )
        }
        if (!subscription.canChangePlan) {
            if (gap()) MonoDivider()
            MonoTextRow(
                stringResource(if (subscription.isAdmin) R.string.settings_billing_plan_not_changeable else R.string.settings_billing_plan_admin_only),
                muted = true,
            )
        }
    }
}
