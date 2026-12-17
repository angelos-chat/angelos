package tech.route.angelos.android.ui

import android.provider.Settings
import androidx.compose.foundation.layout.Column
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onChildren
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.PromptAttachment
import tech.route.angelos.android.core.SessionEditOutcome
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.SubmitReceipt
import tech.route.angelos.android.core.TranscriptMessage
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ChatCache
import tech.route.angelos.android.model.ChatCacheCodec
import tech.route.angelos.android.model.ChatCacheIndex
import tech.route.angelos.android.model.ChatCacheLimits
import tech.route.angelos.android.model.ChatCacheStore
import tech.route.angelos.android.model.ChatMessage
import tech.route.angelos.android.model.ChatRestoreData
import tech.route.angelos.android.model.ConnectionState
import tech.route.angelos.android.model.NoChatCacheStore
import tech.route.angelos.android.model.SettingsPage
import tech.route.angelos.android.model.SidebarTrace
import tech.route.angelos.android.model.TimelineEntry
import tech.route.angelos.android.model.chatCacheScope
import tech.route.angelos.android.platform.CacheKeys
import tech.route.angelos.android.platform.EncryptedChatCacheStore
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import kotlinx.coroutines.CompletableDeferred
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Loading placeholders and the encrypted chat cache, on screen. */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class ChatCacheUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    private val cachedRows = listOf(row("a", "Plan", 300u), row("b", "Notes", 200u), row("c", "Old idea", 100u))
    private val cachedChat = listOf(
        ChatMessage(ChatMessage.Role.User, "Plan the release", date = 1.0, rowId = 1, id = "m1"),
        ChatMessage(ChatMessage.Role.Assistant, "Here it is", date = 2.0, rowId = 2, id = "m2"),
    )

    @Test
    fun withNothingCachedTheListShowsASkeletonThatReadsAsOneLoadingNodeUntilTheRowsArrive() = withApp(
        cache = false, configure = { sidebarGate = CompletableDeferred() },
    ) { gateway, _, _ ->
        waitForTag("chat-list-skeleton")
        val skeleton = compose.onNodeWithTag("chat-list-skeleton").assertIsDisplayed()
        skeleton.assert(hasContentDescription("Loading chats"))
        skeleton.assert(SemanticsMatcher.expectValue(SemanticsProperties.ProgressBarRangeInfo, ProgressBarRangeInfo.Indeterminate))
        skeleton.assert(SemanticsMatcher.keyNotDefined(SemanticsActions.OnClick))
        skeleton.assert(SemanticsMatcher.keyNotDefined(SemanticsActions.RequestFocus))
        skeleton.assert(SemanticsMatcher.keyNotDefined(SemanticsProperties.Focused))
        // Nothing inside it is a node of its own: no text to read, nothing to tap.
        skeleton.onChildren().assertCountEquals(0)

        gateway.sidebarGate!!.complete(Unit)
        waitForText("Plan")
        compose.onNodeWithTag("chat-list-skeleton").assertDoesNotExist()
    }

    @Test
    fun cachedRowsShowInsteadOfTheSkeletonAndTheLiveListReconcilesInPlace() = withApp(
        configure = {
            sidebarGate = CompletableDeferred()
            rows = listOf(row("d", "Fresh", 400u), row("a", "Plan v2", 300u), row("b", "Notes", 200u))
        },
        seed = { store, gateway -> seed(store, gateway) },
    ) { gateway, _, store ->
        waitForText("Old idea")
        compose.onNodeWithText("Plan").assertIsDisplayed()
        compose.onNodeWithTag("chat-list-skeleton").assertDoesNotExist()
        // The live read is in flight: a thin bar, not a placeholder over the rows.
        compose.waitUntil(timeoutMillis = 5_000) {
            compose.onAllNodesWithContentDescription("Updating…").fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNodeWithTag("chat-list-skeleton").assertDoesNotExist()

        gateway.sidebarGate!!.complete(Unit)
        waitForText("Fresh")
        compose.onNodeWithText("Plan v2").assertIsDisplayed()
        compose.onAllNodesWithText("Old idea").assertCountEquals(0)
        compose.onAllNodesWithText("Plan").assertCountEquals(0)
        compose.onAllNodesWithText("Notes").assertCountEquals(1)
        compose.onNodeWithTag("chat-list-skeleton").assertDoesNotExist()
        compose.waitUntil(timeoutMillis = 5_000) {
            compose.onAllNodesWithContentDescription("Updating…").fetchSemanticsNodes().isEmpty()
        }
        // The live list is what the device keeps now, sealed.
        val owner = chatCacheScope(gatewayConfig)
        waitForModel {
            store.read(ChatCache.listSlot("g1"))?.let { ChatCacheCodec.decodeList(owner, it) }
                ?.single()?.sessions?.map { it.sessionId } == listOf("d", "a", "b")
        }
    }

    @Test
    fun aCachedChatShowsBeforeItsHistoryWithTheComposerWaitingForTheLiveSession() = withApp(
        configure = {
            resumeGate = CompletableDeferred()
            history = history + TranscriptMessage("assistant", "And one more thing", null, null, null, null, 3.0, 3, null)
        },
        seed = { store, gateway -> seed(store, gateway, chat = cachedChat) },
    ) { gateway, _, _ ->
        waitForText("Plan")
        compose.onNodeWithText("Plan").performClick()
        waitForText("Here it is")
        compose.onNodeWithText("Plan the release").assertIsDisplayed()
        compose.onNodeWithTag("thread-skeleton").assertDoesNotExist()
        compose.onNodeWithTag("chat-updating").assertExists()
        compose.onNodeWithTag("chat-composer").performTextInput("Ship it")
        // §3o.C: the loading mark stands in Send's place until the live history is in.
        compose.onNodeWithContentDescription("Loading new messages").assertIsDisplayed()
        compose.onNodeWithContentDescription("Send").assertDoesNotExist()

        gateway.resumeGate!!.complete(Unit)
        waitForText("And one more thing")
        compose.onNodeWithTag("chat-updating").assertDoesNotExist()
        compose.onAllNodesWithText("Here it is").assertCountEquals(1)
        compose.onNodeWithContentDescription("Send").assertIsEnabled().performClick()
        waitForModel { gateway.sent.get() != null }
        assertEquals("Ship it", gateway.sent.get())
    }

    /** §3o.B: the copy says it is loading new messages, and a failed read keeps it, with Retry. */
    @Test
    fun aCachedChatSaysItIsLoadingNewMessagesAndAFailedReadKeepsItWithRetry() = withApp(
        configure = {
            resumeGate = CompletableDeferred()
            resumeFailure = HermesException.Rpc(500L, "boom")
            history = history + TranscriptMessage("assistant", "And one more thing", null, null, null, null, 3.0, 3, null)
        },
        seed = { store, gateway -> seed(store, gateway, chat = cachedChat) },
    ) { gateway, _, _ ->
        waitForText("Plan")
        compose.onNodeWithText("Plan").performClick()
        waitForText("Here it is")
        compose.onNodeWithText("Loading new messages… You can send once they’re in.").assertIsDisplayed()

        gateway.resumeGate!!.complete(Unit)
        waitForTag("chat-load-new-failed")
        compose.onNodeWithText("Couldn’t load new messages.").assertIsDisplayed()
        compose.onNodeWithText("Could not open the session. Gateway error 500: boom").assertIsDisplayed()
        compose.onNodeWithText("Plan the release").assertIsDisplayed()
        compose.onNodeWithTag("chat-loading-new").assertDoesNotExist()
        compose.onNodeWithTag("chat-composer").performTextInput("Ship it")
        compose.onNodeWithContentDescription("Send").assertIsNotEnabled()

        gateway.resumeFailure = null
        compose.onNodeWithTag("chat-load-new-retry").performClick()
        waitForText("And one more thing")
        compose.onNodeWithTag("chat-load-new-failed").assertDoesNotExist()
        compose.onAllNodesWithText("Here it is").assertCountEquals(1)
        compose.onNodeWithContentDescription("Send").assertIsEnabled()
    }

    @Test
    fun anUncachedChatShowsTheThreadSkeletonAndKeepsItsComposer() = withApp(
        cache = false, configure = { resumeGate = CompletableDeferred() },
    ) { gateway, _, _ ->
        waitForText("Plan")
        compose.onNodeWithText("Plan").performClick()
        waitForTag("thread-skeleton")
        compose.onNodeWithTag("thread-skeleton").assert(hasContentDescription("Loading conversation"))
            .assert(SemanticsMatcher.keyNotDefined(SemanticsActions.OnClick))
        compose.onNodeWithTag("chat-composer").assertIsDisplayed().performTextInput("Draft while it loads")
        compose.onNodeWithText("Draft while it loads").assertIsDisplayed()

        gateway.resumeGate!!.complete(Unit)
        waitForText("Here it is")
        compose.onNodeWithTag("thread-skeleton").assertDoesNotExist()
    }

    @Test
    fun anUnreachableGatewayShowsTheCachedChatReadOnlyUnderTheConnectionBanner() = withApp(
        configure = { connectFailure = IllegalStateException("Connection refused") },
        seed = { store, gateway -> seed(store, gateway, chat = cachedChat) },
    ) { gateway, model, _ ->
        waitForText("Plan")
        waitForModel { model.stateFor("g1") is ConnectionState.Failed }
        compose.onNodeWithTag("chat-list-skeleton").assertDoesNotExist()
        compose.onNodeWithText("Failed: Connection refused").assertIsDisplayed()
        compose.onNodeWithTag("gateway-retry").assertIsDisplayed()
        compose.onNodeWithText("Plan").performClick()
        waitForText("Here it is")
        compose.onNodeWithText("Connection refused").assertIsDisplayed()
        compose.onNodeWithTag("thread-skeleton").assertDoesNotExist()
        compose.onNodeWithTag("chat-composer").performTextInput("Ship it")
        compose.onNodeWithContentDescription("Send").assertIsNotEnabled()
        assertNull(gateway.sent.get())
    }

    /**
     * A cold start puts back the chat that was on screen with its unsent text, through the screens a
     * tap would have used (the Chats destination, then Back to its list: no tabs), and what is typed
     * on it is kept sealed.
     */
    @Test
    fun aColdStartPutsTheOpenChatBackWithItsUnsentTextAndKeepsNewTextSealed() = withApp(
        seed = { store, gateway ->
            val key = ChatCacheIndex.Key("g1", "work", "a")
            seed(store, gateway, chat = cachedChat, restore = ChatRestoreData(key, mapOf(key to "half a thought")))
        },
    ) { _, model, store ->
        compose.runOnUiThread { model.onForeground() }
        waitForText("Here it is")
        compose.onNodeWithText("Plan the release").assertIsDisplayed()
        compose.onNodeWithTag("chat-composer").assertIsDisplayed().assert(hasText("half a thought"))

        compose.onNodeWithTag("chat-composer").performTextInput(" and more")
        val owner = chatCacheScope(gatewayConfig)
        // The field puts the typed words where its cursor is; what matters is that both are kept.
        fun saved() = store.read(ChatCache.RESTORE_SLOT)?.let { ChatCacheCodec.decodeRestore(it) { owner } }?.drafts?.values?.singleOrNull()
        waitForModel { saved()?.let { "and more" in it && "half a thought" in it } == true }
        val onDisk = File(directory.root, "chat-cache").listFiles().orEmpty().joinToString("\n") { String(it.readBytes(), Charsets.ISO_8859_1) }
        assertTrue("sealed on the device", onDisk.isNotEmpty() && "half a thought" !in onDisk && "and more" !in onDisk)

        // Back goes to the list, as after a tap; the text stays with the chat.
        val typed = checkNotNull(saved())
        compose.onNodeWithContentDescription("Back to sessions").performClick()
        waitForText("Notes")
        compose.onNodeWithTag("chat-composer").assertDoesNotExist()
        compose.onNodeWithText("Plan").performClick()
        waitForText("Here it is")
        compose.onNodeWithTag("chat-composer").assert(hasText(typed))
    }

    /**
     * The emulator's acceptance check: cache written, gateway down, cold start. The refused dial
     * lands while the cached list is still being grouped; the rows must still show and stay, the
     * gateway says why it is offline with Retry, and the chat opens read-only from its copy.
     */
    @Test
    fun aColdStartWithTheDialRefusedShowsTheCachedRowsTheErrorAndRetry() {
        val trace = HoldingTrace()
        withApp(
            configure = {
                connectGate = CompletableDeferred()
                connectFailure = IllegalStateException("Connection refused")
            },
            trace = trace,
            // The coordinator's failing order: the list is decrypted only after the screen is set.
            lateReadsMs = 300,
            seed = { store, gateway -> seed(store, gateway, chat = cachedChat) },
        ) { gateway, model, _ ->
            waitForModel { trace.projections.get() >= 1 }
            assertEquals("only the cached list was grouped", 1, trace.projections.get())
            gateway.connectGate!!.complete(Unit)
            waitForModel { model.stateFor("g1") is ConnectionState.Failed }
            trace.release.countDown()

            waitForText("Old idea")
            compose.onNodeWithText("Plan").assertIsDisplayed()
            compose.onNodeWithText("Notes").assertIsDisplayed()
            compose.onNodeWithTag("chat-list-skeleton").assertDoesNotExist()
            compose.onNodeWithText("Failed: Connection refused").assertIsDisplayed()
            compose.onNodeWithText("Showing the chats saved on this device.").assertIsDisplayed()
            compose.onNodeWithTag("gateway-retry").assertIsDisplayed().assert(hasText("Retry"))
            // A retry that fails again keeps the rows and the error.
            compose.onNodeWithTag("gateway-retry").performClick()
            waitForModel { gateway.connects.get() == 2 && model.stateFor("g1") is ConnectionState.Failed }
            compose.onNodeWithText("Old idea").assertIsDisplayed()
            compose.onNodeWithText("Failed: Connection refused").assertIsDisplayed()

            compose.onNodeWithText("Plan").performClick()
            waitForText("Here it is")
            compose.onNodeWithText("Plan the release").assertIsDisplayed()
            compose.onNodeWithText("Connection refused").assertIsDisplayed()
            compose.onNodeWithTag("thread-skeleton").assertDoesNotExist()
            compose.onNodeWithTag("chat-composer").performTextInput("Ship it")
            compose.onNodeWithContentDescription("Send").assertIsNotEnabled()
            assertNull(gateway.sent.get())

            // The gateway is back: Retry connects, and the live list takes over in place.
            compose.onNodeWithContentDescription("Back to sessions").performClick()
            gateway.connectFailure = null
            gateway.rows = listOf(row("a", "Plan", 300u), row("b", "Notes", 200u))
            compose.onNodeWithTag("gateway-retry").performClick()
            compose.waitUntil(timeoutMillis = 5_000) {
                compose.onAllNodesWithText("Old idea").fetchSemanticsNodes().isEmpty()
            }
            compose.onNodeWithTag("gateway-offline").assertDoesNotExist()
            compose.onNodeWithText("Plan").assertIsDisplayed()
        }
    }

    @Test
    fun withAnimationsOffThePlaceholdersStandStill() {
        val resolver = compose.activity.contentResolver
        for ((scale, animated) in listOf(0f to false, 1f to true)) {
            Settings.Global.putFloat(resolver, Settings.Global.ANIMATOR_DURATION_SCALE, scale)
            compose.runOnUiThread {
                compose.activity.setContentView(ComposeView(compose.activity).apply {
                    setContent {
                        AngelosTheme {
                            Column {
                                ChatListSkeleton(rows = 2)
                                ThreadSkeleton()
                                SectionSkeleton("Searching…")
                            }
                        }
                    }
                })
            }
            for (tag in listOf("chat-list-skeleton", "thread-skeleton", "section-skeleton")) {
                compose.onNodeWithTag(tag).assert(SemanticsMatcher.expectValue(SkeletonAnimated, animated))
            }
        }
        compose.onNodeWithTag("thread-skeleton").assert(hasContentDescription("Loading conversation"))
        compose.onNodeWithTag("section-skeleton").assert(hasContentDescription("Searching…"))
    }

    @Test
    fun clearCachedChatsInSettingsWipesTheDeviceCopiesAndSaysHowMuchItFreed() = withApp(
        seed = { store, gateway -> seed(store, gateway, chat = cachedChat) },
    ) { _, _, store ->
        waitForText("Plan")
        assertTrue(store.sizeBytes() > 0)
        compose.onNode(hasText("Settings") and hasClickAction()).performClick()
        compose.onNodeWithTag(settingsRowTag(SettingsPage.Storage)).performScrollTo().performClick()
        waitForTag("cached-chats-size")
        compose.onNodeWithTag("cached-chats-size").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("clear-cached-chats").performScrollTo().assertIsDisplayed()
            .assert(hasText("Clear cached chats")).performClick()
        waitForTag("cached-chats-cleared")
        compose.onNodeWithTag("cached-chats-cleared").assert(hasText("Cleared", substring = true))
        // Only a chat opened and loaded again would write its timeline back.
        assertNull(store.read(ChatCache.chatSlot("g1", "work", "a")))
    }

    // MARK: - Harness

    private val gatewayConfig = GatewayConfig(
        id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
        operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
        sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
        runsOnThisMac = false,
    )

    private fun withApp(
        cache: Boolean = true,
        configure: CacheGateway.() -> Unit = {},
        trace: SidebarTrace = SidebarTrace.None,
        lateReadsMs: Long = 0,
        seed: (ChatCacheStore, GatewayConfig) -> Unit = { _, _ -> },
        block: (CacheGateway, AppModel, ChatCacheStore) -> Unit,
    ) {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(gatewayConfig)
            HermesClient(manager).use { core ->
                val store = EncryptedChatCacheStore(File(directory.root, "chat-cache"), SoftwareKeys())
                if (cache) seed(store, manager.listGateways().single())
                val gateway = CacheGateway(core).apply(configure)
                val model = AppModel(
                    manager, gateway, hostResolver = { emptyArray() }, sidebarTrace = trace,
                    chatCacheStore = when {
                        !cache -> NoChatCacheStore
                        lateReadsMs > 0 -> LateReads(store, lateReadsMs)
                        else -> store
                    },
                    chatCacheLimits = ChatCacheLimits(writeDelayMs = 0),
                )
                try {
                    compose.runOnUiThread {
                        compose.activity.setContentView(ComposeView(compose.activity).apply {
                            setContent { AngelosTheme { AngelosApp(model) } }
                        })
                    }
                    block(gateway, model, store)
                } finally {
                    gateway.release()
                    (trace as? HoldingTrace)?.release?.countDown()
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    /** What an earlier run left on the device: the list, and [chat] as session "a". */
    private fun seed(
        store: ChatCacheStore,
        gateway: GatewayConfig,
        chat: List<TimelineEntry>? = null,
        restore: ChatRestoreData? = null,
    ) {
        val owner = chatCacheScope(gateway)
        val list = ChatCacheCodec.encodeList(owner, listOf(group(cachedRows)), 0)
        val chats = buildList {
            if (chat != null) {
                val bytes = ChatCacheCodec.encodeTranscript(owner, "work", "a", "Plan", chat, 0, 1_000_000)!!
                assertTrue(store.write(ChatCache.chatSlot("g1", "work", "a"), bytes))
                add(ChatCacheIndex.Entry(ChatCacheIndex.Key("g1", "work", "a"), 0, bytes.size.toLong()))
            }
        }
        val saved = restore?.let { ChatCacheCodec.encodeRestore(it, { id -> owner.takeIf { id == "g1" } }, 0, 1_000_000) }
        saved?.let { assertTrue(store.write(ChatCache.RESTORE_SLOT, it)) }
        val index = ChatCacheIndex(mapOf("g1" to list.size.toLong()), chats, restore = saved?.size?.toLong() ?: 0)
        assertTrue(store.write(ChatCache.INDEX_SLOT, ChatCacheCodec.encodeIndex(index)))
        assertTrue(store.write(ChatCache.listSlot("g1"), list))
    }

    private fun waitForText(text: String) = compose.waitUntil(timeoutMillis = 5_000) {
        compose.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty()
    }

    private fun waitForTag(tag: String) = compose.waitUntil(timeoutMillis = 5_000) {
        compose.onAllNodesWithTag(tag).fetchSemanticsNodes().isNotEmpty()
    }

    /** [ComposeTestRule.waitForModel] on this test's rule. */
    private fun waitForModel(condition: () -> Boolean) = compose.waitForModel(condition = condition)

    private fun row(id: String, title: String, updated: ULong) =
        SessionSummary(id, "work", title, updated, 100u, 2u, false, null, null, "gui")

    private fun group(rows: List<SessionSummary>) =
        ProfileSessions(ProfileSummary("work", null, true, null, null), rows, null)

    /**
     * Reads that land late, as on a busy device: the decrypted list then reaches the model thread
     * after the screen is set, the interleaving a waiting test must still follow.
     */
    private class LateReads(private val inner: ChatCacheStore, private val delayMs: Long) : ChatCacheStore by inner {
        override fun read(slot: String): ByteArray? {
            Thread.sleep(delayMs)
            return inner.read(slot)
        }
    }

    /** A software AES key: what AndroidKeyStore holds on a device. */
    private class SoftwareKeys : CacheKeys {
        private var key: SecretKey? = null
        override fun existing(): SecretKey? = key
        override fun getOrCreate(): SecretKey =
            key ?: KeyGenerator.getInstance("AES").apply { init(256) }.generateKey().also { key = it }
        override fun delete() {
            key = null
        }
    }

    /** Holds the first grouping on its own thread until [release]. */
    /**
     * Holds the first grouping on its own thread until [release], however long the run takes: a
     * hold that timed out by itself would let the grouping finish before the refused dial and
     * quietly test another order. `withApp` releases it whatever happens.
     */
    private class HoldingTrace : SidebarTrace {
        val projections = AtomicInteger()
        val release = CountDownLatch(1)

        override fun <T> project(block: () -> T): T {
            if (projections.incrementAndGet() == 1) release.await()
            return block()
        }
    }

    private inner class CacheGateway(core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        val sent = AtomicReference<String>()
        val connects = AtomicInteger()
        @Volatile var connectGate: CompletableDeferred<Unit>? = null
        @Volatile var sidebarGate: CompletableDeferred<Unit>? = null
        @Volatile var resumeGate: CompletableDeferred<Unit>? = null
        @Volatile var connectFailure: Exception? = null
        @Volatile var resumeFailure: Exception? = null
        @Volatile var rows: List<SessionSummary> = cachedRows
        var history = listOf(
            TranscriptMessage("user", "Plan the release", null, null, null, null, 1.0, 1, null),
            TranscriptMessage("assistant", "Here it is", null, null, null, null, 2.0, 2, null),
        )

        fun release() {
            connectGate?.complete(Unit)
            sidebarGate?.complete(Unit)
            resumeGate?.complete(Unit)
        }

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override fun hasRestAccess(gatewayId: String): Boolean = true

        override suspend fun connect(gatewayId: String) {
            connects.incrementAndGet()
            connectGate?.await()
            connectFailure?.let { throw it }
        }

        override suspend fun closeSession(gatewayId: String, sessionId: String) = Unit

        override suspend fun listProfiles(gatewayId: String): List<ProfileSummary> = listOf(group(rows).profile)

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> {
            sidebarGate?.await()
            return listOf(group(rows))
        }

        override suspend fun resumeSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            includeMessages: Boolean,
        ): SessionSnapshot {
            resumeGate?.await()
            resumeFailure?.let { throw it }
            return SessionSnapshot(
                sessionId, sessionId, "work", false, 1, 1, history.size.toUInt(), history, emptyList(),
                SessionInfoUpdate(null, null, null, null, null, null, null, false, "Plan", null, null, null),
            )
        }

        override suspend fun submitPrompt(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            text: String,
            attachments: List<PromptAttachment>,
        ): SubmitReceipt {
            sent.set(text)
            return SubmitReceipt("admission", "queued", "submission", 1)
        }

        override suspend fun setSessionUnread(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            unread: Boolean,
        ): SessionEditOutcome = SessionEditOutcome(sessionId, 1, null, null, emptyList(), false)
    }
}
