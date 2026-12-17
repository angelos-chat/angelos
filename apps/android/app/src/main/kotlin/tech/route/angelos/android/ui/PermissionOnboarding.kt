package tech.route.angelos.android.ui

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Notifications
import androidx.compose.material3.Button
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.painter.Painter
import androidx.compose.ui.graphics.vector.rememberVectorPainter
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.designsystem.AngelosDialog
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ConnectionState
import tech.route.angelos.android.model.OnboardingSession
import tech.route.angelos.android.model.OnboardingTrigger
import tech.route.angelos.android.model.PermissionStatus
import tech.route.angelos.android.model.PermissionStep
import tech.route.angelos.android.platform.notificationPermissionAsked
import tech.route.angelos.android.platform.openAppSettings
import tech.route.angelos.android.platform.rememberAppPermissions

/** Test tags of the onboarding and Settings ▸ Permissions. */
const val ONBOARDING_TAG = "permission-onboarding"
const val ONBOARDING_STEP_COUNT_TAG = "permission-onboarding-count"
const val ONBOARDING_ALLOW_TAG = "permission-onboarding-allow"
const val ONBOARDING_SKIP_TAG = "permission-onboarding-skip"
const val GATEWAY_ALLOW_LOCAL_NETWORK_TAG = "gateway-allow-local-network"
const val CHAT_ALLOW_LOCAL_NETWORK_TAG = "chat-allow-local-network"

fun onboardingStepTag(step: PermissionStep) = "permission-onboarding-step-${step.name}"
fun permissionRowTag(step: PermissionStep) = "settings-permission-${step.name}"
fun permissionGrantTag(step: PermissionStep) = "settings-permission-grant-${step.name}"
fun permissionSettingsTag(step: PermissionStep) = "settings-permission-settings-${step.name}"

/**
 * The permission onboarding (PLAN item 11), a full-screen dialog over the app: at the first run,
 * before the first gateway, it explains and asks for local network, notifications and the camera,
 * one step at a time, each with "Not now"; and when the first P2P gateway is added while local
 * network access is still missing, that step alone. Its progress is saved in the preferences.
 */
@Composable
fun PermissionOnboardingHost(model: AppModel) {
    val onboarding = model.permissionOnboarding
    val permissions = rememberAppPermissions()
    val gatewaysLoaded by model.gatewaysLoaded.collectAsStateWithLifecycle()
    val gateways by model.gateways.collectAsStateWithLifecycle()
    val record by onboarding.record.collectAsStateWithLifecycle()
    val session by onboarding.session.collectAsStateWithLifecycle()
    val resumes = rememberResumeCount()
    LaunchedEffect(gatewaysLoaded, gateways) {
        if (!gatewaysLoaded) return@LaunchedEffect
        val statuses = permissions.statuses(onboarding.record.value)
        onboarding.observeGateways(gateways, statuses)
        onboarding.start(OnboardingTrigger.Launch, statuses, hasGateways = gateways.isNotEmpty())
    }
    // Back from the system's settings (or its dialog): a step granted meanwhile moves on, and
    // local network access granted there redials the gateways that failed without it.
    var localNetworkGranted by remember { mutableStateOf<Boolean?>(null) }
    LaunchedEffect(resumes, record) {
        val statuses = permissions.statuses(record)
        onboarding.refresh(statuses)
        val granted = statuses[PermissionStep.LocalNetwork] == PermissionStatus.Granted
        if (localNetworkGranted == false && granted) {
            model.clearLocalNetworkPermissionNeeded()
            model.connectAll()
        }
        localNetworkGranted = granted
    }
    val request = rememberPermissionRequester(model) { step, _ -> onboarding.answered(step) }
    val shown = session ?: return
    val status = remember(shown, record, resumes) { permissions.status(shown.current, record) }
    // The dialog is outside `AngelosApp`, which sets the app language's direction: set it here too.
    val i18n by model.i18n.state.collectAsStateWithLifecycle()
    CompositionLocalProvider(LocalLayoutDirection provides if (i18n.isRTL) LayoutDirection.Rtl else LayoutDirection.Ltr) {
        PermissionOnboardingDialog(
            session = shown,
            status = status,
            onAllow = { request(shown.current) },
            onSkip = onboarding::skip,
        )
    }
}

@Composable
private fun PermissionOnboardingDialog(
    session: OnboardingSession,
    status: PermissionStatus,
    onAllow: () -> Unit,
    onSkip: () -> Unit,
) {
    val step = session.current
    // Back is "Not now" for the step on screen; a tap outside does nothing (there is no outside).
    AngelosDialog(
        onDismissRequest = onSkip,
        properties = DialogProperties(usePlatformDefaultWidth = false, dismissOnClickOutside = false),
    ) {
        Surface(modifier = Modifier.fillMaxSize().testTag(ONBOARDING_TAG)) {
            Column(
                modifier = Modifier.fillMaxSize().safeDrawingPadding().padding(24.dp),
            ) {
                if (session.steps.size > 1) {
                    Text(
                        stringResource(R.string.onboarding_step_count, session.index + 1, session.steps.size),
                        style = MaterialTheme.typography.labelLarge,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.testTag(ONBOARDING_STEP_COUNT_TAG),
                    )
                    Spacer(Modifier.height(8.dp))
                    LinearProgressIndicator(
                        progress = { (session.index + 1f) / session.steps.size },
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
                Column(
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxWidth()
                        .verticalScroll(rememberScrollState())
                        .padding(vertical = 32.dp)
                        .testTag(onboardingStepTag(step)),
                    verticalArrangement = Arrangement.spacedBy(16.dp, Alignment.CenterVertically),
                ) {
                    Icon(
                        step.icon(),
                        contentDescription = null,
                        tint = MaterialTheme.colorScheme.primary,
                        modifier = Modifier.size(48.dp),
                    )
                    Text(
                        stringResource(step.onboardingTitle),
                        style = MaterialTheme.typography.headlineSmall,
                        modifier = Modifier.semantics { heading() },
                    )
                    Text(
                        stringResource(step.onboardingBody),
                        style = MaterialTheme.typography.bodyLarge,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Button(
                    onClick = onAllow,
                    modifier = Modifier.fillMaxWidth().testTag(ONBOARDING_ALLOW_TAG),
                ) {
                    Text(
                        stringResource(
                            if (status == PermissionStatus.Blocked) R.string.permission_open_settings else R.string.onboarding_allow,
                        ),
                    )
                }
                TextButton(
                    onClick = onSkip,
                    modifier = Modifier.fillMaxWidth().testTag(ONBOARDING_SKIP_TAG),
                ) {
                    Text(stringResource(R.string.onboarding_not_now))
                }
            }
        }
    }
}

/**
 * Settings ▸ Permissions: each permission this device has, its state, and "Grant" (the
 * system dialog) or "Open Settings" (the app's system page, once Android no longer asks).
 */
@Composable
internal fun PermissionsSection(model: AppModel) {
    val context = LocalContext.current
    val permissions = rememberAppPermissions()
    val record by model.permissionOnboarding.record.collectAsStateWithLifecycle()
    val resumes = rememberResumeCount()
    var answers by remember { mutableIntStateOf(0) }
    val request = rememberPermissionRequester(model) { _, _ -> answers++ }
    val statuses = remember(record, resumes, answers) { permissions.statuses(record) }
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        for (step in PermissionStep.entries) {
            val status = statuses.getValue(step)
            if (status == PermissionStatus.NotApplicable) continue
            Row(
                modifier = Modifier.fillMaxWidth().testTag(permissionRowTag(step)).semantics(mergeDescendants = true) {},
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(modifier = Modifier.weight(1f).padding(end = 12.dp)) {
                    Text(stringResource(step.title), style = MaterialTheme.typography.bodyLarge)
                    Text(
                        stringResource(step.detail),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Text(
                        stringResource(status.label),
                        style = MaterialTheme.typography.labelMedium,
                        color = if (status == PermissionStatus.Granted) {
                            MaterialTheme.colorScheme.primary
                        } else {
                            MaterialTheme.colorScheme.onSurfaceVariant
                        },
                    )
                }
                when {
                    status.canRequest -> TextButton(
                        onClick = { request(step) },
                        modifier = Modifier.testTag(permissionGrantTag(step)),
                    ) { Text(stringResource(R.string.permission_grant)) }
                    status == PermissionStatus.Blocked -> TextButton(
                        onClick = { openAppSettings(context) },
                        modifier = Modifier.testTag(permissionSettingsTag(step)),
                    ) { Text(stringResource(R.string.permission_open_settings)) }
                }
            }
        }
    }
}

/**
 * Asks the system for a step's permission, or opens the app's system settings once Android no
 * longer shows its dialog. Records the ask ([tech.route.angelos.android.model.PermissionOnboarding.markRequested]),
 * and on an answer redials for local network and tells the notification deliverer for notifications.
 */
@Composable
internal fun rememberPermissionRequester(
    model: AppModel,
    onResult: (PermissionStep, Boolean) -> Unit = { _, _ -> },
): (PermissionStep) -> Unit {
    val context = LocalContext.current
    val permissions = rememberAppPermissions()
    val currentOnResult by rememberUpdatedState(onResult)
    var pending by remember { mutableStateOf<PermissionStep?>(null) }
    val launcher = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        val step = pending ?: return@rememberLauncherForActivityResult
        pending = null
        when (step) {
            PermissionStep.LocalNetwork -> if (granted) {
                model.clearLocalNetworkPermissionNeeded()
                model.connectAll()
            }
            PermissionStep.Notifications -> context.notificationPermissionAsked(granted)
            PermissionStep.Camera -> Unit
        }
        currentOnResult(step, granted)
    }
    return remember(model, permissions, launcher) {
        { step ->
            val status = permissions.status(step, model.permissionOnboarding.record.value)
            when {
                status.canRequest -> {
                    pending = step
                    model.permissionOnboarding.markRequested(step)
                    launcher.launch(permissions.permissionName(step))
                }
                status == PermissionStatus.Blocked -> openAppSettings(context)
                else -> currentOnResult(step, status == PermissionStatus.Granted)
            }
        }
    }
}

/**
 * The [gateways] whose connect failed while local network access is not granted and that may need
 * it (an app-side check: [AppModel.gatewayMayNeedLocalNetwork]), so the failure says so, with "Allow".
 */
@Composable
internal fun rememberLocalNetworkMissing(
    model: AppModel,
    gateways: List<GatewayConfig>,
    connections: Map<String, ConnectionState>,
): Set<String> {
    val permissions = rememberAppPermissions()
    val record by model.permissionOnboarding.record.collectAsStateWithLifecycle()
    val resumes = rememberResumeCount()
    val failed = gateways.filter { !it.paused && connections[it.id] is ConnectionState.Failed }
    val missing = permissions.status(PermissionStep.LocalNetwork, record).isOpen
    val ids by produceState(emptySet(), failed, missing, resumes) {
        value = if (missing) failed.filter { model.gatewayMayNeedLocalNetwork(it) }.map { it.id }.toSet() else emptySet()
    }
    return ids
}

/** Counts this screen's resumes: permissions are read again after the system's settings or dialog. */
@Composable
private fun rememberResumeCount(): Int {
    val owner = LocalLifecycleOwner.current
    var count by remember { mutableIntStateOf(0) }
    DisposableEffect(owner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) count++
        }
        owner.lifecycle.addObserver(observer)
        onDispose { owner.lifecycle.removeObserver(observer) }
    }
    return count
}

@Composable
private fun PermissionStep.icon(): Painter = when (this) {
    PermissionStep.LocalNetwork -> painterResource(R.drawable.ic_local_network)
    PermissionStep.Notifications -> rememberVectorPainter(Icons.Filled.Notifications)
    PermissionStep.Camera -> painterResource(R.drawable.ic_qr_scan)
}

@get:StringRes
private val PermissionStep.title: Int
    get() = when (this) {
        PermissionStep.LocalNetwork -> R.string.permission_local_network
        PermissionStep.Notifications -> R.string.permission_notifications
        PermissionStep.Camera -> R.string.permission_camera
    }

@get:StringRes
private val PermissionStep.detail: Int
    get() = when (this) {
        PermissionStep.LocalNetwork -> R.string.permission_local_network_detail
        PermissionStep.Notifications -> R.string.permission_notifications_detail
        PermissionStep.Camera -> R.string.permission_camera_detail
    }

@get:StringRes
private val PermissionStep.onboardingTitle: Int
    get() = when (this) {
        PermissionStep.LocalNetwork -> R.string.onboarding_local_network_title
        PermissionStep.Notifications -> R.string.onboarding_notifications_title
        PermissionStep.Camera -> R.string.onboarding_camera_title
    }

@get:StringRes
private val PermissionStep.onboardingBody: Int
    get() = when (this) {
        PermissionStep.LocalNetwork -> R.string.onboarding_local_network_body
        PermissionStep.Notifications -> R.string.onboarding_notifications_body
        PermissionStep.Camera -> R.string.onboarding_camera_body
    }

@get:StringRes
private val PermissionStatus.label: Int
    get() = when (this) {
        PermissionStatus.Granted, PermissionStatus.NotApplicable -> R.string.permission_state_granted
        PermissionStatus.NotRequested -> R.string.permission_state_not_requested
        PermissionStatus.Denied, PermissionStatus.Blocked -> R.string.permission_state_denied
    }
