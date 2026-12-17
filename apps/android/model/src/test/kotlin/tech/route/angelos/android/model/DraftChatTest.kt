package tech.route.angelos.android.model

import tech.route.angelos.android.core.AttachmentResult
import tech.route.angelos.android.core.CreateSessionOptions
import tech.route.angelos.android.core.DraftPhase
import tech.route.angelos.android.core.DraftSendStep
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.PromptAttachment
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SubmitReceipt
import java.io.File
import java.util.concurrent.Executors
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class DraftChatTest {
    @get:Rule
    val temp = TemporaryFolder()

    private class DraftFakeGateway(delegate: HermesClientInterface) : HermesClientInterface by delegate {
        val callOrder = mutableListOf<String>()
        val createRequestIds = mutableListOf<String?>()
        var submittedFiles: List<PromptAttachment> = emptyList()
        var failCreate: Boolean = false
        var failAttach: Boolean = false
        var failSubmit: Boolean = false
        var createGate: CompletableDeferred<Unit>? = null
        private var createCount = 0

        override suspend fun connect(gatewayId: String) = Unit
        override fun disconnect(gatewayId: String) = Unit

        override suspend fun createSession(
            gatewayId: String,
            profile: String?,
            options: CreateSessionOptions,
        ): SessionSnapshot {
            callOrder += "create:${profile ?: "default"}:project=${options.projectId ?: "-"}"
            createRequestIds += options.requestId
            createGate?.await()
            if (failCreate) throw HermesException.Protocol("create failed")
            createCount++
            val sid = "sess-$createCount"
            return SessionSnapshot(
                sessionId = sid,
                storedSessionId = null,
                profile = profile ?: "default",
                revision = 1L,
                executionGeneration = 1L,
                running = false,
                messageCount = 0u,
                messages = emptyList(),
                pending = emptyList(),
                info = emptySessionInfo.copy(
                    model = options.model,
                    provider = options.provider,
                    reasoningEffort = options.reasoning,
                    fast = options.fast,
                    approvalMode = "manual",
                    yolo = false,
                ),
            )
        }

        override suspend fun resumeSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            includeMessages: Boolean,
        ): SessionSnapshot {
            callOrder += "resume:$sessionId"
            return SessionSnapshot(
                sessionId = sessionId,
                storedSessionId = null,
                profile = profile ?: "default",
                revision = 1L,
                executionGeneration = 1L,
                running = false,
                messageCount = 0u,
                messages = emptyList(),
                pending = emptyList(),
                info = emptySessionInfo.copy(
                    approvalMode = "manual",
                    yolo = false,
                ),
            )
        }

        override suspend fun attachImage(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            dataUrl: String,
            name: String,
        ): AttachmentResult {
            callOrder += "attach:$sessionId:$name"
            if (failAttach) throw HermesException.Protocol("upload failed")
            return AttachmentResult(
                attachments = listOf(PromptAttachment(path = "/tmp/$name", mime = "image/png")),
                name = name,
                message = null,
                refText = null,
            )
        }

        override suspend fun submitPrompt(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            text: String,
            attachments: List<PromptAttachment>,
        ): SubmitReceipt {
            callOrder += "submit:$sessionId:$text"
            submittedFiles = attachments
            if (failSubmit) throw HermesException.Protocol("submit failed")
            return SubmitReceipt(admissionId = "adm-1", status = "started", submissionId = "sub-1", executionGeneration = null)
        }
    }

    private fun withModel(
        store: ChatCacheStore = InMemoryChatCacheStore(),
        block: suspend (DraftFakeGateway, AppModel) -> Unit,
    ) {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher ->
            runBlocking(dispatcher) {
                val regDir = temp.newFolder("reg-${System.nanoTime()}")
                val manager = MultiGatewayManager(regDir.absolutePath)
                manager.addGateway(remoteGateway("g1", "ws://127.0.0.1:1/api/ws"))
                val core = HermesClient(manager)
                val gateway = DraftFakeGateway(core)
                val model = AppModel(
                    manager = manager,
                    client = gateway,
                    mainDispatcher = dispatcher,
                    ioDispatcher = dispatcher,
                    chatCacheStore = store,
                )
                try {
                    withTimeout(10_000) {
                        model.connect("g1")
                        repeat(400) {
                            if (model.stateFor("g1") == ConnectionState.Connected) return@repeat
                            delay(5)
                        }
                        block(gateway, model)
                    }
                } finally {
                    model.close()
                    core.close()
                    manager.close()
                }
            }
        }
    }

    @Test
    fun plusOpensDraftWithoutCreateAndFirstSendOrdersCreateAttachSubmit() = withModel { gateway, model ->
        model.chat.openDraft(
            gatewayId = "g1",
            profile = "marketing",
            projectId = "proj-1",
            projectLabel = "Nimbus",
            cwd = "/srv/nimbus",
            select = true,
        ).join()

        val draft = requireNotNull(model.chat.selected.value)
        assertTrue(draft.isLocalDraft)
        assertTrue("Opening a draft must not call createSession", gateway.callOrder.isEmpty())

        val img = File(temp.newFolder("att"), "shot.png").apply { writeBytes(byteArrayOf(1, 2, 3, 4)) }
        model.chat.stageAttachment(requireNotNull(model.chat.beginAttachmentPick(draft))) {
            LocalChatAttachment("shot.png", "image/png", img)
        }.join()
        model.chat.editDraft(draft, "Launch post").join()
        assertTrue("Typing and attaching must not call createSession", gateway.callOrder.isEmpty())

        model.chat.send(draft).join()

        assertEquals(
            listOf(
                "create:marketing:project=proj-1",
                "attach:sess-1:shot.png",
                "submit:sess-1:Launch post",
            ),
            gateway.callOrder,
        )
        assertSame("Draft promotes in place with no navigation jump", draft, model.chat.selected.value)
        assertFalse(draft.isLocalDraft)
        assertEquals(SessionRef("g1", "sess-1"), draft.ref)
        assertEquals(DraftPhase.Live("sess-1"), draft.draftPhase.value)
        assertEquals("", draft.draft.value)
        assertTrue(draft.attachmentDraft.value.items.isEmpty())
    }

    @Test
    fun failureKeepsTextAndRetryAfterCreateDoesNotCreateTwice() = withModel { gateway, model ->
        model.chat.openDraft(gatewayId = "g1", profile = "default", select = true).join()
        val draft = requireNotNull(model.chat.selected.value)
        model.chat.editDraft(draft, "Do not lose me").join()

        // Fail at submit after create succeeded.
        gateway.failSubmit = true
        model.chat.send(draft).join()

        assertEquals("Do not lose me", draft.draft.value)
        val failed = draft.draftPhase.value
        assertTrue(failed is DraftPhase.Failed)
        failed as DraftPhase.Failed
        assertEquals(DraftSendStep.SUBMIT, failed.step)
        assertEquals("sess-1", failed.sessionId)
        assertEquals(listOf("create:default:project=-", "submit:sess-1:Do not lose me"), gateway.callOrder)

        // Retry after fixing submit: must NOT call createSession a second time.
        gateway.failSubmit = false
        model.chat.send(draft).join()

        assertEquals(
            listOf(
                "create:default:project=-",
                "submit:sess-1:Do not lose me",
                "submit:sess-1:Do not lose me",
            ),
            gateway.callOrder,
        )
        assertFalse(draft.isLocalDraft)
        assertEquals(DraftPhase.Live("sess-1"), draft.draftPhase.value)
        assertEquals("", draft.draft.value)
    }

    @Test
    fun emptyDraftVanishesOnLeaveWhileDraftWithTextIsListedAndDiscardable() = withModel { _, model ->
        model.chat.openDraft(gatewayId = "g1", profile = "default", select = true).join()
        model.chat.showRecent().join()
        assertTrue("Empty draft must vanish on leave", model.chat.draftRows.value["g1"].orEmpty().isEmpty())

        model.chat.openDraft(
            gatewayId = "g1",
            profile = "ops",
            projectId = "p1",
            projectLabel = "Nimbus",
            select = true,
        ).join()
        val draft = requireNotNull(model.chat.selected.value)
        model.chat.editDraft(draft, "Check DNS records").join()
        model.chat.showRecent().join()

        val rows = model.chat.draftRows.value["g1"].orEmpty()
        assertEquals(1, rows.size)
        assertEquals("New chat · draft", rows[0].title)
        assertEquals("ops / Nimbus · on this device", rows[0].subtitle)
        assertEquals("Check DNS records", rows[0].preview)

        model.chat.discardDraft(rows[0].id).join()
        assertTrue(model.chat.draftRows.value["g1"].orEmpty().isEmpty())
    }

    @Test
    fun restartAfterCreateResumesWithoutSecondCreateAndSkipsReupload() {
        val sharedStore = InMemoryChatCacheStore()
        val img = File(temp.newFolder("att-restart"), "shot.png").apply { writeBytes(byteArrayOf(1, 2, 3, 4)) }

        // First app session: create succeeds, attach succeeds, submit fails.
        withModel(store = sharedStore) { gateway, model ->
            model.chat.openDraft(gatewayId = "g1", profile = "default", select = true).join()
            val draft = requireNotNull(model.chat.selected.value)
            model.chat.stageAttachment(requireNotNull(model.chat.beginAttachmentPick(draft))) {
                LocalChatAttachment("shot.png", "image/png", img)
            }.join()
            model.chat.editDraft(draft, "Survive restart").join()

            gateway.failSubmit = true
            model.chat.send(draft).join()
            assertEquals(
                listOf("create:default:project=-", "attach:sess-1:shot.png", "submit:sess-1:Survive restart"),
                gateway.callOrder,
            )
            assertNotNull(gateway.createRequestIds.firstOrNull())
        }

        assertEquals(setOf(img), sharedStore.draftAttachmentFiles())
        assertTrue(img.isFile)

        // Second app session (simulates cold restart): reopen draft and send again.
        // Must NOT call createSession or attachImage a second time!
        withModel(store = sharedStore) { gateway, model ->
            val rows = model.chat.draftRows.value["g1"].orEmpty()
            assertEquals(1, rows.size)
            model.chat.reopenDraft(rows[0].id).join()
            val reopened = requireNotNull(model.chat.selected.value)
            assertEquals(SessionRef("g1", "sess-1"), reopened.ref)
            assertTrue(reopened.draftPhase.value is DraftPhase.Failed)
            assertEquals(false, reopened.outgoing.items.single().stagedAsMessaging)

            model.chat.send(reopened).join()
            assertEquals(
                listOf("resume:sess-1", "submit:sess-1:Survive restart"),
                gateway.callOrder,
            )
            assertEquals(listOf("/tmp/shot.png"), gateway.submittedFiles.map { it.path })
            assertFalse(reopened.isLocalDraft)
            assertEquals(DraftPhase.Live("sess-1"), reopened.draftPhase.value)
        }
    }

    @Test
    fun restoredPdfReusesUploadedReference() {
        val store = InMemoryChatCacheStore()
        val pdf = temp.newFile("report.pdf").apply { writeText("pdf") }
        val record = StoredDraftRecord(
            id = "pdf", gatewayId = "g1", profile = "default", projectId = null, projectLabel = null,
            cwd = null, model = null, provider = null, reasoning = null, fast = null, text = "Read",
            attachments = listOf(StoredDraftAttachment(
                pdf.path, pdf.name, "application/pdf", pdf.length(),
                listOf(StoredUploadedPart(pdf.name, "@file:report", emptyList())),
            )),
            updatedAtSecs = System.currentTimeMillis() / 1000,
            createdSessionId = "created", failedStep = DraftSendStep.SUBMIT,
        )
        store.write("local-drafts-v1", DraftRecordCodec.encode(listOf(record)))
        withModel(store) { gateway, model ->
            model.chat.reopenDraft("pdf").join()
            val draft = requireNotNull(model.chat.selected.value)
            model.chat.send(draft).join()
            assertEquals(listOf("resume:created", "submit:created:@file:report\n\nRead"), gateway.callOrder)
        }
    }

    @Test
    fun failedSessionIdWriteBlocksSubmitUntilRetryAndPromotionDeletesRecord() {
        val backing = InMemoryChatCacheStore()
        var rejectCreated = true
        val store = object : ChatCacheStore by backing {
            override fun write(slot: String, value: ByteArray): Boolean {
                if (slot == "local-drafts-v1" && rejectCreated &&
                    DraftRecordCodec.decode(value).any { it.createdSessionId != null }
                ) return false
                return backing.write(slot, value)
            }
        }
        withModel(store) { gateway, model ->
            model.chat.openDraft(gatewayId = "g1", select = true).join()
            val draft = requireNotNull(model.chat.selected.value)
            model.chat.editDraft(draft, "Keep").join()
            model.chat.send(draft).join()
            assertEquals(listOf("create:default:project=-"), gateway.callOrder)
            assertEquals("Keep", draft.draft.value)
            assertEquals("sess-1", (draft.draftPhase.value as DraftPhase.Failed).sessionId)
            rejectCreated = false
            model.chat.send(draft).join()
            assertEquals(listOf("create:default:project=-", "submit:sess-1:Keep"), gateway.callOrder)
            assertTrue(store.read("local-drafts-v1") == null)
        }
    }

    @Test
    fun queuedEditsCannotResurrectADiscardedDraft() {
        val store = InMemoryChatCacheStore()
        withModel(store) { _, model ->
            model.chat.openDraft(gatewayId = "g1", select = true).join()
            val draft = requireNotNull(model.chat.selected.value)
            val lock = model.chat.draftWriteLock
            lock.lock()
            try {
                model.chat.editDraft(draft, "first").join()
                model.chat.editDraft(draft, "second").join()
                model.chat.discardDraft(requireNotNull(draft.localDraftId)).join()
                kotlinx.coroutines.yield()
                assertTrue(store.read("local-drafts-v1") == null)
            } finally {
                lock.unlock()
            }
            lock.lock()
            lock.unlock()
            assertTrue(store.read("local-drafts-v1") == null)
        }
    }

    @Test
    fun doubleSendWhileInFlightCreatesOnlyOneSession() = withModel { gateway, model ->
        model.chat.openDraft(gatewayId = "g1", profile = "default", select = true).join()
        val draft = requireNotNull(model.chat.selected.value)
        model.chat.editDraft(draft, "Double tap").join()

        val gate = CompletableDeferred<Unit>()
        gateway.createGate = gate

        val first = model.chat.send(draft)
        val second = model.chat.send(draft)
        gate.complete(Unit)
        first.join()
        second.join()

        assertEquals(
            listOf("create:default:project=-", "submit:sess-1:Double tap"),
            gateway.callOrder,
        )
    }

    @Test
    fun removingGatewayPurgesItsPersistedDraftsAndAttachmentFiles() = withModel { _, model ->
        val img = File(temp.newFolder("att-rm"), "pic.png").apply { writeBytes(byteArrayOf(7, 8, 9)) }
        model.chat.openDraft(gatewayId = "g1", profile = "default", select = true).join()
        val draft = requireNotNull(model.chat.selected.value)
        model.chat.stageAttachment(requireNotNull(model.chat.beginAttachmentPick(draft))) {
            LocalChatAttachment("pic.png", "image/png", img)
        }.join()
        model.chat.editDraft(draft, "Going away").join()
        model.chat.showRecent().join()
        assertEquals(1, model.chat.draftRows.value["g1"].orEmpty().size)

        model.chat.removeGateway("g1")
        assertTrue(model.chat.draftRows.value["g1"].orEmpty().isEmpty())
        assertFalse("Draft attachment file must be deleted on gateway removal", img.exists())
    }

    @Test
    fun largeDraftOver64KbRoundTripsThroughCodec() {
        val bigText = "A".repeat(100_000) + "🚀"
        val rec = StoredDraftRecord(
            id = "d-big",
            gatewayId = "g1",
            profile = "default",
            projectId = "p1",
            projectLabel = "Nimbus",
            cwd = "/srv/nimbus",
            model = "gpt-5",
            provider = "openai",
            reasoning = "high",
            fast = true,
            text = bigText,
            attachments = emptyList(),
            updatedAtSecs = 1_700_000_000L,
            createRequestId = "req-big-1",
            createdSessionId = "sess-big",
            failedStep = DraftSendStep.SUBMIT,
        )
        val encoded = DraftRecordCodec.encode(listOf(rec))
        val decoded = DraftRecordCodec.decode(encoded)
        assertEquals(1, decoded.size)
        assertEquals(bigText, decoded[0].text)
        assertEquals("req-big-1", decoded[0].createRequestId)
        assertEquals("sess-big", decoded[0].createdSessionId)
        assertEquals(DraftSendStep.SUBMIT, decoded[0].failedStep)
    }

    @Test
    fun offlineDraftAllowsAttachmentPickAndPersistsDraft() = withModel { _, model ->
        model.disconnect("g1")
        model.chat.openDraft(gatewayId = "g1", profile = "default", select = true).join()
        val draft = requireNotNull(model.chat.selected.value)
        val img = File(temp.newFolder("att-off"), "offline.png").apply { writeBytes(byteArrayOf(4, 5, 6)) }

        val pick = model.chat.beginAttachmentPick(draft)
        assertNotNull("Offline draft must allow staging attachments locally", pick)
        model.chat.stageAttachment(requireNotNull(pick)) {
            LocalChatAttachment("offline.png", "image/png", img)
        }.join()

        val rows = model.chat.draftRows.value["g1"].orEmpty()
        assertEquals(1, rows.size)
        assertEquals("1 attachment", rows[0].preview)
    }
}
