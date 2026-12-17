package tech.route.angelos.android.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.StringRes
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.PrimaryTabRow
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Tab
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentType
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.core.text.BidiFormatter
import androidx.core.text.TextDirectionHeuristicsCompat
import tech.route.angelos.android.R
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.SshKey
import tech.route.angelos.android.core.p2pKeyFingerprint
import tech.route.angelos.android.designsystem.AngelosAlertDialog
import tech.route.angelos.android.designsystem.AngelosDialog
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.CREDENTIAL_PASSWORD
import tech.route.angelos.android.model.DEFAULT_GATEWAY_API_PATH
import tech.route.angelos.android.model.DirectAddressState
import tech.route.angelos.android.model.P2pPairingInboxItem
import tech.route.angelos.android.model.caFingerprintSha256
import tech.route.angelos.android.model.composeSshGatewayEndpoint
import tech.route.angelos.android.model.formatUserError
import tech.route.angelos.android.model.isLocalNetworkEndpoint
import tech.route.angelos.android.model.isLocalNetworkPermissionError
import tech.route.angelos.android.model.isPassword
import tech.route.angelos.android.model.samePasswordTarget
import tech.route.angelos.android.model.sshApiPathFromEndpoint
import tech.route.angelos.android.model.sshHostLocalNetworkUrl
import tech.route.angelos.android.model.suggestedDirectServerName
import tech.route.angelos.android.platform.LOCAL_NETWORK_PERMISSION_NAME
import tech.route.angelos.android.platform.AndroidFileSharer
import tech.route.angelos.android.platform.LocalNetworkPermissionBanner
import tech.route.angelos.android.platform.SecureWindow
import tech.route.angelos.android.platform.hasLocalNetworkPermission
import tech.route.angelos.android.platform.openAppSettings
import tech.route.angelos.android.platform.secretDialogProperties
import java.io.File
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

sealed interface ProbeUiState {
    data object Idle : ProbeUiState
    data object Running : ProbeUiState
    data class Succeeded(val millis: Long) : ProbeUiState
    data class Failed(val message: String) : ProbeUiState
}

private data class PendingCaImport(
    val pem: String,
    val fingerprintSha256: String,
)

internal const val GATEWAY_EDITOR_TAG = "gateway-editor"
internal const val GATEWAY_TOKEN_FIELD_TAG = "gateway-token-field"
internal const val GATEWAY_USERNAME_FIELD_TAG = "gateway-username-field"
internal const val GATEWAY_PASSWORD_FIELD_TAG = "gateway-password-field"
internal const val GATEWAY_SIGN_OUT_BUTTON_TAG = "gateway-sign-out-button"
internal const val GATEWAY_SIGN_IN_AGAIN_BUTTON_TAG = "gateway-sign-in-again-button"
internal const val GATEWAY_INSECURE_WARNING_TAG = "gateway-insecure-warning"
internal const val GATEWAY_PAUSE_SWITCH_TAG = "gateway-pause-switch"

private enum class GatewayEditorTab(val mode: String, @param:StringRes val label: Int) {
    P2p("p2p", R.string.gateway_tab_p2p),
    Direct("remote", R.string.gateway_tab_direct),
    Ssh("ssh", R.string.gateway_tab_ssh),
}

/**
 * The one screen that adds or edits a gateway, with P2P (the default for a new one), Direct and SSH
 * tabs. Editing opens on the gateway's own mode: a P2P gateway keeps it, and a Direct or SSH one may
 * switch between those two only.
 */
@Composable
fun GatewayEditorDialog(
    model: AppModel,
    existing: GatewayConfig?,
    defaultOperatorName: String,
    isCompact: Boolean,
    defaultMakeActive: Boolean = false,
    hasOtherGateways: Boolean = !defaultMakeActive,
    incomingPairingItem: Pair<Long, P2pPairingInboxItem>? = null,
    onConsumeIncomingPairingItem: (Long) -> Unit = {},
    onDiscardIncomingPairingItem: (Long) -> Unit = onConsumeIncomingPairingItem,
    onOpenIncomingPairingLink: (() -> Unit)? = null,
    onDismiss: () -> Unit,
) {
    val isNew = existing == null
    val context = LocalContext.current
    val scope = rememberCoroutineScope()

    val gateways by model.gateways.collectAsState()
    val liveExisting = existing?.let { saved -> gateways.firstOrNull { it.id == saved.id } ?: saved }
    val isPaused = liveExisting?.paused == true

    var name by rememberSaveable(existing?.id) { mutableStateOf(existing?.name ?: "") }
    var nameEdited by rememberSaveable(existing?.id) { mutableStateOf(!isNew) }
    var mode by rememberSaveable(existing?.id) { mutableStateOf(existing?.mode ?: "p2p") }
    val isSshMode = mode == "ssh"
    val isP2pMode = mode == "p2p"
    val selectedTab = when {
        isP2pMode -> GatewayEditorTab.P2p
        isSshMode -> GatewayEditorTab.Ssh
        else -> GatewayEditorTab.Direct
    }
    val savedEndpoint = existing?.endpoint
    val directSavedEndpoint = savedEndpoint.takeUnless { existing?.mode == "ssh" || existing?.mode == "p2p" }
    val initialDirect = remember(directSavedEndpoint) { DirectAddressState.initial(directSavedEndpoint) }
    var address by rememberSaveable(existing?.id) { mutableStateOf(initialDirect.address) }
    var toggledThisSession by rememberSaveable(existing?.id) { mutableStateOf(initialDirect.toggledThisSession) }
    var toggleSecure by rememberSaveable(existing?.id) { mutableStateOf(initialDirect.toggleSecure) }
    var apiPath by rememberSaveable(existing?.id) { mutableStateOf(initialDirect.apiPath) }
    var advancedExpanded by rememberSaveable(existing?.id) { mutableStateOf(initialDirect.advancedExpanded) }
    val directState = DirectAddressState(
        savedEndpoint = directSavedEndpoint,
        address = address,
        toggledThisSession = toggledThisSession,
        toggleSecure = toggleSecure,
        apiPath = apiPath,
        advancedExpanded = advancedExpanded,
    )
    val parsedAddress = directState.parsedAddress
    val secure = directState.secure
    val insecurePublicHost = directState.insecurePublicHost
    val directEndpoint = directState.endpoint
    val initialSshApiPath = remember(existing?.mode, savedEndpoint, existing?.sshRemotePort) {
        if (existing?.mode == "ssh") sshApiPathFromEndpoint(savedEndpoint, existing.sshRemotePort) else ""
    }
    var sshApiPath by rememberSaveable(existing?.id) { mutableStateOf(initialSshApiPath) }
    val invalidAddressMessage = stringResource(R.string.gateway_address_error)
    var sshHost by rememberSaveable(existing?.id) { mutableStateOf(existing?.sshHost ?: "") }
    var sshUser by rememberSaveable(existing?.id) { mutableStateOf(existing?.sshUser ?: "") }
    var sshPortText by rememberSaveable(existing?.id) { mutableStateOf(existing?.sshPort?.toString() ?: "") }
    var sshRemotePortText by rememberSaveable(existing?.id) { mutableStateOf(existing?.sshRemotePort?.toString() ?: "") }
    var sshKeyId by rememberSaveable(existing?.id) { mutableStateOf(existing?.sshKeyId) }
    var sshPublicKey by remember { mutableStateOf<String?>(null) }
    var sshKeyBusy by remember { mutableStateOf(false) }
    var credentialKind by rememberSaveable(existing?.id) { mutableStateOf(existing?.credentialKind ?: CREDENTIAL_PASSWORD) }
    val effectiveCredentialKind = if (isSshMode && credentialKind == CREDENTIAL_PASSWORD) "session_token" else credentialKind
    val isPasswordKind = !isP2pMode && !isSshMode && effectiveCredentialKind == CREDENTIAL_PASSWORD
    // Session tokens, tickets, and passwords are secrets: NEVER persist in saved instance state.
    var token by remember { mutableStateOf("") }
    var authUsername by rememberSaveable(existing?.id) { mutableStateOf(existing?.authUsername ?: "") }
    var authPassword by remember { mutableStateOf("") }
    var reSignIn by remember(existing?.id) { mutableStateOf(false) }
    var signingOut by remember { mutableStateOf(false) }
    DisposableEffect(Unit) { onDispose { authPassword = ""; token = "" } }
    val dismiss = {
        authPassword = ""
        token = ""
        // A recreated editor still displays terminal outcomes until it is explicitly closed.
        if (isNew) model.clearP2pRedeemState()
        onDismiss()
    }
    var operatorName by rememberSaveable(existing?.id) {
        mutableStateOf(existing?.operatorName ?: defaultOperatorName)
    }
    var runsOnThisDevice by rememberSaveable(existing?.id) { mutableStateOf(existing?.runsOnThisMac ?: false) }
    var makeActive by rememberSaveable(existing?.id) { mutableStateOf(existing?.isActive ?: defaultMakeActive) }
    LaunchedEffect(liveExisting?.paused, liveExisting?.isActive) {
        if (liveExisting != null) makeActive = liveExisting.isActive
    }
    var pinnedCaPem by rememberSaveable(existing?.id) { mutableStateOf(existing?.pinnedCaPem) }
    var pendingCaImport by remember { mutableStateOf<PendingCaImport?>(null) }
    var errorMessage by remember { mutableStateOf<String?>(null) }
    var authError by remember { mutableStateOf<String?>(null) }
    var probeState by remember { mutableStateOf<ProbeUiState>(ProbeUiState.Idle) }
    var probeToken by remember { mutableIntStateOf(0) }
    var probeJob by remember { mutableStateOf<Job?>(null) }
    fun resetProbeState(next: ProbeUiState = ProbeUiState.Idle) {
        probeToken++
        probeJob?.cancel()
        probeJob = null
        probeState = next
    }
    var pauseBusy by remember(existing?.id) { mutableStateOf(false) }
    var saving by remember { mutableStateOf(false) }
    val busy = saving || signingOut
    val isSignedInPassword = isPasswordKind && liveExisting?.isPassword == true && liveExisting.hasAuthToken
    val isUnreadablePassword = isPasswordKind && liveExisting?.isPassword == true && !liveExisting.hasAuthToken && liveExisting.tokenUnreadableReason != null
    val targetMatchesSaved = liveExisting != null && samePasswordTarget(liveExisting, directEndpoint, pinnedCaPem)
    val needsPasswordCredentials = isPasswordKind && (!(isSignedInPassword || isUnreadablePassword) || reSignIn || !targetMatchesSaved)
    val hasTypedPasswordCredentials = authUsername.isNotBlank() && authPassword.isNotEmpty()
    var localNetworkDenied by remember { mutableStateOf(false) }
    var pendingLocalAction by remember { mutableStateOf<(() -> Unit)?>(null) }
    // Saving needs no network, so a denied permission must not block it; testing does.
    var pendingProceedsIfDenied by remember { mutableStateOf(false) }

    val endpoint = when (selectedTab) {
        GatewayEditorTab.P2p -> savedEndpoint
        GatewayEditorTab.Direct -> directEndpoint
        GatewayEditorTab.Ssh -> composeSshGatewayEndpoint(sshApiPath, sshRemotePortText.trim().toUShortOrNull())
    }
    val localNetworkTarget = when (selectedTab) {
        GatewayEditorTab.P2p -> null
        GatewayEditorTab.Direct -> directEndpoint
        GatewayEditorTab.Ssh -> sshHostLocalNetworkUrl(sshHost)
    }

    val gatewayId = rememberSaveable(existing?.id) { existing?.id ?: UUID.randomUUID().toString().lowercase() }

    val localNetworkLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        if (granted) {
            localNetworkDenied = false
            pendingLocalAction?.invoke()
        } else {
            localNetworkDenied = true
            if (pendingProceedsIfDenied) pendingLocalAction?.invoke()
        }
        pendingLocalAction = null
        pendingProceedsIfDenied = false
    }

    var resolvedLocalNetwork by remember(localNetworkTarget) {
        mutableStateOf(localNetworkTarget?.let(::isLocalNetworkEndpoint) == true)
    }
    var probeNeedsLocalNetwork by remember(localNetworkTarget) { mutableStateOf(false) }
    var promptedAfterProbeError by remember(localNetworkTarget) { mutableStateOf(false) }
    LaunchedEffect(localNetworkTarget) {
        resolvedLocalNetwork = localNetworkTarget != null && model.endpointMayNeedLocalNetwork(localNetworkTarget)
    }

    fun buildDraft(endpoint: String): GatewayConfig = GatewayConfig(
        id = gatewayId,
        name = name.trim(),
        endpoint = endpoint,
        authToken = if (isPasswordKind) null else token.trim().ifEmpty { null },
        operatorName = operatorName.trim(),
        isActive = makeActive,
        mode = mode,
        sshHost = sshHost.trim().ifEmpty { null },
        sshUser = sshUser.trim().ifEmpty { null },
        sshPort = sshPortText.trim().toUShortOrNull(),
        sshKeyPath = existing?.sshKeyPath,
        sshKeyId = sshKeyId,
        sshRemotePort = sshRemotePortText.trim().toUShortOrNull(),
        credentialKind = effectiveCredentialKind,
        runsOnThisMac = runsOnThisDevice,
        hasAuthToken = liveExisting?.hasAuthToken ?: false,
        tokenUnreadableReason = liveExisting?.tokenUnreadableReason,
        pinnedCaPem = pinnedCaPem,
        p2pServerKey = existing?.p2pServerKey,
        p2pBootstrap = existing?.p2pBootstrap,
        p2pDeviceKeyId = existing?.p2pDeviceKeyId,
        p2pDevicePublicKey = existing?.p2pDevicePublicKey,
        p2pLabel = existing?.p2pLabel,
        p2pPending = existing?.p2pPending ?: false,
        paused = liveExisting?.paused ?: false,
        authUsername = if (isPasswordKind) liveExisting?.authUsername else null,
    )

    fun runWithLocalNetworkIfNeeded(proceedIfDenied: Boolean = false, action: (GatewayConfig) -> Unit) {
        if (endpoint == null) {
            if (proceedIfDenied) errorMessage = invalidAddressMessage
            else resetProbeState(ProbeUiState.Failed(invalidAddressMessage))
            return
        }
        val draft = buildDraft(endpoint)
        if (isP2pMode || localNetworkTarget == null) {
            action(draft)
            return
        }
        scope.launch {
            val needsLocal = model.endpointMayNeedLocalNetwork(localNetworkTarget)
            if (!needsLocal || hasLocalNetworkPermission(context)) {
                action(draft)
                return@launch
            }
            if (localNetworkDenied) {
                if (proceedIfDenied) action(draft)
                return@launch
            }
            pendingLocalAction = { action(draft) }
            pendingProceedsIfDenied = proceedIfDenied
            localNetworkLauncher.launch(LOCAL_NETWORK_PERMISSION_NAME)
        }
    }

    fun submitDraft(onError: (String) -> Unit = { errorMessage = it }, block: suspend () -> Unit) {
        saving = true; errorMessage = null; authError = null
        scope.launch {
            try { block(); dismiss() } catch (e: CancellationException) { throw e } catch (e: Throwable) { onError(formatUserError(e)); saving = false }
        }
    }

    fun performSave(draft: GatewayConfig) = submitDraft { if (isNew) model.addGateway(draft) else model.updateGateway(draft) }

    fun performSignIn(draft: GatewayConfig) {
        val user = authUsername.trim(); val pass = authPassword; authPassword = ""
        if (user.isEmpty() || pass.isEmpty()) return
        resetProbeState()
        submitDraft(onError = { authError = it }) { model.signInGateway(draft, user, pass) }
    }

    fun performTest(draft: GatewayConfig) {
        if (isPaused) return
        val probeWithPassword = needsPasswordCredentials
        val probeUser = authUsername.trim(); val probePass = authPassword
        if (probeWithPassword && (probeUser.isEmpty() || probePass.isEmpty())) return
        val token = ++probeToken
        probeJob?.cancel()
        probeState = ProbeUiState.Running
        probeJob = scope.launch {
            val next = try {
                val ms = if (probeWithPassword) model.testPasswordGateway(draft, probeUser, probePass) else model.testGateway(draft)
                if (token == probeToken) probeNeedsLocalNetwork = false
                ProbeUiState.Succeeded(ms)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Throwable) {
                val msg = formatUserError(e)
                if (token == probeToken && isLocalNetworkPermissionError(msg) && !hasLocalNetworkPermission(context)) {
                    probeNeedsLocalNetwork = true
                    if (!localNetworkDenied && !promptedAfterProbeError) {
                        promptedAfterProbeError = true
                        localNetworkLauncher.launch(LOCAL_NETWORK_PERMISSION_NAME)
                    }
                }
                ProbeUiState.Failed(msg)
            }
            if (token == probeToken && !model.isGatewayPaused(draft.id)) probeState = next
        }
    }

    val caOpenError = stringResource(R.string.gateway_ca_error_open)
    val caPrivateKeyError = stringResource(R.string.gateway_ca_error_private_key)
    val caInvalidPemError = stringResource(R.string.gateway_ca_error_invalid_pem)
    val caReadError = stringResource(R.string.gateway_ca_error_read)
    val caPicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri: Uri? ->
        if (uri == null) return@rememberLauncherForActivityResult
        scope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching {
                    val bytes = context.contentResolver.openInputStream(uri)?.use { it.readBytes() }
                        ?: error(caOpenError)
                    val pem = bytes.toString(Charsets.UTF_8)
                    if (pem.contains("PRIVATE KEY")) {
                        error(caPrivateKeyError)
                    }
                    val fp = caFingerprintSha256(pem)
                        ?: error(caInvalidPemError)
                    PendingCaImport(pem = pem, fingerprintSha256 = fp)
                }
            }
            result.onSuccess {
                errorMessage = null
                pendingCaImport = it
            }.onFailure {
                errorMessage = it.message ?: caReadError
            }
        }
    }

    pendingCaImport?.let { pending ->
        AngelosAlertDialog(
            onDismissRequest = { pendingCaImport = null },
            title = { Text(stringResource(R.string.gateway_ca_trust_title)) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(
                        stringResource(R.string.gateway_ca_trust_message),
                        style = MaterialTheme.typography.bodyMedium,
                    )
                    Text(
                        text = pending.fingerprintSha256,
                        style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                    )
                }
            },
            confirmButton = {
                Button(onClick = {
                    pinnedCaPem = pending.pem
                    resetProbeState()
                    pendingCaImport = null
                }) {
                    Text(stringResource(R.string.gateway_ca_trust_action))
                }
            },
            dismissButton = {
                TextButton(onClick = { pendingCaImport = null }) {
                    Text(stringResource(R.string.gateway_cancel))
                }
            },
        )
    }

    val redeemState = if (isNew) model.p2pRedeemState.collectAsState().value else AppModel.P2pRedeemState.Idle
    val pairing = redeemState is AppModel.P2pRedeemState.InProgress
    LaunchedEffect(incomingPairingItem?.first) {
        if (incomingPairingItem != null && isNew && !isP2pMode &&
            !pairing && !saving &&
            redeemState !is AppModel.P2pRedeemState.Pending &&
            redeemState !is AppModel.P2pRedeemState.Paired
        ) {
            mode = GatewayEditorTab.P2p.mode
            errorMessage = null
            authError = null
            resetProbeState()
        }
    }
    val inviteTabVisible = isNew && isP2pMode
    val tabs: @Composable () -> Unit = {
        GatewayEditorTabs(
            selected = selectedTab,
            canSelect = { tab ->
                !pairing && redeemState !is AppModel.P2pRedeemState.Pending && !busy &&
                    (isNew || (!isP2pMode && tab != GatewayEditorTab.P2p))
            },
            onSelect = { tab ->
                mode = tab.mode
                authPassword = ""
                if (isNew && !nameEdited) {
                    name = when (tab) {
                        GatewayEditorTab.Direct -> suggestedDirectServerName(address) ?: ""
                        GatewayEditorTab.Ssh -> sshHost.trim()
                        GatewayEditorTab.P2p -> name
                    }
                }
                errorMessage = null
                authError = null
                resetProbeState()
            },
        )
    }

    // Hold FLAG_SECURE on both the Activity backdrop and the dialog window across every tab and edit
    // flow: the editor accepts passwords, session tokens, gateway tickets, and P2P invite bearer secrets.
    SecureWindow()
    AngelosDialog(
        onDismissRequest = { if (!pairing && !busy) dismiss() },
        properties = secretDialogProperties(usePlatformDefaultWidth = !isCompact),
    ) {
        Surface(
            modifier = (if (isCompact) Modifier.fillMaxSize() else Modifier.widthIn(max = 560.dp))
                .testTag(GATEWAY_EDITOR_TAG),
            shape = if (isCompact) MaterialTheme.shapes.extraSmall else MaterialTheme.shapes.extraLarge,
            tonalElevation = 6.dp,
        ) {
            // Keep the invite in memory when switching tabs, with its redemption independent of the UI.
            if (isNew) {
                P2pGatewayForm(
                    model = model,
                    redeemState = redeemState,
                    defaultOperatorName = defaultOperatorName,
                    defaultMakeActive = defaultMakeActive,
                    hasOtherGateways = hasOtherGateways,
                    isCompact = isCompact,
                    visible = inviteTabVisible,
                    incomingPairingItem = incomingPairingItem,
                    onConsumeIncomingPairingItem = onConsumeIncomingPairingItem,
                    onDiscardIncomingPairingItem = onDiscardIncomingPairingItem,
                    onReviewDeferredPairingItem = dismiss,
                    tabs = tabs,
                    onDismiss = dismiss,
                )
            }

            if (!inviteTabVisible) {
                GatewayEditorLayout(
                    title = if (isNew) R.string.gateway_add else R.string.gateway_edit,
                    tabs = tabs,
                    onDismiss = dismiss,
                    dismissEnabled = !busy,
                    action = {
                        val actionLabel = when {
                            needsPasswordCredentials && isNew -> R.string.gateway_sign_in_and_add
                            needsPasswordCredentials -> R.string.gateway_sign_in_and_save
                            isNew -> R.string.gateway_add_action
                            else -> R.string.gateway_save_action
                        }
                        Button(
                            enabled = !busy && name.isNotBlank() && operatorName.isNotBlank() &&
                                (!isSshMode || (sshHost.isNotBlank() && sshUser.isNotBlank())) &&
                                (!needsPasswordCredentials || hasTypedPasswordCredentials),
                            onClick = { runWithLocalNetworkIfNeeded(proceedIfDenied = true, action = if (needsPasswordCredentials) ::performSignIn else ::performSave) },
                        ) { Text(stringResource(actionLabel)) }
                    },
                ) {
                    incomingPairingItem?.let { (token, _) ->
                        DeferredPairingLinkBanner(
                            canOpenNow = !busy,
                            onOpen = {
                                if (isNew) {
                                    mode = GatewayEditorTab.P2p.mode
                                    errorMessage = null
                                    authError = null
                                    resetProbeState()
                                } else {
                                    onOpenIncomingPairingLink?.invoke() ?: dismiss()
                                }
                            },
                            onDismiss = { onDiscardIncomingPairingItem(token) },
                        )
                    }

                    if ((resolvedLocalNetwork || probeNeedsLocalNetwork) &&
                        !hasLocalNetworkPermission(context)
                    ) {
                        LocalNetworkPermissionBanner(
                            denied = localNetworkDenied,
                            onRequestPermission = {
                                if (!localNetworkDenied) {
                                    localNetworkLauncher.launch(LOCAL_NETWORK_PERMISSION_NAME)
                                }
                            },
                            onOpenSettings = { openAppSettings(context) },
                        )
                    }

                    if (errorMessage != null) {
                        EditorErrorCard(errorMessage!!)
                    }

                    GatewayIdentityFields(
                        serverName = name,
                        onServerNameChange = {
                            nameEdited = true
                            name = it
                        },
                        operatorName = operatorName,
                        onOperatorNameChange = { operatorName = it },
                    )

                    if (isP2pMode && existing != null) {
                        var diagnosticsCopied by remember(existing.id) { mutableStateOf(false) }
                        var copyingDiagnostics by remember(existing.id) { mutableStateOf(false) }
                        var sharingDebugLog by remember(existing.id) { mutableStateOf(false) }
                        Card(
                            colors = CardDefaults.cardColors(
                                containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
                            ),
                        ) {
                            Column(
                                modifier = Modifier.fillMaxWidth().padding(14.dp),
                                verticalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                Text(stringResource(R.string.gateway_p2p_identity_title), style = MaterialTheme.typography.titleSmall)
                                existing.p2pServerKey?.takeIf { it.isNotBlank() }?.let { sk ->
                                    Text(
                                        text = stringResource(R.string.gateway_p2p_server_key, p2pKeyFingerprint(sk)),
                                        style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                                    )
                                }
                                existing.p2pLabel?.takeIf { it.isNotBlank() }?.let { lbl ->
                                    Text(
                                        text = stringResource(R.string.gateway_p2p_server_label, lbl),
                                        style = MaterialTheme.typography.bodySmall,
                                    )
                                }
                                existing.p2pDevicePublicKey?.takeIf { it.isNotBlank() }?.let { pk ->
                                    Text(
                                        text = stringResource(R.string.gateway_p2p_device_public_key, pk),
                                        style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                                    )
                                    OutlinedButton(onClick = { copyToClipboard(context, pk) }) {
                                        Text(stringResource(R.string.gateway_p2p_copy_device_public_key))
                                    }
                                }
                                FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                    OutlinedButton(
                                        enabled = !copyingDiagnostics,
                                        onClick = {
                                            copyingDiagnostics = true
                                            diagnosticsCopied = false
                                            scope.launch {
                                                try {
                                                    val report = model.p2pDiagnosticsReport(existing.id)
                                                    copyToClipboard(context, report)
                                                    diagnosticsCopied = true
                                                } finally {
                                                    copyingDiagnostics = false
                                                }
                                            }
                                        },
                                    ) {
                                        Text(stringResource(R.string.gateway_p2p_copy_diagnostics))
                                    }
                                    OutlinedButton(
                                        enabled = !sharingDebugLog,
                                        onClick = {
                                            sharingDebugLog = true
                                            scope.launch {
                                                try {
                                                    val version = androidAppVersion(context)
                                                    val logText = model.p2pDebugLogExport(version)
                                                    shareDebugLogFile(context, logText)
                                                } catch (e: CancellationException) {
                                                    throw e
                                                } catch (e: Throwable) {
                                                    errorMessage = formatUserError(e)
                                                } finally {
                                                    sharingDebugLog = false
                                                }
                                            }
                                        },
                                    ) {
                                        Text(stringResource(R.string.gateway_p2p_share_debug_log))
                                    }
                                }
                                if (diagnosticsCopied) {
                                    Text(
                                        text = stringResource(R.string.gateway_p2p_diagnostics_copied),
                                        style = MaterialTheme.typography.bodySmall,
                                        color = MaterialTheme.colorScheme.primary,
                                    )
                                }
                                if (existing.p2pPending) {
                                    Text(
                                        text = stringResource(R.string.gateway_p2p_pending_edit_hint),
                                        style = MaterialTheme.typography.bodySmall,
                                        color = MaterialTheme.colorScheme.primary,
                                    )
                                }
                            }
                        }
                    }

                    if (isSshMode) {
                        val pathStyle = LocalTextStyle.current.copy(textDirection = TextDirection.Ltr)
                        OutlinedTextField(
                            value = sshApiPath,
                            onValueChange = {
                                sshApiPath = it
                                resetProbeState()
                            },
                            label = { Text(stringResource(R.string.gateway_ssh_api_path)) },
                            placeholder = { Text(DEFAULT_GATEWAY_API_PATH, style = pathStyle) },
                            singleLine = true,
                            textStyle = pathStyle,
                            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                            modifier = Modifier.fillMaxWidth(),
                        )
                        SshGatewaySection(
                            model = model,
                            sshHost = sshHost,
                            onSshHostChange = {
                                sshHost = it
                                if (isNew && !nameEdited) {
                                    name = it.trim()
                                }
                            },
                            sshUser = sshUser,
                            onSshUserChange = { sshUser = it },
                            sshPortText = sshPortText,
                            onSshPortChange = { sshPortText = it },
                            sshRemotePortText = sshRemotePortText,
                            onSshRemotePortChange = { sshRemotePortText = it },
                            sshKeyId = sshKeyId,
                            sshPublicKey = sshPublicKey,
                            sshKeyBusy = sshKeyBusy,
                            onKeyBusyChange = { sshKeyBusy = it },
                            onKeyGenerated = { key -> sshKeyId = key.keyId; sshPublicKey = key.publicKey },
                            onKeyCleared = { sshKeyId = null; sshPublicKey = null },
                            onError = { errorMessage = it },
                        )
                    } else if (!isP2pMode) {
                        DirectGatewayFields(
                            address = address,
                            onAddressChange = { input ->
                                val updated = directState.onAddressChange(input)
                                address = updated.address
                                apiPath = updated.apiPath
                                if (isNew && !nameEdited) {
                                    name = suggestedDirectServerName(updated.address) ?: ""
                                }
                                if (errorMessage == invalidAddressMessage) errorMessage = null
                                resetProbeState()
                            },
                            addressError = invalidAddressMessage.takeIf { parsedAddress == null },
                            insecureWarning = when {
                                isPasswordKind && directState.insecureNonLoopback ->
                                    stringResource(R.string.gateway_insecure_password_warning)
                                !isPasswordKind && insecurePublicHost ->
                                    stringResource(R.string.gateway_insecure_public_warning)
                                else -> null
                            },
                            advancedExpanded = advancedExpanded,
                            onToggleAdvanced = { advancedExpanded = !advancedExpanded },
                            secure = secure,
                            onSecureChange = {
                                val updated = directState.onSecureChange(it)
                                toggledThisSession = updated.toggledThisSession
                                toggleSecure = updated.toggleSecure
                                resetProbeState()
                            },
                            apiPath = apiPath,
                            onApiPathChange = {
                                apiPath = directState.onApiPathChange(it).apiPath
                                resetProbeState()
                            },
                            endpoint = directEndpoint,
                        )
                    }

                    if (!isP2pMode) {
                        Text(stringResource(R.string.gateway_credential), style = MaterialTheme.typography.labelLarge)
                        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            listOfNotNull(
                                (CREDENTIAL_PASSWORD to R.string.gateway_credential_password).takeIf { !isSshMode },
                                "session_token" to R.string.gateway_credential_session_token,
                                "ticket" to R.string.gateway_credential_ticket,
                            ).forEach { (kind, labelRes) ->
                                FilterChip(
                                    selected = effectiveCredentialKind == kind,
                                    enabled = !busy,
                                    onClick = { credentialKind = kind; if (kind == CREDENTIAL_PASSWORD) token = "" else authPassword = ""; authError = null; resetProbeState() },
                                    label = { Text(stringResource(labelRes)) },
                                )
                            }
                        }
                        val credHintRes = when (effectiveCredentialKind) {
                            CREDENTIAL_PASSWORD -> R.string.gateway_credential_password_hint
                            "ticket" -> R.string.gateway_credential_ticket_hint
                            else -> R.string.gateway_credential_session_token_hint
                        }
                        Text(stringResource(credHintRes), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)

                        if (liveExisting?.tokenUnreadableReason != null && !isUnreadablePassword) {
                            Card(colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.errorContainer, contentColor = MaterialTheme.colorScheme.onErrorContainer)) {
                                Text(liveExisting.tokenUnreadableReason!!, style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(12.dp))
                            }
                        }

                        if (isPasswordKind) {
                            if (isSignedInPassword || isUnreadablePassword) {
                                val savedPw = liveExisting
                                val statusLabel = if (isUnreadablePassword) {
                                    stringResource(R.string.gateway_sign_in_unreadable)
                                } else {
                                    savedPw.authUsername?.takeIf { it.isNotBlank() }?.let { stringResource(R.string.gateway_signed_in_as, it) }
                                        ?: stringResource(R.string.gateway_signed_in)
                                }
                                Card(
                                    colors = CardDefaults.cardColors(
                                        containerColor = if (isUnreadablePassword) MaterialTheme.colorScheme.errorContainer else MaterialTheme.colorScheme.surfaceContainerHigh,
                                        contentColor = if (isUnreadablePassword) MaterialTheme.colorScheme.onErrorContainer else MaterialTheme.colorScheme.onSurface,
                                    ),
                                ) {
                                    Column(Modifier.fillMaxWidth().padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                                        Text(statusLabel, style = MaterialTheme.typography.bodyMedium)
                                        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                            if (isSignedInPassword) {
                                                OutlinedButton(
                                                    enabled = !busy,
                                                    modifier = Modifier.testTag(GATEWAY_SIGN_OUT_BUTTON_TAG),
                                                    onClick = {
                                                        signingOut = true; errorMessage = null; authError = null; resetProbeState()
                                                        scope.launch {
                                                            try {
                                                                model.signOutGateway(savedPw.id)
                                                                reSignIn = false; authPassword = ""
                                                                if (authUsername.isBlank()) authUsername = savedPw.authUsername.orEmpty()
                                                            } catch (e: CancellationException) { throw e } catch (e: Throwable) { authError = formatUserError(e) } finally { signingOut = false }
                                                        }
                                                    },
                                                ) { Text(stringResource(R.string.gateway_sign_out)) }
                                            }
                                            if (!needsPasswordCredentials) {
                                                OutlinedButton(
                                                    enabled = !busy,
                                                    modifier = Modifier.testTag(GATEWAY_SIGN_IN_AGAIN_BUTTON_TAG),
                                                    onClick = { authUsername = savedPw.authUsername.orEmpty(); reSignIn = true; authError = null; resetProbeState() },
                                                ) { Text(stringResource(R.string.gateway_sign_in_again)) }
                                            } else if (reSignIn && targetMatchesSaved) {
                                                TextButton(enabled = !busy, onClick = { reSignIn = false; authUsername = savedPw.authUsername.orEmpty(); authPassword = ""; errorMessage = null; authError = null; resetProbeState() }) {
                                                    Text(stringResource(R.string.gateway_cancel))
                                                }
                                            }
                                            if (signingOut) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                                        }
                                    }
                                }
                            }
                            if (needsPasswordCredentials) {
                                OutlinedTextField(
                                    value = authUsername,
                                    onValueChange = { authUsername = it; resetProbeState() },
                                    enabled = !busy,
                                    label = { Text(stringResource(R.string.gateway_username)) },
                                    singleLine = true,
                                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Text, autoCorrectEnabled = false),
                                    modifier = Modifier.fillMaxWidth().semantics { contentType = ContentType.Username }.testTag(GATEWAY_USERNAME_FIELD_TAG),
                                )
                                NoPersonalizedLearning {
                                    OutlinedTextField(
                                        value = authPassword,
                                        onValueChange = { authPassword = it; resetProbeState() },
                                        enabled = !busy,
                                        label = { Text(stringResource(R.string.gateway_password)) },
                                        visualTransformation = PasswordVisualTransformation(),
                                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, autoCorrectEnabled = false),
                                        singleLine = true,
                                        modifier = Modifier.fillMaxWidth().semantics { contentType = ContentType.Password }.testTag(GATEWAY_PASSWORD_FIELD_TAG),
                                    )
                                }
                                if (saving) {
                                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                        CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                                        Text(stringResource(R.string.gateway_signing_in), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                    }
                                }
                            }
                            authError?.let { msg ->
                                val requester = remember { BringIntoViewRequester() }
                                LaunchedEffect(msg) { requester.bringIntoView() }
                                EditorErrorCard(msg, Modifier.fillMaxWidth().bringIntoViewRequester(requester))
                            }
                        }

                        if (!isPasswordKind) NoPersonalizedLearning {
                            OutlinedTextField(
                                value = token,
                                onValueChange = {
                                    token = it
                                    resetProbeState()
                                },
                                label = {
                                    Text(
                                        stringResource(
                                            if (effectiveCredentialKind == "ticket") R.string.gateway_credential_ticket
                                            else R.string.gateway_credential_session_token,
                                        ),
                                    )
                                },
                                placeholder = {
                                    Text(
                                        stringResource(
                                            when {
                                                liveExisting?.hasAuthToken == true && liveExisting.credentialKind == effectiveCredentialKind ->
                                                    R.string.gateway_token_saved_placeholder
                                                effectiveCredentialKind == "ticket" -> R.string.gateway_ticket_optional_placeholder
                                                else -> R.string.gateway_token_optional_placeholder
                                            },
                                        ),
                                    )
                                },
                                visualTransformation = PasswordVisualTransformation(),
                                keyboardOptions = KeyboardOptions(
                                    keyboardType = KeyboardType.Password,
                                    autoCorrectEnabled = false,
                                ),
                                singleLine = true,
                                modifier = Modifier.fillMaxWidth().testTag(GATEWAY_TOKEN_FIELD_TAG),
                            )
                        }

                        if (!isPasswordKind && liveExisting?.hasAuthToken == true && !liveExisting.isPassword) {
                            OutlinedButton(
                                enabled = !busy,
                                onClick = {
                                    scope.launch {
                                        try {
                                            model.clearGatewayToken(liveExisting.id)
                                            dismiss()
                                        } catch (e: CancellationException) {
                                            throw e
                                        } catch (e: Throwable) {
                                            errorMessage = formatUserError(e)
                                        }
                                    }
                                },
                            ) {
                                Text(stringResource(R.string.gateway_clear_saved_token))
                            }
                        }
                    }

                    if (liveExisting != null) {
                        EditorSwitchRow(
                            title = stringResource(R.string.gateway_pause_connection),
                            subtitle = stringResource(R.string.gateway_pause_hint),
                            checked = isPaused,
                            enabled = !pauseBusy,
                            modifier = Modifier.testTag(GATEWAY_PAUSE_SWITCH_TAG),
                            onCheckedChange = { next ->
                                if (pauseBusy) return@EditorSwitchRow
                                pauseBusy = true
                                errorMessage = null
                                if (next) resetProbeState()
                                scope.launch {
                                    try {
                                        makeActive = model.setGatewayPaused(liveExisting.id, next).isActive
                                    } catch (e: CancellationException) {
                                        throw e
                                    } catch (e: Throwable) {
                                        errorMessage = formatUserError(e)
                                    } finally {
                                        pauseBusy = false
                                    }
                                }
                            },
                        )
                    }

                    if (!isP2pMode) {
                        EditorSwitchRow(
                            title = stringResource(R.string.gateway_runs_on_this_device),
                            subtitle = stringResource(R.string.gateway_runs_on_this_device_hint),
                            checked = runsOnThisDevice,
                            onCheckedChange = { runsOnThisDevice = it },
                        )
                    }

                    if (liveExisting?.isActive != true && !isPaused) {
                        EditorSwitchRow(
                            title = stringResource(R.string.gateway_p2p_focus),
                            checked = makeActive,
                            onCheckedChange = { makeActive = it },
                        )
                    }

                    if (!isP2pMode) {
                        HorizontalDivider()

                        Text(stringResource(R.string.gateway_pinned_ca), style = MaterialTheme.typography.labelLarge)
                        val pinnedFp = remember(pinnedCaPem) { pinnedCaPem?.let(::caFingerprintSha256) }
                        if (pinnedFp != null) {
                            Text(
                                text = stringResource(R.string.gateway_ca_sha256, pinnedFp),
                                style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                            )
                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                OutlinedButton(onClick = {
                                    caPicker.launch(arrayOf("application/x-pem-file", "application/pkix-cert", "*/*"))
                                }) {
                                    Text(stringResource(R.string.gateway_ca_replace))
                                }
                                TextButton(onClick = {
                                    pinnedCaPem = null
                                    resetProbeState()
                                }) {
                                    Text(stringResource(R.string.gateway_ca_remove))
                                }
                            }
                        } else {
                            Text(
                                text = stringResource(R.string.gateway_ca_hint),
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                            OutlinedButton(onClick = {
                                caPicker.launch(arrayOf("application/x-pem-file", "application/pkix-cert", "*/*"))
                            }) {
                                Text(stringResource(R.string.gateway_ca_import))
                            }
                        }
                    }

                    HorizontalDivider()

                    if (isSshMode) {
                        Text(
                            text = stringResource(R.string.gateway_ssh_save_hint),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    } else {
                        val testNeedsCredentials = needsPasswordCredentials && !hasTypedPasswordCredentials
                        val testHintRes = when {
                            isPaused -> R.string.gateway_resume_to_test
                            testNeedsCredentials && probeState is ProbeUiState.Idle -> R.string.gateway_test_enter_credentials
                            else -> null
                        }
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(12.dp),
                        ) {
                            OutlinedButton(
                                enabled = !isPaused && !busy && !testNeedsCredentials && probeState !is ProbeUiState.Running,
                                onClick = { runWithLocalNetworkIfNeeded(action = ::performTest) },
                            ) {
                                Text(stringResource(R.string.gateway_test_connection))
                            }
                            if (testHintRes != null) {
                                Text(
                                    stringResource(testHintRes),
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    style = MaterialTheme.typography.bodySmall,
                                    modifier = Modifier.weight(1f),
                                )
                            } else when (val s = probeState) {
                                is ProbeUiState.Idle -> Unit
                                is ProbeUiState.Running -> CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
                                is ProbeUiState.Succeeded -> Text(
                                    stringResource(R.string.gateway_test_reachable, s.millis),
                                    color = MaterialTheme.colorScheme.primary,
                                    style = MaterialTheme.typography.bodyMedium,
                                )
                                is ProbeUiState.Failed -> Text(
                                    s.message,
                                    color = MaterialTheme.colorScheme.error,
                                    style = MaterialTheme.typography.bodySmall,
                                    modifier = Modifier.weight(1f),
                                )
                            }
                        }
                    }

                    Spacer(modifier = Modifier.height(16.dp))
                }
            }
        }
    }
}

@Composable
private fun EditorErrorCard(message: String, modifier: Modifier = Modifier) {
    Card(
        modifier = modifier,
        colors = CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.errorContainer,
            contentColor = MaterialTheme.colorScheme.onErrorContainer,
        ),
    ) {
        Text(text = message, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.padding(12.dp))
    }
}

@Composable
internal fun GatewayIdentityFields(
    serverName: String,
    onServerNameChange: (String) -> Unit,
    operatorName: String,
    onOperatorNameChange: (String) -> Unit,
    enabled: Boolean = true,
    @StringRes serverLabelRes: Int = R.string.gateway_name,
    @StringRes serverPlaceholderRes: Int = R.string.gateway_name_placeholder,
    serverTag: String? = null,
    operatorTag: String? = null,
) {
    OutlinedTextField(
        value = serverName,
        onValueChange = onServerNameChange,
        enabled = enabled,
        label = { Text(stringResource(serverLabelRes)) },
        placeholder = { Text(stringResource(serverPlaceholderRes)) },
        supportingText = if (serverName.isBlank()) {
            { Text(stringResource(R.string.gateway_server_name_required)) }
        } else null,
        singleLine = true,
        modifier = Modifier.fillMaxWidth().let { if (serverTag != null) it.testTag(serverTag) else it },
    )
    OutlinedTextField(
        value = operatorName,
        onValueChange = onOperatorNameChange,
        enabled = enabled,
        label = { Text(stringResource(R.string.gateway_p2p_operator)) },
        placeholder = { Text(stringResource(R.string.gateway_operator_placeholder)) },
        singleLine = true,
        supportingText = {
            Text(
                stringResource(
                    if (operatorName.isBlank()) R.string.gateway_operator_name_required
                    else R.string.gateway_p2p_operator_hint,
                ),
            )
        },
        modifier = Modifier.fillMaxWidth().let { if (operatorTag != null) it.testTag(operatorTag) else it },
    )
}

@Composable
internal fun EditorSwitchRow(
    title: String,
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    subtitle: String? = null,
    enabled: Boolean = true,
) {
    Row(
        modifier = modifier
            .fillMaxWidth()
            .heightIn(min = 48.dp)
            .toggleable(value = checked, enabled = enabled, role = Role.Switch, onValueChange = onCheckedChange),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(modifier = Modifier.weight(1f)) {
            Text(title, style = MaterialTheme.typography.bodyLarge)
            if (subtitle != null) {
                Text(subtitle, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
        Switch(checked = checked, onCheckedChange = null, enabled = enabled)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun GatewayEditorTabs(
    selected: GatewayEditorTab,
    canSelect: (GatewayEditorTab) -> Boolean,
    onSelect: (GatewayEditorTab) -> Unit,
) {
    PrimaryTabRow(selectedTabIndex = selected.ordinal) {
        GatewayEditorTab.entries.forEach { tab ->
            Tab(
                selected = tab == selected,
                enabled = tab == selected || canSelect(tab),
                onClick = { if (tab != selected) onSelect(tab) },
                text = { Text(stringResource(tab.label)) },
            )
        }
    }
}

@Composable
internal fun GatewayEditorLayout(
    @StringRes title: Int,
    tabs: @Composable () -> Unit,
    onDismiss: () -> Unit,
    dismissEnabled: Boolean = true,
    action: @Composable () -> Unit,
    content: @Composable () -> Unit,
) {
    Scaffold(
        topBar = {
            Column {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    IconButton(onClick = onDismiss, enabled = dismissEnabled) {
                        Icon(Icons.Filled.Close, contentDescription = stringResource(R.string.gateway_close))
                    }
                    Text(
                        stringResource(title),
                        style = MaterialTheme.typography.titleLarge,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f).padding(end = 8.dp),
                    )
                    action()
                }
                tabs()
            }
        },
    ) { padding ->
        Column(
            modifier = Modifier
                .padding(padding)
                .consumeWindowInsets(padding)
                .imePadding()
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 16.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            content()
        }
    }
}

@Composable
private fun DirectGatewayFields(
    address: String,
    onAddressChange: (String) -> Unit,
    addressError: String?,
    insecureWarning: String?,
    advancedExpanded: Boolean,
    onToggleAdvanced: () -> Unit,
    secure: Boolean,
    onSecureChange: (Boolean) -> Unit,
    apiPath: String,
    onApiPathChange: (String) -> Unit,
    endpoint: String?,
) {
    val addressStyle = LocalTextStyle.current.copy(textDirection = TextDirection.Ltr)
    OutlinedTextField(
        value = address,
        onValueChange = onAddressChange,
        label = { Text(stringResource(R.string.gateway_address)) },
        placeholder = { Text(stringResource(R.string.gateway_address_placeholder), style = addressStyle) },
        supportingText = { Text(addressError ?: stringResource(R.string.gateway_address_hint)) },
        isError = addressError != null,
        singleLine = true,
        textStyle = addressStyle,
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
        modifier = Modifier.fillMaxWidth(),
    )

    if (insecureWarning != null) {
        Card(
            colors = CardDefaults.cardColors(
                containerColor = MaterialTheme.colorScheme.errorContainer,
                contentColor = MaterialTheme.colorScheme.onErrorContainer,
            ),
            modifier = Modifier.fillMaxWidth().testTag(GATEWAY_INSECURE_WARNING_TAG),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth().padding(10.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(Icons.Filled.Warning, contentDescription = null, modifier = Modifier.size(18.dp))
                Text(
                    text = insecureWarning,
                    style = MaterialTheme.typography.bodySmall,
                    modifier = Modifier.weight(1f),
                )
            }
        }
    }

    val advancedState = stringResource(
        if (advancedExpanded) R.string.chat_section_expanded else R.string.chat_section_collapsed,
    )
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 48.dp)
            .clickable(role = Role.Button, onClick = onToggleAdvanced)
            .semantics { stateDescription = advancedState },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            stringResource(R.string.settings_page_advanced),
            modifier = Modifier.weight(1f),
            style = MaterialTheme.typography.labelLarge,
        )
        Chevron(advancedExpanded)
    }

    if (advancedExpanded) {
        Row(
            modifier = Modifier.fillMaxWidth().toggleable(value = secure, role = Role.Switch, onValueChange = onSecureChange),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(stringResource(R.string.gateway_secure_connection), modifier = Modifier.weight(1f))
            Switch(checked = secure, onCheckedChange = null)
        }
        Text(
            stringResource(R.string.gateway_secure_connection_hint),
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        OutlinedTextField(
            value = apiPath,
            onValueChange = onApiPathChange,
            label = { Text(stringResource(R.string.gateway_api_path)) },
            singleLine = true,
            textStyle = addressStyle,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
            modifier = Modifier.fillMaxWidth(),
        )
        if (endpoint != null) {
            val bidi = BidiFormatter.getInstance(LocalLayoutDirection.current == LayoutDirection.Rtl)
            val url = bidi.unicodeWrap(endpoint, TextDirectionHeuristicsCompat.LTR)
            Text(
                stringResource(R.string.gateway_connects_to, url),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/** Host, port, user, remote port and the per-gateway key picker for an SSH-mode gateway. */
@Composable
private fun SshGatewaySection(
    model: AppModel,
    sshHost: String,
    onSshHostChange: (String) -> Unit,
    sshUser: String,
    onSshUserChange: (String) -> Unit,
    sshPortText: String,
    onSshPortChange: (String) -> Unit,
    sshRemotePortText: String,
    onSshRemotePortChange: (String) -> Unit,
    sshKeyId: String?,
    sshPublicKey: String?,
    sshKeyBusy: Boolean,
    onKeyBusyChange: (Boolean) -> Unit,
    onKeyGenerated: (SshKey) -> Unit,
    onKeyCleared: () -> Unit,
    onError: (String?) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()

    val openKeyError = stringResource(R.string.gateway_ssh_error_open_key)
    val importKeyError = stringResource(R.string.gateway_ssh_error_import_key)
    val generateKeyError = stringResource(R.string.gateway_ssh_error_generate_key)
    val shareKeyTitle = stringResource(R.string.gateway_ssh_share_title)
    val keyImportPicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri: Uri? ->
        if (uri == null) return@rememberLauncherForActivityResult
        onKeyBusyChange(true)
        scope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching {
                    val bytes = context.contentResolver.openInputStream(uri)?.use { it.readBytes() }
                        ?: error(openKeyError)
                    bytes
                }
            }.mapCatching { bytes -> model.importSshKey(bytes, passphrase = null) }
            onKeyBusyChange(false)
            result.onSuccess {
                onError(null)
                onKeyGenerated(it)
            }.onFailure {
                onError(it.message ?: importKeyError)
            }
        }
    }

    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        OutlinedTextField(
            value = sshHost,
            onValueChange = onSshHostChange,
            label = { Text(stringResource(R.string.gateway_ssh_host)) },
            placeholder = { Text(stringResource(R.string.gateway_ssh_host_placeholder)) },
            singleLine = true,
            modifier = Modifier.fillMaxWidth(),
        )
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            OutlinedTextField(
                value = sshUser,
                onValueChange = onSshUserChange,
                label = { Text(stringResource(R.string.gateway_ssh_user)) },
                singleLine = true,
                modifier = Modifier.weight(1f),
            )
            OutlinedTextField(
                value = sshPortText,
                onValueChange = { if (it.length <= 5 && it.all(Char::isDigit)) onSshPortChange(it) },
                label = { Text(stringResource(R.string.gateway_ssh_port)) },
                placeholder = { Text("22") },
                singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                modifier = Modifier.width(100.dp),
            )
        }
        OutlinedTextField(
            value = sshRemotePortText,
            onValueChange = { if (it.length <= 5 && it.all(Char::isDigit)) onSshRemotePortChange(it) },
            label = { Text(stringResource(R.string.gateway_ssh_remote_port)) },
            placeholder = { Text("8642") },
            singleLine = true,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
            modifier = Modifier.fillMaxWidth(),
        )

        Text(stringResource(R.string.gateway_ssh_private_key), style = MaterialTheme.typography.labelLarge)
        if (sshKeyId != null) {
            Text(
                text = if (sshPublicKey != null) {
                    stringResource(R.string.gateway_ssh_key_configured_with_pub, sshPublicKey)
                } else {
                    stringResource(R.string.gateway_ssh_key_configured)
                },
                style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                maxLines = 2,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (sshPublicKey != null) {
                    OutlinedButton(onClick = { copyToClipboard(context, sshPublicKey) }) {
                        Text(stringResource(R.string.gateway_ssh_copy_public_key))
                    }
                    OutlinedButton(onClick = { sharePublicKey(context, sshPublicKey, shareKeyTitle) }) {
                        Text(stringResource(R.string.gateway_ssh_share))
                    }
                }
                TextButton(onClick = onKeyCleared) {
                    Text(stringResource(R.string.gateway_ssh_different_key))
                }
            }
        } else {
            Text(
                text = stringResource(R.string.gateway_ssh_key_hint),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedButton(
                    enabled = !sshKeyBusy,
                    onClick = {
                        onKeyBusyChange(true)
                        scope.launch {
                            val result = runCatching { model.generateSshKey() }
                            onKeyBusyChange(false)
                            result.onSuccess {
                                onError(null)
                                onKeyGenerated(it)
                            }.onFailure {
                                onError(it.message ?: generateKeyError)
                            }
                        }
                    },
                ) {
                    Text(stringResource(R.string.gateway_ssh_generate_key))
                }
                OutlinedButton(
                    enabled = !sshKeyBusy,
                    onClick = { keyImportPicker.launch(arrayOf("*/*")) },
                ) {
                    Text(stringResource(R.string.gateway_ssh_import_key))
                }
                if (sshKeyBusy) {
                    CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
                }
            }
        }
    }
}

private fun copyToClipboard(context: Context, text: String) {
    val clipboard = context.getSystemService(ClipboardManager::class.java)
    clipboard?.setPrimaryClip(ClipData.newPlainText("SSH public key", text))
}

private fun sharePublicKey(context: Context, publicKey: String, title: String) {
    val send = Intent(Intent.ACTION_SEND).apply {
        type = "text/plain"
        putExtra(Intent.EXTRA_TEXT, publicKey)
    }
    context.startActivity(Intent.createChooser(send, title))
}

private fun androidAppVersion(context: Context): String {
    return runCatching {
        val info = context.packageManager.getPackageInfo(
            context.packageName,
            PackageManager.PackageInfoFlags.of(0),
        )
        val name = info.versionName?.takeIf { it.isNotBlank() } ?: "0.0.0"
        "android $name (${info.longVersionCode})"
    }.getOrDefault("android 0.0.0")
}

private suspend fun shareDebugLogFile(context: Context, content: String) {
    val sharer = AndroidFileSharer(context)
    val file = withContext(Dispatchers.IO) {
        val dir = File(sharer.folder, "debug-log/${UUID.randomUUID()}")
        dir.mkdirs()
        File(dir, "hermes-p2p-debug-log.txt").apply {
            writeText(content, Charsets.UTF_8)
        }
    }
    sharer.share(file, "hermes-p2p-debug-log.txt", "text/plain")
}
