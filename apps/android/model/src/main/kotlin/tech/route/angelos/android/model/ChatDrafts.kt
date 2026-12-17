package tech.route.angelos.android.model

import tech.route.angelos.android.core.AttachmentResult
import tech.route.angelos.android.core.CreateSessionOptions
import tech.route.angelos.android.core.DraftEvent
import tech.route.angelos.android.core.DraftListRow
import tech.route.angelos.android.core.DraftPhase
import tech.route.angelos.android.core.DraftSendStep
import tech.route.angelos.android.core.DraftSummaryInput
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.PromptAttachment
import tech.route.angelos.android.core.draftDefaultTitle
import tech.route.angelos.android.core.draftHasContent
import tech.route.angelos.android.core.draftListRows
import tech.route.angelos.android.core.draftPruneExpiredIds
import tech.route.angelos.android.core.draftRestorePhase
import tech.route.angelos.android.core.draftRetryPlan
import tech.route.angelos.android.core.draftTransition
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.File
import java.io.IOException
import java.util.UUID
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

private const val LOCAL_DRAFTS_SLOT = "local-drafts-v1"
private const val LOCAL_DRAFTS_MAGIC = 0x48445246 // "HDRF"
private const val LOCAL_DRAFTS_VERSION_V1 = 1
private const val LOCAL_DRAFTS_VERSION = 2
private const val MAX_DRAFT_STRING_BYTES = 16 * 1024 * 1024
internal const val DRAFT_REF_PREFIX = "draft:"

/** Cached attachment upload result for a draft so retrying a failed Submit skips re-upload. */
internal data class UploadedDraftBatch(
    val rows: List<PromptAttachment>,
    val sent: List<SentAttachment>,
    val refTexts: List<String>,
)

internal data class StoredUploadedPart(
    val name: String,
    val refText: String?,
    val attachments: List<PromptAttachment>,
)

/** Persisted snapshot of one local draft stored on-device (per gateway, 7-day TTL). */
internal data class StoredDraftRecord(
    val id: String,
    val gatewayId: String,
    val profile: String,
    val projectId: String?,
    val projectLabel: String?,
    val cwd: String?,
    val model: String?,
    val provider: String?,
    val reasoning: String?,
    val fast: Boolean?,
    val text: String,
    val attachments: List<StoredDraftAttachment>,
    val updatedAtSecs: Long,
    val createRequestId: String = UUID.randomUUID().toString(),
    val createdSessionId: String? = null,
    val failedStep: DraftSendStep? = null,
)

internal data class StoredDraftAttachment(
    val path: String,
    val name: String,
    val mime: String,
    val sizeBytes: Long,
    val uploaded: List<StoredUploadedPart> = emptyList(),
)

internal object DraftRecordCodec {
    fun encode(records: List<StoredDraftRecord>): ByteArray {
        val baos = ByteArrayOutputStream()
        DataOutputStream(baos).use { out ->
            out.writeInt(LOCAL_DRAFTS_MAGIC)
            out.writeInt(LOCAL_DRAFTS_VERSION)
            out.writeInt(records.size)
            for (r in records) {
                out.writeLenUtf(r.id)
                out.writeLenUtf(r.gatewayId)
                out.writeLenUtf(r.profile)
                out.writeOptLenUtf(r.projectId)
                out.writeOptLenUtf(r.projectLabel)
                out.writeOptLenUtf(r.cwd)
                out.writeOptLenUtf(r.model)
                out.writeOptLenUtf(r.provider)
                out.writeOptLenUtf(r.reasoning)
                out.writeByte(when (r.fast) { null -> 0; false -> 1; true -> 2 })
                out.writeLenUtf(r.text)
                out.writeLong(r.updatedAtSecs)
                out.writeLenUtf(r.createRequestId)
                out.writeOptLenUtf(r.createdSessionId)
                out.writeByte(
                    when (r.failedStep) {
                        null -> 0
                        DraftSendStep.CREATE -> 1
                        DraftSendStep.UPLOAD -> 2
                        DraftSendStep.SUBMIT -> 3
                    },
                )
                out.writeInt(r.attachments.size)
                for (a in r.attachments) {
                    out.writeLenUtf(a.path)
                    out.writeLenUtf(a.name)
                    out.writeLenUtf(a.mime)
                    out.writeLong(a.sizeBytes)
                    out.writeInt(a.uploaded.size)
                    for (part in a.uploaded) {
                        out.writeLenUtf(part.name)
                        out.writeOptLenUtf(part.refText)
                        out.writeInt(part.attachments.size)
                        for (pa in part.attachments) {
                            out.writeLenUtf(pa.path)
                            out.writeLenUtf(pa.mime)
                        }
                    }
                }
            }
        }
        return baos.toByteArray()
    }

    fun decode(bytes: ByteArray): List<StoredDraftRecord> = runCatching {
        DataInputStream(ByteArrayInputStream(bytes)).use { inp ->
            if (inp.readInt() != LOCAL_DRAFTS_MAGIC) return emptyList()
            when (inp.readInt()) {
                LOCAL_DRAFTS_VERSION_V1 -> decodeV1(inp)
                LOCAL_DRAFTS_VERSION -> decodeV2(inp)
                else -> emptyList()
            }
        }
    }.getOrDefault(emptyList())

    private fun decodeV1(inp: DataInputStream): List<StoredDraftRecord> {
        val count = inp.readInt().coerceIn(0, 500)
        return buildList(count) {
            repeat(count) {
                val id = inp.readUTF()
                val gatewayId = inp.readUTF()
                val profile = inp.readUTF()
                val projectId = inp.readOptUtfV1()
                val projectLabel = inp.readOptUtfV1()
                val cwd = inp.readOptUtfV1()
                val model = inp.readOptUtfV1()
                val provider = inp.readOptUtfV1()
                val reasoning = inp.readOptUtfV1()
                val fast = when (inp.readByte().toInt()) { 1 -> false; 2 -> true; else -> null }
                val text = inp.readUTF()
                val updatedAtSecs = inp.readLong()
                val attCount = inp.readInt().coerceIn(0, 50)
                val atts = buildList(attCount) {
                    repeat(attCount) {
                        add(
                            StoredDraftAttachment(
                                path = inp.readUTF(),
                                name = inp.readUTF(),
                                mime = inp.readUTF(),
                                sizeBytes = inp.readLong(),
                            ),
                        )
                    }
                }
                add(
                    StoredDraftRecord(
                        id = id,
                        gatewayId = gatewayId,
                        profile = profile,
                        projectId = projectId,
                        projectLabel = projectLabel,
                        cwd = cwd,
                        model = model,
                        provider = provider,
                        reasoning = reasoning,
                        fast = fast,
                        text = text,
                        attachments = atts,
                        updatedAtSecs = updatedAtSecs,
                    ),
                )
            }
        }
    }

    private fun decodeV2(inp: DataInputStream): List<StoredDraftRecord> {
        val count = inp.readInt().coerceIn(0, 500)
        return buildList(count) {
            repeat(count) {
                val id = inp.readLenUtf()
                val gatewayId = inp.readLenUtf()
                val profile = inp.readLenUtf()
                val projectId = inp.readOptLenUtf()
                val projectLabel = inp.readOptLenUtf()
                val cwd = inp.readOptLenUtf()
                val model = inp.readOptLenUtf()
                val provider = inp.readOptLenUtf()
                val reasoning = inp.readOptLenUtf()
                val fast = when (inp.readByte().toInt()) { 1 -> false; 2 -> true; else -> null }
                val text = inp.readLenUtf()
                val updatedAtSecs = inp.readLong()
                val createRequestId = inp.readLenUtf().ifBlank { UUID.randomUUID().toString() }
                val createdSessionId = inp.readOptLenUtf()
                val failedStep = when (inp.readByte().toInt()) {
                    1 -> DraftSendStep.CREATE
                    2 -> DraftSendStep.UPLOAD
                    3 -> DraftSendStep.SUBMIT
                    else -> null
                }
                val attCount = inp.readInt().coerceIn(0, 50)
                val atts = buildList(attCount) {
                    repeat(attCount) {
                        val path = inp.readLenUtf()
                        val name = inp.readLenUtf()
                        val mime = inp.readLenUtf()
                        val sizeBytes = inp.readLong()
                        val partCount = inp.readInt().coerceIn(0, 50)
                        val uploaded = buildList(partCount) {
                            repeat(partCount) {
                                val partName = inp.readLenUtf()
                                val refText = inp.readOptLenUtf()
                                val paCount = inp.readInt().coerceIn(0, 50)
                                val pas = buildList(paCount) {
                                    repeat(paCount) {
                                        add(PromptAttachment(path = inp.readLenUtf(), mime = inp.readLenUtf()))
                                    }
                                }
                                add(StoredUploadedPart(name = partName, refText = refText, attachments = pas))
                            }
                        }
                        add(
                            StoredDraftAttachment(
                                path = path,
                                name = name,
                                mime = mime,
                                sizeBytes = sizeBytes,
                                uploaded = uploaded,
                            ),
                        )
                    }
                }
                add(
                    StoredDraftRecord(
                        id = id,
                        gatewayId = gatewayId,
                        profile = profile,
                        projectId = projectId,
                        projectLabel = projectLabel,
                        cwd = cwd,
                        model = model,
                        provider = provider,
                        reasoning = reasoning,
                        fast = fast,
                        text = text,
                        attachments = atts,
                        updatedAtSecs = updatedAtSecs,
                        createRequestId = createRequestId,
                        createdSessionId = createdSessionId,
                        failedStep = failedStep,
                    ),
                )
            }
        }
    }

    private fun DataOutputStream.writeLenUtf(v: String) {
        val bytes = v.toByteArray(Charsets.UTF_8)
        writeInt(bytes.size)
        write(bytes)
    }

    private fun DataOutputStream.writeOptLenUtf(v: String?) {
        if (v == null) {
            writeBoolean(false)
        } else {
            writeBoolean(true)
            writeLenUtf(v)
        }
    }

    private fun DataInputStream.readLenUtf(): String {
        val len = readInt()
        if (len < 0 || len > MAX_DRAFT_STRING_BYTES) throw IOException("Invalid UTF-8 length: $len")
        val buf = ByteArray(len)
        readFully(buf)
        return String(buf, Charsets.UTF_8)
    }

    private fun DataInputStream.readOptLenUtf(): String? = if (readBoolean()) readLenUtf() else null

    private fun DataInputStream.readOptUtfV1(): String? = if (readBoolean()) readUTF() else null
}

/**
 * Open a local draft chat immediately without calling `session.create` on the gateway.
 * Nothing is listed on the gateway until the user sends the first message.
 */
fun ChatController.openDraft(
    gatewayId: String,
    profile: String? = null,
    projectId: String? = null,
    projectLabel: String? = null,
    cwd: String? = null,
    select: Boolean = true,
): Job = onModel {
    openDraftInternal(
        gatewayId = gatewayId,
        profile = profile,
        projectId = projectId,
        projectLabel = projectLabel,
        cwd = cwd,
        select = select,
    )
}

internal fun ChatController.openDraftInternal(
    gatewayId: String,
    profile: String? = null,
    projectId: String? = null,
    projectLabel: String? = null,
    cwd: String? = null,
    select: Boolean = true,
    existingId: String? = null,
    existingCreateRequestId: String? = null,
    existingCreatedSessionId: String? = null,
): ChatSession {
    val normalizedProfile = profile?.trim()?.takeIf { it.isNotEmpty() } ?: "default"
    val draftId = existingId ?: UUID.randomUUID().toString()
    val ref = if (!existingCreatedSessionId.isNullOrBlank()) {
        SessionRef(gatewayId, existingCreatedSessionId)
    } else {
        SessionRef(gatewayId, "$DRAFT_REF_PREFIX$draftId")
    }
    val state = SessionState(ref, normalizedProfile, title = draftDefaultTitle())
    val session = ChatSession(state) { false }.apply {
        this.localDraftId = draftId
        this.draftCreateRequestId = existingCreateRequestId?.takeIf { it.isNotBlank() } ?: UUID.randomUUID().toString()
        this.draftCreatedSessionId = existingCreatedSessionId?.takeIf { it.isNotBlank() }
        this.createdHere = true
        this.createdCwd = cwd
        this.draftProjectId = projectId?.trim()?.takeIf { it.isNotEmpty() }
        this.draftProjectLabel = projectLabel?.trim()?.takeIf { it.isNotEmpty() }
        this.draftUpdatedAtSecs = draftClockSecs()
        setDraftPhase(DraftPhase.Draft)
        publish()
    }
    _sessions.update { it + (ref to session) }
    if (select || (_selected.value == null && activeGatewayId() == gatewayId)) {
        select(session)
    }
    requestComposerFocus(ref)
    return session
}

/** Reopen a locally persisted draft from the "Drafts · only on this device" list. */
fun ChatController.reopenDraft(draftId: String): Job = onModel {
    val open = _sessions.value.values.firstOrNull { it.localDraftId == draftId }
    if (open != null) {
        select(open)
        requestComposerFocus(open.ref)
        return@onModel
    }
    val record = storedDrafts[draftId] ?: return@onModel
    val session = openDraftInternal(
        gatewayId = record.gatewayId,
        profile = record.profile,
        projectId = record.projectId,
        projectLabel = record.projectLabel,
        cwd = record.cwd,
        select = true,
        existingId = record.id,
        existingCreateRequestId = record.createRequestId,
        existingCreatedSessionId = record.createdSessionId,
    )
    session.draftUpdatedAtSecs = record.updatedAtSecs
    session.newChatOptions = NewChatOptions(
        model = record.model,
        provider = record.provider,
        reasoning = record.reasoning,
        fast = record.fast,
    )
    session.state.updateInfo {
        it.copy(
            model = record.model ?: it.model,
            provider = record.provider ?: it.provider,
            reasoningEffort = record.reasoning ?: it.reasoningEffort,
            fast = record.fast ?: it.fast,
        )
    }
    if (record.text.isNotEmpty()) {
        session.editDraft(record.text)
    }
    var allAttachmentsUploaded = record.attachments.isNotEmpty()
    for (att in record.attachments) {
        val file = File(att.path)
        if (file.exists()) {
            val local = LocalChatAttachment(
                name = att.name,
                mime = att.mime,
                file = file,
            )
            session.outgoing.items += AttachmentEntry().apply {
                this.local = local
                if (att.uploaded.isNotEmpty()) {
                    for (part in att.uploaded) {
                        this.staged += AttachmentResult(
                            attachments = part.attachments,
                            name = part.name,
                            message = null,
                            refText = part.refText,
                        )
                    }
                    this.stagedAsMessaging = false // Local drafts create non-messaging sessions.
                    this.stage = ChatAttachmentChip.Stage.Uploaded
                } else {
                    allAttachmentsUploaded = false
                    this.stage = ChatAttachmentChip.Stage.Ready
                }
            }
        } else {
            allAttachmentsUploaded = false
        }
    }
    session.setDraftPhase(
        draftRestorePhase(
            createdSessionId = record.createdSessionId,
            failedStep = record.failedStep,
            attachmentsUploaded = allAttachmentsUploaded,
        ),
    )
    session.outgoing.publish()
    session.publish()
}

/** Discard a local draft (from swipe/menu "Discard draft" or when leaving an empty draft). */
fun ChatController.discardDraft(draftId: String): Job = onModel {
    discardDraftInternal(draftId)
}

internal fun ChatController.discardDraftInternal(draftId: String) {
    val open = _sessions.value.values.firstOrNull { it.localDraftId == draftId }
    if (open != null) {
        if (_selected.value === open) {
            _selected.value = null
        }
        deleteComposerFiles(open.outgoing.items.mapNotNull { it.local?.file })
        open.outgoing.items.clear()
        open.outgoing.publish()
        _sessions.update { it - open.ref }
    }
    val removed = storedDrafts.remove(draftId)
    if (removed != null && open == null) {
        deleteComposerFiles(removed.attachments.map { File(it.path) })
    }
    publishDraftRows()
    persistDraftsAsync()
}

/** Remove all persisted drafts and their staged attachment files for a removed gateway. */
internal fun ChatController.removeDraftsForGateway(gatewayId: String) {
    val matching = storedDrafts.values.filter { it.gatewayId == gatewayId }
    if (matching.isEmpty()) return
    for (rec in matching) {
        storedDrafts.remove(rec.id)
        deleteComposerFiles(rec.attachments.map { File(it.path) })
    }
    publishDraftRows()
    persistDraftsAsync()
}

/**
 * Called whenever the user leaves a local draft (`showRecent()` or selecting another chat).
 * An empty draft vanishes immediately; a draft with text or attachments is persisted locally.
 */
internal fun ChatController.onLeaveDraft(session: ChatSession) {
    val draftId = session.localDraftId ?: return
    // Do not tear down a draft whose first send is currently in flight.
    if (tech.route.angelos.android.core.draftIsSending(session.draftPhase.value)) return
    val text = session.draft.value
    val attCount = session.outgoing.items.size.toUInt()
    if (!draftHasContent(text, attCount)) {
        discardDraftInternal(draftId)
    } else {
        saveDraftRecord(session)
    }
}

internal fun ChatController.saveDraftRecord(session: ChatSession) {
    updateDraftRecord(session)
    persistDraftsAsync()
}

private fun ChatController.updateDraftRecord(session: ChatSession) {
    val draftId = session.localDraftId ?: return
    val text = session.draft.value
    val attachments = session.outgoing.items.mapNotNull { entry ->
        entry.local?.let {
            StoredDraftAttachment(
                path = it.file.path,
                name = it.name,
                mime = it.mime,
                sizeBytes = it.file.length(),
                uploaded = entry.staged.map { staged ->
                    StoredUploadedPart(
                        name = staged.name,
                        refText = staged.refText,
                        attachments = staged.attachments,
                    )
                },
            )
        }
    }
    val phase = session.draftPhase.value
    val createdSessionId = session.draftCreatedSessionId ?: when (phase) {
        is DraftPhase.Uploading -> phase.sessionId
        is DraftPhase.Submitting -> phase.sessionId
        is DraftPhase.Live -> phase.sessionId
        is DraftPhase.Failed -> phase.sessionId
        else -> null
    }
    val failedStep = when (phase) {
        is DraftPhase.Failed -> phase.step
        is DraftPhase.Uploading -> DraftSendStep.UPLOAD
        is DraftPhase.Submitting -> DraftSendStep.SUBMIT
        else -> null
    }
    if (!draftHasContent(text, attachments.size.toUInt()) && createdSessionId == null) {
        storedDrafts.remove(draftId)
    } else {
        session.draftUpdatedAtSecs = draftClockSecs()
        storedDrafts[draftId] = StoredDraftRecord(
            id = draftId,
            gatewayId = session.ref.gatewayId,
            profile = session.profile,
            projectId = session.draftProjectId,
            projectLabel = session.draftProjectLabel,
            cwd = session.createdCwd,
            model = session.newChatOptions.model,
            provider = session.newChatOptions.provider,
            reasoning = session.newChatOptions.reasoning,
            fast = session.newChatOptions.fast,
            text = text,
            attachments = attachments,
            updatedAtSecs = session.draftUpdatedAtSecs,
            createRequestId = session.draftCreateRequestId,
            createdSessionId = createdSessionId,
            failedStep = failedStep,
        )
    }
    publishDraftRows()
}

/** Startup cleanup must spare local picks and share inbox files still owned by drafts. */
fun ChatCacheStore.draftAttachmentFiles(): Set<File> {
    val bytes = read(LOCAL_DRAFTS_SLOT) ?: return emptySet()
    return DraftRecordCodec.decode(bytes).flatMap { record ->
        record.attachments.map { File(it.path) }
    }.toSet()
}

internal fun ChatController.loadPersistedDrafts() {
    val bytes = draftStore.read(LOCAL_DRAFTS_SLOT) ?: return
    val decoded = DraftRecordCodec.decode(bytes)
    if (decoded.isEmpty()) return
    val now = draftClockSecs().toULong()
    val summaryInputs = decoded.map { it.toSummaryInput(botLabelFor(it.gatewayId, it.profile)) }
    val expiredIds = draftPruneExpiredIds(summaryInputs, now).toSet()
    for (rec in decoded) {
        if (rec.id in expiredIds) {
            deleteComposerFiles(rec.attachments.map { File(it.path) })
        } else {
            storedDrafts[rec.id] = rec
        }
    }
    publishDraftRows()
    if (expiredIds.isNotEmpty()) {
        persistDraftsAsync()
    }
}

internal fun ChatController.publishDraftRows() {
    val now = draftClockSecs().toULong()
    val allInputs = storedDrafts.values.map { it.toSummaryInput(botLabelFor(it.gatewayId, it.profile)) }
    val expired = draftPruneExpiredIds(allInputs, now)
    if (expired.isNotEmpty()) {
        for (id in expired) {
            storedDrafts.remove(id)?.let { rec ->
                deleteComposerFiles(rec.attachments.map { File(it.path) })
            }
        }
    }
    val remaining = storedDrafts.values.map { it.toSummaryInput(botLabelFor(it.gatewayId, it.profile)) }
    val byGateway = remaining.map { it.gatewayId }.distinct().associateWith { gw ->
        draftListRows(remaining, gw, now)
    }
    _draftRows.value = byGateway
}

private fun ChatController.persistDraftsAsync() {
    onModel { persistDrafts() }
}

// Take the latest snapshot on the model dispatcher *after* acquiring the lock.
// Even a delayed edit job then sees a subsequent discard or promotion.
private suspend fun ChatController.persistDrafts(): Boolean = draftWriteLock.withLock {
    val snapshot = storedDrafts.values.toList()
    withContext(ioDispatcher) {
        try {
            if (snapshot.isEmpty()) {
                draftStore.delete(LOCAL_DRAFTS_SLOT)
                true
            } else {
                draftStore.write(LOCAL_DRAFTS_SLOT, DraftRecordCodec.encode(snapshot))
            }
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            false
        }
    }
}

private suspend fun ChatController.persistBeforeSend(session: ChatSession) {
    updateDraftRecord(session)
    if (!persistDrafts() && draftStore !== NoChatCacheStore) {
        throw IOException("Could not save draft")
    }
}

private fun ChatController.botLabelFor(gatewayId: String, profile: String): String {
    val name = profile.trim().ifEmpty { "default" }
    val match = _recent.value[gatewayId]?.rawGroups?.firstOrNull {
        it.profile.name.equals(name, ignoreCase = true)
    }?.profile
    val display = match?.displayName?.trim()?.takeIf { it.isNotEmpty() }
    return display ?: if (name.equals("default", ignoreCase = true)) "Hermes" else name
}

private fun StoredDraftRecord.toSummaryInput(botLabel: String): DraftSummaryInput =
    DraftSummaryInput(
        id = id,
        gatewayId = gatewayId,
        profile = profile,
        botLabel = botLabel,
        projectId = projectId,
        projectLabel = projectLabel,
        text = text,
        attachmentCount = attachments.size.toUInt(),
        updatedAtSecs = updatedAtSecs.coerceAtLeast(0L).toULong(),
    )

/**
 * First-send pipeline for a local draft chat (Part 1, variant B):
 * 1. `createSession` with stored options (including `projectId` / `cwd` / `profile`) — skipped on
 *    retry if `createSession` already succeeded!
 * 2. Upload attachments (`attachImageBytes` / `attachFile`) using the created session id — skipped
 *    if already uploaded or no attachments.
 * 3. `submitPrompt` with text + uploaded attachments.
 * 4. Promote draft in place to live `ChatSession` (same screen, no navigation jump), move into
 *    `_sessions`, remove from local Drafts list, trigger single BotFace glance, and refresh recent.
 *
 * On failure at any step: text and attachments stay in the composer, `draftPhase` becomes `Failed`
 * retaining `sessionId` when create already succeeded.
 */
internal suspend fun ChatController.sendDraft(session: ChatSession) {
    val draftId = session.localDraftId ?: return
    val oldRef = session.ref
    if (_sessions.value[oldRef] !== session) return
    val gatewayId = oldRef.gatewayId
    val rawDraft = session.draft.value
    val text = rawDraft.trim()
    val entries = session.outgoing.items.toList()
    val hasAttachments = entries.isNotEmpty()
    if (!draftHasContent(text, entries.size.toUInt())) return
    if (!isConnected(gatewayId)) return

    val plan = draftRetryPlan(session.draftPhase.value, hasAttachments) ?: return
    val isRetry = session.draftPhase.value is DraftPhase.Failed
    session.setDraftPhase(
        draftTransition(
            session.draftPhase.value,
            if (isRetry) DraftEvent.RetryRequested(hasAttachments) else DraftEvent.SendRequested(hasAttachments),
        ),
    )
    session.setShareLandedNotice(false)
    session.publish()

    val profile = session.profile.ifBlank { "default" }
    var sessionId = plan.existingSessionId

    try {
        persistBeforeSend(session)
        if (_sessions.value[oldRef] !== session || session.localDraftId != draftId) return
        // Step 1: create_session (never repeated if sessionId already exists from an earlier attempt).
        if (plan.needsCreate) {
            val opts = session.newChatOptions
            val snapshot = client.createSession(
                gatewayId,
                profile,
                CreateSessionOptions(
                    model = opts.model,
                    provider = opts.provider,
                    reasoning = opts.reasoning,
                    fast = opts.fast,
                    cwd = session.createdCwd,
                    projectId = session.draftProjectId,
                    requestId = session.draftCreateRequestId,
                ),
            )
            if (_sessions.value[oldRef] !== session || session.localDraftId != draftId) return
            sessionId = snapshot.sessionId
            session.draftCreatedSessionId = snapshot.sessionId
            // Bind the real SessionRef in place immediately so attachment uploads & live events
            // target the real session while keeping localDraftId until submit succeeds.
            val newRef = SessionRef(gatewayId, snapshot.sessionId)
            session.state.ref = newRef
            session.state.load(snapshot, includesMessages = true)
            if (session.state.title.isNullOrBlank()) {
                session.state.title = draftDefaultTitle()
            }
            _sessions.update { (it - oldRef) + (newRef to session) }
            session.setDraftPhase(
                draftTransition(
                    session.draftPhase.value,
                    DraftEvent.SessionCreated(sessionId = snapshot.sessionId, hasAttachments = hasAttachments),
                ),
            )
            session.publish()
            // Persist the created session id to disk immediately before attach/submit so an app
            // kill or crash never creates a duplicate session on restart.
            persistBeforeSend(session)
            if (_sessions.value[newRef] !== session || session.localDraftId != draftId) return
        }

        val liveSessionId = sessionId ?: throw HermesException.Protocol("Session creation returned no id.")

        // If this draft was restored after a restart with an already-created session id, attach
        // to the session first so live events stream and `hasCurrentHistory` is satisfied.
        if (!plan.needsCreate && !hasCurrentHistory(session)) {
            val snapshot = client.resumeSession(gatewayId, liveSessionId, profile, true)
            session.state.load(snapshot, includesMessages = true)
            if (session.state.title.isNullOrBlank()) {
                session.state.title = draftDefaultTitle()
            }
            session.publish()
        }

        if (hasAttachments) {
            // Step 2 & 3: reuse battle-tested sendWithAttachments (upload lock, unconfirmed blocking,
            // detach on cancel, exact "\n\n" refText formatting, and prompt admission).
            sendWithAttachments(session, rawDraft)
            if (session.outgoing.items.isEmpty()) {
                // Upload + submit succeeded!
                if (session.draftPhase.value is DraftPhase.Uploading) {
                    session.setDraftPhase(draftTransition(session.draftPhase.value, DraftEvent.AttachmentsUploaded))
                }
                session.localDraftId = null
                session.setDraftPhase(draftTransition(session.draftPhase.value, DraftEvent.PromptSubmitted))
                session.markDraftPromoted()
                storedDrafts.remove(draftId)
                publishDraftRows()
                persistDrafts()
                session.publish()
                refreshRecent(gatewayId, invalidate = true)
            } else {
                // Upload or submit failed (or was cancelled): keep composer text/attachments and
                // retain liveSessionId so retry never calls createSession a second time.
                val allUploaded = session.outgoing.items.all { it.stage == ChatAttachmentChip.Stage.Uploaded }
                if (allUploaded && session.draftPhase.value is DraftPhase.Uploading) {
                    session.setDraftPhase(draftTransition(session.draftPhase.value, DraftEvent.AttachmentsUploaded))
                }
                val errMsg = session.outgoing.error
                    ?: session.outgoing.items.firstNotNullOfOrNull { it.error }
                    ?: _lastError.value
                    ?: "Couldn't start the chat"
                session.setDraftPhase(
                    draftTransition(session.draftPhase.value, DraftEvent.StepFailed(message = errMsg)),
                )
                session.publish()
                updateDraftRecord(session)
                persistDrafts()
            }
            return
        }

        // Step 3 (text-only draft): submit_prompt, keeping text in composer until admitted (variant B).
        val receipt = client.submitPrompt(gatewayId, liveSessionId, profile, text, emptyList())
        if (receipt.status !in listOf("started", "queued", "terminal") || receipt.admissionId.isBlank()) {
            throw HermesException.Protocol("The gateway did not confirm prompt admission.")
        }

        // Step 4: promote draft in place to live ChatSession (same screen, no navigation jump).
        val gateway = gateways().firstOrNull { it.id == gatewayId }
        session.state.appendUserMessage(
            text,
            gateway?.operatorName ?: "Operator",
            emptyList(),
        )
        session.awaitingTurn = receipt.status == "started" || receipt.status == "queued"
        session.editDraft("")
        session.localDraftId = null
        session.setDraftPhase(draftTransition(session.draftPhase.value, DraftEvent.PromptSubmitted))
        session.markDraftPromoted()
        storedDrafts.remove(draftId)
        publishDraftRows()
        persistDrafts()
        session.publish()
        refreshRecent(gatewayId, invalidate = true)
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        if (_sessions.value[session.ref] !== session || session.localDraftId != draftId) return
        for (entry in session.outgoing.items) {
            if (entry.stage == ChatAttachmentChip.Stage.Uploading) {
                entry.stage = ChatAttachmentChip.Stage.Ready
            }
        }
        session.outgoing.publish()
        session.setDraftPhase(
            draftTransition(
                session.draftPhase.value,
                DraftEvent.StepFailed(message = e.chatMessage()),
            ),
        )
        session.publish()
        updateDraftRecord(session)
        persistDrafts()
    }
}
