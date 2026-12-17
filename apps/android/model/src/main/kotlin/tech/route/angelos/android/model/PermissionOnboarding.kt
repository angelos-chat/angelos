package tech.route.angelos.android.model

import tech.route.angelos.android.core.GatewayConfig
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * A permission the onboarding explains and asks for, in the order it asks (PLAN item 11): local
 * network first (P2P and LAN gateways need it before their first dial), then notifications
 * (replies, approvals), then the camera, which only QR pairing uses.
 */
enum class PermissionStep { LocalNetwork, Notifications, Camera }

/** What the platform says about one permission now. */
enum class PermissionStatus {
    /** Not on this OS version or device (local network before Android 17, a device with no camera). */
    NotApplicable,
    Granted,

    /** Never asked: the system dialog will show. */
    NotRequested,

    /** Refused, and the system dialog can still show. */
    Denied,

    /** Refused for good ("don't ask again"): only the app's page in system settings can grant it. */
    Blocked,
    ;

    val canRequest: Boolean get() = this == NotRequested || this == Denied

    /** Still worth asking about: neither granted nor absent on this device. */
    val isOpen: Boolean get() = this != Granted && this != NotApplicable
}

/** The onboarding's saved progress (`Preferences.permissionOnboarding`). */
data class PermissionOnboardingRecord(
    /** It ran to its end (or there was nothing to ask): it never shows at launch again. */
    val completed: Boolean = false,
    /** Steps answered or skipped, so a restart resumes at the next one. */
    val handled: Set<PermissionStep> = emptySet(),
    /** Permissions this app asked the system for at least once: tells "refused for good" from "never asked". */
    val requested: Set<PermissionStep> = emptySet(),
)

/** Why the onboarding is on screen. */
enum class OnboardingTrigger {
    /** The first run, before the first gateway. */
    Launch,

    /** The first P2P gateway was just added while local network access is still missing. */
    FirstP2pGateway,
}

/** One showing of the onboarding: its steps in order and the one on screen. */
data class OnboardingSession(
    val trigger: OnboardingTrigger,
    val steps: List<PermissionStep>,
    val index: Int = 0,
) {
    val current: PermissionStep get() = steps[index]
}

/** The onboarding's rules, free of any platform API. */
object PermissionOnboardingRules {
    /**
     * A permission's [PermissionStatus]. Android only says whether to show a rationale, which is
     * true after a refusal the dialog can still follow and false both before the first ask and
     * after "don't ask again"; [requested] tells those two apart.
     */
    fun status(applicable: Boolean, granted: Boolean, requested: Boolean, showRationale: Boolean): PermissionStatus = when {
        !applicable -> PermissionStatus.NotApplicable
        granted -> PermissionStatus.Granted
        showRationale -> PermissionStatus.Denied
        requested -> PermissionStatus.Blocked
        else -> PermissionStatus.NotRequested
    }

    /**
     * The first run's steps, in [PermissionStep] order: the open ones not yet answered or skipped.
     * None once it completed, and none on an install that already has gateways (past its first
     * run: the in-context prompts and Settings cover it).
     */
    fun firstRunSteps(
        record: PermissionOnboardingRecord,
        statuses: Map<PermissionStep, PermissionStatus>,
        hasGateways: Boolean,
    ): List<PermissionStep> {
        if (record.completed || hasGateways) return emptyList()
        return PermissionStep.entries.filter { step ->
            step !in record.handled && statuses[step]?.isOpen == true
        }
    }
}

/**
 * The permission onboarding's state: shown once at the first run, resumed after a restart, and
 * again for local network alone when the first P2P gateway is added without it. Platform code
 * reads each permission's [PermissionStatus], asks the system, and reports back here.
 */
class PermissionOnboarding(private val preferences: Preferences) {
    private val _record = MutableStateFlow(preferences.permissionOnboarding())
    val record: StateFlow<PermissionOnboardingRecord> = _record.asStateFlow()

    private val _session = MutableStateFlow<OnboardingSession?>(null)
    val session: StateFlow<OnboardingSession?> = _session.asStateFlow()

    /**
     * Asked or offered ("Not now") in this process: an in-context prompt does not ask the same
     * permission again straight after.
     */
    private val askedThisRun = mutableSetOf<PermissionStep>()

    /** P2P gateways seen at the last [observeGateways]; `null` until the first (the registry as loaded). */
    private var knownP2p: Boolean? = null

    /** Starts the onboarding for [trigger] if it has anything to ask; a first run with nothing to ask completes. */
    fun start(trigger: OnboardingTrigger, statuses: Map<PermissionStep, PermissionStatus>, hasGateways: Boolean) {
        if (_session.value != null) return
        when (trigger) {
            OnboardingTrigger.Launch -> {
                val record = _record.value
                if (record.completed) return
                val steps = PermissionOnboardingRules.firstRunSteps(record, statuses, hasGateways)
                if (steps.isEmpty()) {
                    save(record.copy(completed = true))
                } else {
                    _session.value = OnboardingSession(trigger, steps)
                }
            }
            OnboardingTrigger.FirstP2pGateway -> {
                if (statuses[PermissionStep.LocalNetwork]?.isOpen == true && !wasAskedThisRun(PermissionStep.LocalNetwork)) {
                    _session.value = OnboardingSession(trigger, listOf(PermissionStep.LocalNetwork))
                }
            }
        }
    }

    /** Follows the gateway list: the first P2P gateway added in this run may start the local network step. */
    fun observeGateways(gateways: List<GatewayConfig>, statuses: Map<PermissionStep, PermissionStatus>) {
        val hasP2p = gateways.any { it.isP2p }
        val before = knownP2p
        knownP2p = hasP2p
        if (before == false && hasP2p) start(OnboardingTrigger.FirstP2pGateway, statuses, hasGateways = true)
    }

    /** The system was asked for [step]'s permission (from here, Settings, or a failed connect's "Allow"). */
    fun markRequested(step: PermissionStep) {
        askedThisRun += step
        val record = _record.value
        if (step !in record.requested) save(record.copy(requested = record.requested + step))
    }

    fun wasAskedThisRun(step: PermissionStep): Boolean = step in askedThisRun

    /** The system dialog for the step on screen answered (either way): on to the next. */
    fun answered(step: PermissionStep) {
        if (_session.value?.current == step) advance()
    }

    /** "Not now" on the step on screen. */
    fun skip() {
        val session = _session.value ?: return
        askedThisRun += session.current
        advance()
    }

    /** Statuses read again (the app came back from system settings): a step granted meanwhile moves on. */
    fun refresh(statuses: Map<PermissionStep, PermissionStatus>) {
        while (true) {
            val session = _session.value ?: return
            if (statuses[session.current]?.isOpen != false) return
            advance()
        }
    }

    private fun advance() {
        val session = _session.value ?: return
        val record = _record.value
        save(record.copy(handled = record.handled + session.current))
        if (session.index + 1 < session.steps.size) {
            _session.value = session.copy(index = session.index + 1)
        } else {
            _session.value = null
            save(_record.value.copy(completed = true))
        }
    }

    private fun save(record: PermissionOnboardingRecord) {
        _record.value = record
        preferences.setPermissionOnboarding(record)
    }
}
