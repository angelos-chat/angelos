package tech.route.angelos.android.ui

import android.Manifest
import android.content.ClipboardManager
import android.content.Context
import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedCard
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import tech.route.angelos.android.R
import tech.route.angelos.android.core.P2pInvitePreview
import tech.route.angelos.android.core.P2pInviteSecret
import tech.route.angelos.android.core.P2pPairingInput
import tech.route.angelos.android.core.P2pRedeemStage
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.P2pPairingFormState
import tech.route.angelos.android.model.P2pPairingInboxItem
import tech.route.angelos.android.model.P2pPairingSource
import tech.route.angelos.android.model.P2pPendingReplacement
import tech.route.angelos.android.platform.CameraPermissionBannerState
import tech.route.angelos.android.platform.QrPhotoImportResult
import tech.route.angelos.android.platform.QrPhotoImporter
import tech.route.angelos.android.platform.hasCameraHardware
import tech.route.angelos.android.platform.hasCameraPermission
import tech.route.angelos.android.platform.openAppSettings
import tech.route.angelos.android.platform.shouldShowCameraPermissionRationale
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

const val ADD_P2P_INVITE_FIELD_TAG = "add-p2p-invite-field"
const val ADD_P2P_SERVER_NAME_FIELD_TAG = "add-p2p-server-name-field"
const val ADD_P2P_OPERATOR_NAME_FIELD_TAG = "add-p2p-operator-name-field"
const val ADD_P2P_PAIR_BUTTON_TAG = "add-p2p-pair-button"
const val ADD_P2P_SCAN_QR_BUTTON_TAG = "add-p2p-scan-qr-button"
const val ADD_P2P_CHOOSE_PHOTO_BUTTON_TAG = "add-p2p-choose-photo-button"
const val ADD_P2P_PASTE_BUTTON_TAG = "add-p2p-paste-button"
const val ADD_P2P_EXTERNAL_LINK_BANNER_TAG = "add-p2p-external-link-banner"
const val ADD_P2P_OWNER_ACCESS_TAG = "add-p2p-owner-access"
const val ADD_P2P_REPLACE_BANNER_TAG = "add-p2p-replace-banner"
const val ADD_P2P_LOADED_SOURCE_TAG = "add-p2p-loaded-source"
const val ADD_P2P_CAMERA_PERMISSION_BANNER_TAG = "add-p2p-camera-permission-banner"
const val ADD_P2P_OPEN_SETTINGS_BUTTON_TAG = "add-p2p-open-settings-button"
const val ADD_P2P_DEFERRED_LINK_NOTICE_TAG = "add-p2p-deferred-link-notice"
const val ADD_P2P_BUSY_NOTICE_TAG = "add-p2p-busy-notice"
const val ADD_P2P_PHOTO_READING_TAG = "add-p2p-photo-reading"

@Composable
internal fun P2pGatewayForm(
    model: AppModel,
    redeemState: AppModel.P2pRedeemState,
    defaultOperatorName: String,
    defaultMakeActive: Boolean,
    hasOtherGateways: Boolean,
    isCompact: Boolean,
    visible: Boolean,
    incomingPairingItem: Pair<Long, P2pPairingInboxItem>?,
    onConsumeIncomingPairingItem: (Long) -> Unit,
    onDiscardIncomingPairingItem: (Long) -> Unit = onConsumeIncomingPairingItem,
    onReviewDeferredPairingItem: (() -> Unit)? = null,
    photoImporter: suspend (Context, Uri, (String) -> P2pPairingInput) -> QrPhotoImportResult = { ctx, u, p ->
        QrPhotoImporter.importFromUri(ctx, u, parser = p)
    },
    tabs: @Composable () -> Unit,
    onDismiss: () -> Unit,
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val scope = rememberCoroutineScope()
    val hasCamera = remember(context) { hasCameraHardware(context) }

    // Invite codes and parsed P2pInviteSecret handles MUST stay strictly in memory (`remember`, never `rememberSaveable`).
    var formState by remember { mutableStateOf(P2pPairingFormState.initial(defaultMakeActive)) }
    var scannerOpen by remember { mutableStateOf(false) }
    var photoBusy by remember { mutableStateOf(false) }
    var photoImportGeneration by remember { mutableStateOf(0L) }
    var photoImportJob by remember { mutableStateOf<Job?>(null) }
    var cameraPermissionState by remember { mutableStateOf(CameraPermissionBannerState.None) }
    var operatorName by rememberSaveable { mutableStateOf(defaultOperatorName) }
    var dismissedRedeemError by rememberSaveable { mutableStateOf(false) }

    val formDisposed = remember { AtomicBoolean(false) }
    val activeRedeemRef = remember { AtomicReference<Pair<P2pInviteSecret, Job>?>(null) }

    val pairing = redeemState is AppModel.P2pRedeemState.InProgress
    val paired = redeemState is AppModel.P2pRedeemState.Paired
    val stage = (redeemState as? AppModel.P2pRedeemState.InProgress)?.stage
    val pendingOutcome = redeemState as? AppModel.P2pRedeemState.Pending
    var closingAfterPaired by remember { mutableStateOf(false) }
    val redeemError = if (dismissedRedeemError) {
        null
    } else {
        (redeemState as? AppModel.P2pRedeemState.Failed)?.message
    }

    val busyNoticeText = stringResource(R.string.gateway_p2p_pairing_busy_notice)
    val photoNoQrText = stringResource(R.string.gateway_p2p_photo_no_qr)
    val photoMultipleQrText = stringResource(R.string.gateway_p2p_photo_multiple_qr)
    val photoUnreadableText = stringResource(R.string.gateway_p2p_photo_unreadable)
    val notHermesQrText = stringResource(R.string.gateway_p2p_qr_not_hermes)
    val invalidInputText = stringResource(R.string.gateway_p2p_invalid_input)

    fun cancelActivePhotoImport() {
        photoImportGeneration += 1L
        photoImportJob?.cancel()
        photoImportJob = null
        photoBusy = false
    }

    // Recompute makeActive default when the known gateway list updates (e.g. cold-launch load)
    // unless the user explicitly toggled the switch for the active candidate.
    LaunchedEffect(hasOtherGateways, defaultMakeActive) {
        formState = formState.syncGatewayDefaults(
            hasOtherGateways = hasOtherGateways,
            defaultMakeActive = defaultMakeActive,
        )
    }

    LaunchedEffect(redeemState) {
        if (redeemState is AppModel.P2pRedeemState.Paired) {
            closingAfterPaired = true
            scannerOpen = false
            onDismiss()
        }
    }

    // Consume external deep-link inbox deliveries only when the P2P form is visible and ready to
    // display them; while hidden (e.g. during a Direct/SSH save) or while pairing / Pending /
    // Paired dismissal is active, keep the item unconsumed so visible feedback is shown and the
    // link stays recoverable in the recreated editor.
    LaunchedEffect(incomingPairingItem?.first, visible, pairing, pendingOutcome, paired, closingAfterPaired) {
        val pending = incomingPairingItem ?: return@LaunchedEffect
        if (!visible || pairing || pendingOutcome != null || paired || closingAfterPaired) return@LaunchedEffect
        val (token, item) = pending
        scannerOpen = false
        cancelActivePhotoImport()
        formState = formState.onInboxItem(
            item = item,
            isPairingInProgress = false,
            hasOtherGateways = hasOtherGateways,
            defaultMakeActive = defaultMakeActive,
            busyMessage = busyNoticeText,
        )
        if (item is P2pPairingInboxItem.Valid) {
            dismissedRedeemError = true
        }
        onConsumeIncomingPairingItem(token)
    }

    // Destroy any P2pInviteSecret still held by this form when leaving composition, deferring
    // destruction until an active or cancelling AppModel redeem job completes so live FFI
    // pointers stay valid until the coroutine finishes unwinding.
    DisposableEffect(Unit) {
        onDispose {
            formDisposed.set(true)
            photoImportGeneration += 1L
            photoImportJob?.cancel()
            photoImportJob = null
            val state = formState
            val inFlight = activeRedeemRef.get()
            val inFlightSecret = inFlight?.first
            val secretsToDestroy = buildList {
                state.activeCandidate?.secret?.let(::add)
                (state.pendingReplacement as? P2pPendingReplacement.Candidate)?.candidate?.secret?.let(::add)
            }
            for (secret in secretsToDestroy) {
                if (secret !== inFlightSecret) {
                    runCatching { secret.destroy() }
                }
            }
            if (inFlight != null) {
                inFlight.second.invokeOnCompletion {
                    runCatching { inFlight.first.destroy() }
                }
            }
        }
    }

    // Clear the camera-denied banner automatically if the user returns after granting access in Settings.
    DisposableEffect(lifecycleOwner, context) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME && hasCameraPermission(context)) {
                cameraPermissionState = CameraPermissionBannerState.None
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }

    val cameraPermissionLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        if (granted) {
            cameraPermissionState = CameraPermissionBannerState.None
            scannerOpen = true
        } else {
            cameraPermissionState = if (shouldShowCameraPermissionRationale(context)) {
                CameraPermissionBannerState.DeniedCanRetry
            } else {
                CameraPermissionBannerState.PermanentlyDenied
            }
        }
    }

    fun startPhotoImport(uri: Uri) {
        photoImportJob?.cancel()
        val generation = photoImportGeneration + 1L
        photoImportGeneration = generation
        photoBusy = true
        photoImportJob = scope.launch {
            try {
                val result = photoImporter(context, uri, model::parseP2pPairingInput)
                if (photoImportGeneration != generation || formDisposed.get()) {
                    if (result is QrPhotoImportResult.Parsed) {
                        runCatching { result.input.secret.destroy() }
                    }
                    return@launch
                }
                when (result) {
                    is QrPhotoImportResult.Parsed -> {
                        formState = formState.onStructuredInput(
                            input = result.input,
                            source = P2pPairingSource.Image,
                            isPairingInProgress = pairing || pendingOutcome != null,
                            hasOtherGateways = hasOtherGateways,
                            defaultMakeActive = defaultMakeActive,
                            busyMessage = busyNoticeText,
                        )
                        dismissedRedeemError = true
                    }
                    QrPhotoImportResult.NoQrFound -> formState = formState.onCaptureError(photoNoQrText)
                    QrPhotoImportResult.MultipleQrCodes -> formState = formState.onCaptureError(photoMultipleQrText)
                    QrPhotoImportResult.NotHermesQr -> formState = formState.onCaptureError(notHermesQrText)
                    is QrPhotoImportResult.InvalidPairingInput -> formState = formState.onCaptureError(result.message)
                    QrPhotoImportResult.InvalidPairingFallback -> formState = formState.onCaptureError(invalidInputText)
                    QrPhotoImportResult.UnreadablePhoto -> formState = formState.onCaptureError(photoUnreadableText)
                }
            } finally {
                if (photoImportGeneration == generation) {
                    photoBusy = false
                }
            }
        }
    }

    val photoPickerLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.PickVisualMedia(),
    ) { uri ->
        if (uri != null) {
            startPhotoImport(uri)
        }
    }

    fun launchCameraScan() {
        if (!hasCamera || pairing || photoBusy) return
        if (hasCameraPermission(context)) {
            cameraPermissionState = CameraPermissionBannerState.None
            scannerOpen = true
        } else {
            cameraPermissionLauncher.launch(Manifest.permission.CAMERA)
        }
    }

    fun launchPhotoPicker() {
        if (pairing || photoBusy) return
        photoPickerLauncher.launch(
            PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly),
        )
    }

    fun pasteFromClipboard() {
        val clipboard = context.getSystemService(ClipboardManager::class.java)
        val clip = clipboard?.primaryClip
        if (clip != null && clip.itemCount > 0) {
            val text = clip.getItemAt(0)?.coerceToText(context)?.toString().orEmpty()
            if (text.isNotBlank()) {
                formState = formState.onPasteTextChanged(
                    text = text,
                    hasOtherGateways = hasOtherGateways,
                    defaultMakeActive = defaultMakeActive,
                    parser = model::parseP2pPairingInput,
                    fallbackErrorMessage = invalidInputText,
                )
                dismissedRedeemError = true
            }
        }
    }

    fun startPairing() {
        val candidate = formState.activeCandidate ?: return
        if (pairing || !formState.canSubmitPair(operatorName)) return
        cancelActivePhotoImport()
        dismissedRedeemError = false
        formState = formState.onStartPairing()
        // Pass opaque P2pInviteSecret directly to redeemP2pInviteSecret without calling reveal() (D2/D3/Item E).
        val secret = candidate.secret
        val job = model.startP2pRedeem(
            secret = secret,
            gatewayName = formState.gatewayName.trim(),
            operatorName = operatorName.trim(),
            makeActive = formState.makeActive,
        )
        val pair = secret to job
        activeRedeemRef.set(pair)
        job.invokeOnCompletion {
            if (formDisposed.get()) {
                runCatching { secret.destroy() }
            }
            activeRedeemRef.compareAndSet(pair, null)
        }
    }

    if (!visible) return

    if (scannerOpen && !pairing && pendingOutcome == null) {
        QrCameraScanner(
            isCompact = isCompact,
            onScanned = { parsed ->
                scannerOpen = false
                formState = formState.onStructuredInput(
                    input = parsed,
                    source = P2pPairingSource.Scan,
                    isPairingInProgress = false,
                    hasOtherGateways = hasOtherGateways,
                    defaultMakeActive = defaultMakeActive,
                    busyMessage = busyNoticeText,
                )
                dismissedRedeemError = true
            },
            onChoosePhoto = {
                scannerOpen = false
                launchPhotoPicker()
            },
            onClose = { scannerOpen = false },
        )
        return
    }

    val activeCandidate = formState.activeCandidate
    val preview = activeCandidate?.preview
    val parseError = formState.inputError

    GatewayEditorLayout(
        title = R.string.gateway_add,
        tabs = tabs,
        onDismiss = onDismiss,
        dismissEnabled = !pairing,
        action = {
            if (pendingOutcome == null) {
                Button(
                    enabled = !pairing && formState.canSubmitPair(operatorName),
                    onClick = ::startPairing,
                    modifier = Modifier.testTag(ADD_P2P_PAIR_BUTTON_TAG),
                ) {
                    Text(stringResource(R.string.gateway_p2p_pair))
                }
            } else {
                Button(onClick = onDismiss) {
                    Text(stringResource(R.string.gateway_p2p_done))
                }
            }
        },
    ) {
        val pending = pendingOutcome
        if (pending != null) {
            Card(
                colors = CardDefaults.cardColors(
                    containerColor = MaterialTheme.colorScheme.secondaryContainer,
                    contentColor = MaterialTheme.colorScheme.onSecondaryContainer,
                ),
            ) {
                Column(
                    modifier = Modifier.padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        text = stringResource(R.string.gateway_p2p_pending),
                        style = MaterialTheme.typography.titleMedium,
                    )
                    Text(
                        text = pending.message,
                        style = MaterialTheme.typography.bodyMedium,
                    )
                    Text(
                        text = stringResource(R.string.gateway_p2p_pending_hint, pending.gateway.name),
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
            }
            incomingPairingItem?.let { (token, _) ->
                DeferredPairingLinkBanner(
                    canOpenNow = true,
                    onOpen = { onReviewDeferredPairingItem?.invoke() ?: onDismiss() },
                    onDismiss = { onDiscardIncomingPairingItem(token) },
                )
            }
            formState.busyNotice?.let { notice ->
                BusyNoticeCard(
                    notice = notice,
                    onDismiss = { formState = formState.dismissBusyNotice() },
                )
            }
            return@GatewayEditorLayout
        }

        GatewayIdentityFields(
            serverName = formState.gatewayName,
            onServerNameChange = { formState = formState.onGatewayNameChanged(it) },
            operatorName = operatorName,
            onOperatorNameChange = { operatorName = it },
            enabled = !pairing,
            serverLabelRes = R.string.gateway_p2p_name,
            serverPlaceholderRes = R.string.gateway_p2p_name_placeholder,
            serverTag = ADD_P2P_SERVER_NAME_FIELD_TAG,
            operatorTag = ADD_P2P_OPERATOR_NAME_FIELD_TAG,
        )

        Text(
            text = stringResource(R.string.gateway_p2p_recommended),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Text(
            text = stringResource(R.string.gateway_p2p_instructions),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )

        if (photoBusy) {
            Row(
                modifier = Modifier.fillMaxWidth().testTag(ADD_P2P_PHOTO_READING_TAG),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
                Text(
                    text = stringResource(R.string.gateway_p2p_photo_reading),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }

        if (cameraPermissionState != CameraPermissionBannerState.None) {
            CameraPermissionBanner(
                state = cameraPermissionState,
                onRequestAgain = { cameraPermissionLauncher.launch(Manifest.permission.CAMERA) },
                onOpenSettings = { openAppSettings(context) },
            )
        }

        if ((pairing || paired || closingAfterPaired) && incomingPairingItem != null) {
            DeferredPairingLinkBanner(
                canOpenNow = false,
                message = busyNoticeText,
                onOpen = {},
                onDismiss = { onDiscardIncomingPairingItem(incomingPairingItem.first) },
            )
        }

        formState.busyNotice?.let { notice ->
            BusyNoticeCard(
                notice = notice,
                onDismiss = { formState = formState.dismissBusyNotice() },
            )
        }

        when (val staged = formState.pendingReplacement) {
            is P2pPendingReplacement.Candidate -> {
                Card(
                    modifier = Modifier.fillMaxWidth().testTag(ADD_P2P_REPLACE_BANNER_TAG),
                    colors = CardDefaults.cardColors(
                        containerColor = MaterialTheme.colorScheme.tertiaryContainer,
                        contentColor = MaterialTheme.colorScheme.onTertiaryContainer,
                    ),
                ) {
                    Column(
                        modifier = Modifier.fillMaxWidth().padding(12.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Text(
                            text = stringResource(R.string.gateway_p2p_replace_invite_title),
                            style = MaterialTheme.typography.titleSmall,
                        )
                        Text(
                            text = stringResource(
                                R.string.gateway_p2p_replace_invite_body,
                                staged.candidate.preview.serverFingerprint,
                            ),
                            style = MaterialTheme.typography.bodySmall,
                        )
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Button(
                                enabled = !pairing,
                                onClick = {
                                    formState = formState.confirmPendingReplacement(
                                        hasOtherGateways = hasOtherGateways,
                                        defaultMakeActive = defaultMakeActive,
                                    )
                                    dismissedRedeemError = true
                                },
                            ) {
                                Text(stringResource(R.string.gateway_p2p_replace_action))
                            }
                            OutlinedButton(
                                onClick = { formState = formState.dismissPendingReplacement() },
                            ) {
                                Text(stringResource(R.string.gateway_p2p_keep_current_action))
                            }
                        }
                    }
                }
            }
            is P2pPendingReplacement.InvalidLink -> {
                Card(
                    colors = CardDefaults.cardColors(
                        containerColor = MaterialTheme.colorScheme.errorContainer,
                        contentColor = MaterialTheme.colorScheme.onErrorContainer,
                    ),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth().padding(12.dp),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Icon(Icons.Filled.Warning, contentDescription = null, modifier = Modifier.size(18.dp))
                        Text(
                            text = staged.message,
                            style = MaterialTheme.typography.bodySmall,
                            modifier = Modifier.weight(1f),
                        )
                        TextButton(onClick = { formState = formState.dismissPendingReplacement() }) {
                            Text(stringResource(R.string.gateway_p2p_dismiss_notice))
                        }
                    }
                }
            }
            null -> Unit
        }

        if (activeCandidate == null || activeCandidate.source == P2pPairingSource.Paste) {
            NoPersonalizedLearning {
                Row(
                    Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    OutlinedTextField(
                        value = formState.pasteText,
                        onValueChange = {
                            formState = formState.onPasteTextChanged(
                                text = it,
                                hasOtherGateways = hasOtherGateways,
                                defaultMakeActive = defaultMakeActive,
                                parser = model::parseP2pPairingInput,
                                fallbackErrorMessage = invalidInputText,
                            )
                            dismissedRedeemError = true
                        },
                        enabled = !pairing,
                        label = { Text(stringResource(R.string.gateway_p2p_invite)) },
                        placeholder = { Text(stringResource(R.string.gateway_p2p_invite_placeholder)) },
                        minLines = 3,
                        maxLines = 6,
                        isError = parseError != null,
                        supportingText = { Text(parseError ?: stringResource(R.string.gateway_p2p_invite_hint)) },
                        keyboardOptions = KeyboardOptions(
                            keyboardType = KeyboardType.Ascii,
                            autoCorrectEnabled = false,
                        ),
                        textStyle = MaterialTheme.typography.bodySmall.copy(
                            fontFamily = FontFamily.Monospace,
                            textDirection = TextDirection.Ltr,
                        ),
                        modifier = Modifier.weight(1f).testTag(ADD_P2P_INVITE_FIELD_TAG),
                    )
                    TextButton(
                        enabled = !pairing && !photoBusy,
                        onClick = ::pasteFromClipboard,
                        modifier = Modifier.testTag(ADD_P2P_PASTE_BUTTON_TAG),
                    ) {
                        Text(stringResource(R.string.gateway_p2p_paste))
                    }
                }
            }
        } else {
            val sourceLabel = when (activeCandidate.source) {
                P2pPairingSource.Scan -> R.string.gateway_p2p_source_scan
                P2pPairingSource.Image -> R.string.gateway_p2p_source_image
                P2pPairingSource.ExternalLink -> R.string.gateway_p2p_source_external_link
                P2pPairingSource.Paste -> R.string.gateway_p2p_invite
            }
            Surface(
                modifier = Modifier.fillMaxWidth().testTag(ADD_P2P_LOADED_SOURCE_TAG),
                shape = MaterialTheme.shapes.medium,
                color = MaterialTheme.colorScheme.surfaceContainerHigh,
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        text = stringResource(sourceLabel),
                        style = MaterialTheme.typography.bodyMedium,
                        modifier = Modifier.weight(1f),
                    )
                    TextButton(
                        enabled = !pairing,
                        onClick = {
                            cancelActivePhotoImport()
                            formState = formState.clearCandidate(defaultMakeActive)
                        },
                    ) {
                        Text(stringResource(R.string.gateway_p2p_clear_invite))
                    }
                }
            }
        }

        Column(Modifier.fillMaxWidth()) {
            if (hasCamera) {
                P2pInviteActionRow(
                    R.string.gateway_p2p_scan_qr, R.drawable.ic_qr_scan, ADD_P2P_SCAN_QR_BUTTON_TAG,
                    enabled = !pairing && !photoBusy, onClick = ::launchCameraScan,
                )
            }
            P2pInviteActionRow(
                R.string.gateway_p2p_choose_photo, R.drawable.ic_chat_image, ADD_P2P_CHOOSE_PHOTO_BUTTON_TAG,
                enabled = !pairing && !photoBusy, onClick = ::launchPhotoPicker,
            )
        }

        if (formState.showExternalLinkBanner) {
            Card(
                modifier = Modifier.fillMaxWidth().testTag(ADD_P2P_EXTERNAL_LINK_BANNER_TAG),
                colors = CardDefaults.cardColors(
                    containerColor = MaterialTheme.colorScheme.tertiaryContainer,
                    contentColor = MaterialTheme.colorScheme.onTertiaryContainer,
                ),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(12.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.Top,
                ) {
                    Icon(Icons.Filled.Warning, contentDescription = null, modifier = Modifier.size(20.dp))
                    Text(
                        text = stringResource(R.string.gateway_p2p_external_link_banner),
                        style = MaterialTheme.typography.bodyMedium,
                        modifier = Modifier.weight(1f),
                    )
                }
            }
        }

        if (redeemError != null) {
            Card(
                colors = CardDefaults.cardColors(
                    containerColor = MaterialTheme.colorScheme.errorContainer,
                    contentColor = MaterialTheme.colorScheme.onErrorContainer,
                ),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(12.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.Top,
                ) {
                    Icon(Icons.Filled.Warning, contentDescription = null)
                    Text(
                        text = redeemError,
                        style = MaterialTheme.typography.bodyMedium,
                        modifier = Modifier.weight(1f),
                    )
                }
            }
        }

        if (pairing) {
            Card(
                colors = CardDefaults.cardColors(
                    containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
                ),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(14.dp),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(20.dp),
                        strokeWidth = 2.dp,
                    )
                    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(
                            text = stageLabel(stage),
                            style = MaterialTheme.typography.bodyMedium,
                        )
                        Text(
                            text = stringResource(R.string.gateway_p2p_encryption),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }

        if (preview != null) {
            InvitePreviewCard(preview)

            HorizontalDivider()

            EditorSwitchRow(
                title = stringResource(R.string.gateway_p2p_focus),
                checked = formState.makeActive,
                enabled = !pairing,
                onCheckedChange = { formState = formState.onMakeActiveChanged(it) },
            )
        }

        Spacer(modifier = Modifier.height(16.dp))
    }
}

@Composable
private fun P2pInviteActionRow(label: Int, icon: Int, tag: String, enabled: Boolean, onClick: () -> Unit) {
    val colors = MaterialTheme.colorScheme
    val color = if (enabled) colors.onSurface else colors.onSurface.copy(alpha = 0.38f)
    ListItem(
        headlineContent = { Text(stringResource(label), color = color) },
        leadingContent = { Icon(painterResource(icon), contentDescription = null, tint = color) },
        modifier = Modifier.fillMaxWidth().testTag(tag).clickable(enabled = enabled, onClick = onClick),
    )
}

@Composable
internal fun DeferredPairingLinkBanner(
    canOpenNow: Boolean,
    onOpen: () -> Unit,
    onDismiss: () -> Unit,
    message: String = stringResource(R.string.gateway_p2p_deferred_link_notice),
) {
    Card(
        modifier = Modifier.fillMaxWidth().testTag(ADD_P2P_DEFERRED_LINK_NOTICE_TAG),
        colors = CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.tertiaryContainer,
            contentColor = MaterialTheme.colorScheme.onTertiaryContainer,
        ),
    ) {
        Column(
            modifier = Modifier.fillMaxWidth().padding(12.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                text = message,
                style = MaterialTheme.typography.bodySmall,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (canOpenNow) {
                    Button(onClick = onOpen) {
                        Text(stringResource(R.string.gateway_p2p_deferred_link_open))
                    }
                }
                TextButton(onClick = onDismiss) {
                    Text(stringResource(R.string.gateway_p2p_dismiss_notice))
                }
            }
        }
    }
}

@Composable
private fun BusyNoticeCard(
    notice: String,
    onDismiss: () -> Unit,
) {
    Card(
        modifier = Modifier.fillMaxWidth().testTag(ADD_P2P_BUSY_NOTICE_TAG),
        colors = CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.secondaryContainer,
            contentColor = MaterialTheme.colorScheme.onSecondaryContainer,
        ),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth().padding(12.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = notice,
                style = MaterialTheme.typography.bodySmall,
                modifier = Modifier.weight(1f),
            )
            TextButton(onClick = onDismiss) {
                Text(stringResource(R.string.gateway_p2p_dismiss_notice))
            }
        }
    }
}

@Composable
private fun CameraPermissionBanner(
    state: CameraPermissionBannerState,
    onRequestAgain: () -> Unit,
    onOpenSettings: () -> Unit,
) {
    Card(
        modifier = Modifier.fillMaxWidth().testTag(ADD_P2P_CAMERA_PERMISSION_BANNER_TAG),
        colors = CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.secondaryContainer,
            contentColor = MaterialTheme.colorScheme.onSecondaryContainer,
        ),
    ) {
        Column(
            modifier = Modifier.fillMaxWidth().padding(12.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                text = stringResource(
                    if (state == CameraPermissionBannerState.PermanentlyDenied) {
                        R.string.gateway_p2p_camera_denied_settings
                    } else {
                        R.string.gateway_p2p_camera_denied_retry
                    },
                ),
                style = MaterialTheme.typography.bodySmall,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (state == CameraPermissionBannerState.DeniedCanRetry) {
                    OutlinedButton(onClick = onRequestAgain) {
                        Text(stringResource(R.string.gateway_p2p_camera_allow))
                    }
                }
                OutlinedButton(
                    onClick = onOpenSettings,
                    modifier = Modifier.testTag(ADD_P2P_OPEN_SETTINGS_BUTTON_TAG),
                ) {
                    Text(stringResource(R.string.gateway_p2p_open_settings))
                }
            }
        }
    }
}

@Composable
private fun InvitePreviewCard(preview: P2pInvitePreview) {
    OutlinedCard(modifier = Modifier.fillMaxWidth()) {
        Column(
            modifier = Modifier.padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.Top,
            ) {
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    Text(
                        text = preview.nameHint ?: stringResource(R.string.gateway_p2p_server),
                        style = MaterialTheme.typography.titleMedium,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (preview.nameHint != null) {
                        Text(
                            text = stringResource(R.string.gateway_p2p_name_hint_unverified),
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
                val bootstrapLabel = preview.bootstrap?.let {
                    stringResource(R.string.gateway_p2p_bootstrap_custom, it.size)
                } ?: stringResource(R.string.gateway_p2p_bootstrap_public)
                Surface(
                    shape = MaterialTheme.shapes.small,
                    color = MaterialTheme.colorScheme.secondaryContainer,
                    contentColor = MaterialTheme.colorScheme.onSecondaryContainer,
                ) {
                    Text(
                        text = bootstrapLabel,
                        style = MaterialTheme.typography.labelMedium,
                        modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
                    )
                }
            }

            // Prominent server key fingerprint (D3).
            Surface(
                modifier = Modifier.fillMaxWidth(),
                shape = MaterialTheme.shapes.small,
                color = MaterialTheme.colorScheme.surfaceContainerHighest,
            ) {
                Column(
                    modifier = Modifier.fillMaxWidth().padding(10.dp),
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    Text(
                        text = stringResource(R.string.gateway_p2p_server_fingerprint_label),
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Text(
                        text = preview.serverFingerprint,
                        style = MaterialTheme.typography.titleSmall.copy(
                            fontFamily = FontFamily.Monospace,
                            fontWeight = FontWeight.SemiBold,
                            textDirection = TextDirection.Ltr,
                        ),
                        color = MaterialTheme.colorScheme.onSurface,
                    )
                }
            }

            Text(
                text = stringResource(R.string.gateway_p2p_invite_id, preview.inviteId),
                style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )

            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                val expiryText = remember(preview.expiresAt) { formatExpiryTimestamp(preview.expiresAt) }
                Text(
                    text = stringResource(R.string.gateway_p2p_expires, expiryText),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Text(
                    text = stringResource(R.string.gateway_p2p_clock_skew_advice),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }

            preview.bootstrap?.let { bootstrap ->
                Text(
                    text = stringResource(R.string.gateway_p2p_bootstrap, bootstrap.joinToString(", ")),
                    style = MaterialTheme.typography.bodySmall.copy(
                        fontFamily = FontFamily.Monospace,
                        textDirection = TextDirection.Ltr,
                    ),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }

            if (preview.likelyExpired) {
                Card(
                    colors = CardDefaults.cardColors(
                        containerColor = MaterialTheme.colorScheme.errorContainer,
                        contentColor = MaterialTheme.colorScheme.onErrorContainer,
                    ),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth().padding(10.dp),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Icon(Icons.Filled.Warning, contentDescription = null, modifier = Modifier.size(18.dp))
                        Text(
                            text = stringResource(R.string.gateway_p2p_expired),
                            style = MaterialTheme.typography.bodySmall,
                            modifier = Modifier.weight(1f),
                        )
                    }
                }
            }

            // Explicit persistent owner-access disclosure (D3).
            Surface(
                modifier = Modifier.fillMaxWidth().testTag(ADD_P2P_OWNER_ACCESS_TAG),
                shape = MaterialTheme.shapes.small,
                color = MaterialTheme.colorScheme.surfaceContainerHigh,
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(10.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(
                        imageVector = Icons.Filled.Lock,
                        contentDescription = null,
                        modifier = Modifier.size(18.dp),
                        tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Text(
                        text = stringResource(R.string.gateway_p2p_owner_access_notice),
                        style = MaterialTheme.typography.bodySmall,
                        modifier = Modifier.weight(1f),
                    )
                }
            }
        }
    }
}

@Composable
private fun stageLabel(stage: P2pRedeemStage?): String = when (stage) {
    P2pRedeemStage.CREATING_IDENTITY -> stringResource(R.string.gateway_p2p_stage_identity)
    P2pRedeemStage.CONNECTING -> stringResource(R.string.gateway_p2p_stage_connecting)
    P2pRedeemStage.REDEEMING -> stringResource(R.string.gateway_p2p_stage_redeeming)
    P2pRedeemStage.SAVING -> stringResource(R.string.gateway_p2p_stage_saving)
    null -> stringResource(R.string.gateway_p2p_stage_pairing)
}

private fun formatExpiryTimestamp(epochSeconds: ULong): String {
    val instant = Instant.ofEpochSecond(epochSeconds.toLong())
    return DateTimeFormatter.ofLocalizedDateTime(FormatStyle.MEDIUM)
        .withZone(ZoneId.systemDefault())
        .format(instant)
}
