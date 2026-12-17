package tech.route.angelos.android.ui

import android.os.Bundle
import android.text.InputType
import android.util.SparseArray
import android.view.View
import android.view.ViewGroup
import android.view.inputmethod.EditorInfo
import androidx.activity.ComponentDialog
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.State
import androidx.compose.runtime.saveable.LocalSaveableStateRegistry
import androidx.compose.runtime.saveable.SaveableStateRegistry
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.unit.Density
import androidx.lifecycle.Lifecycle
import androidx.test.platform.app.InstrumentationRegistry
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.core.CreateSessionOptions
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SecretPrompt
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SudoPrompt
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ChatCacheLimits
import tech.route.angelos.android.model.ChatCacheStore
import tech.route.angelos.android.model.InMemoryChatCacheStore
import tech.route.angelos.android.model.NoChatCacheStore
import tech.route.angelos.android.platform.SecureWindows
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.CompletableDeferred
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowDialog
import org.robolectric.shadows.ShadowLog

/**
 * The sudo / secret sheet (macOS `SecureInputSheet` and `SecureInputPresenter`) and its secret
 * hygiene (ANDROID-PLAN §1.2): masked, `FLAG_SECURE`, no keyboard learning, and the value never in
 * saved state, the draft, the chat cache or a log.
 */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class SecureInputSheetTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    private val secret = "hunter2-Correct-Horse"

    @Test
    fun aSudoPromptPresentsSecureAndSendsTheTypedPasswordOnce() = withApp { gateway, model, _ ->
        gateway.emit(SessionEvent.SudoRequested(SudoPrompt("r1", "apt update", false)))
        waitForSheet()
        compose.onNodeWithText("Administrator password").assertIsDisplayed()
        assertTrue(compose.onAllNodesWithText("apt update", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty())
        compose.onNodeWithTag("secure-input-field").assert(SemanticsMatcher.keyIsDefined(SemanticsProperties.Password))
        assertTrue("the window behind the sheet holds FLAG_SECURE", activitySecure())
        assertTrue("the sheet's own window holds FLAG_SECURE", SecureWindows.isSecure(sheetDialog().window!!))
        // The thread keeps a card for it (README §2 Sudo password and secrets); the entry itself is the sheet.
        assertTrue(compose.onAllNodesWithTag("secure-prompt-card").fetchSemanticsNodes().isNotEmpty())
        assertTrue(compose.onAllNodesWithText("Sudo password required").fetchSemanticsNodes().isNotEmpty())

        val gate = CompletableDeferred<Unit>()
        gateway.gate = gate
        compose.onNodeWithTag("secure-input-field").performTextInput(secret)
        compose.onNodeWithTag("secure-input-send").performClick()
        compose.waitForModel { gateway.answers.isNotEmpty() }
        compose.onNodeWithText("Sending…").assertIsDisplayed()
        compose.onNodeWithTag("secure-input-send").assertIsNotEnabled()
        compose.onNodeWithTag("secure-input-cancel").assertIsNotEnabled()
        assertEquals("the field is cleared as it sends", "", fieldText())
        // Neither a second tap nor a second call answers again.
        compose.onNodeWithTag("secure-input-send").performClick()
        compose.runOnIdle { model.chat.launchRespondSecureInput(requireNotNull(model.chat.presentedSecureInput), "again") }
        gate.complete(Unit)
        waitForNoSheet()
        assertEquals(listOf("sudo r1 $secret"), gateway.answers)
        assertFalse("FLAG_SECURE goes with the sheet", activitySecure())
    }

    @Test
    fun cancelAnswersEmptyAndASecretNeedsAValueToSend() = withApp { gateway, _, _ ->
        gateway.emit(SessionEvent.SecretRequested(SecretPrompt("r2", "OPENAI_API_KEY", "Paste your OpenAI key", false)))
        waitForSheet()
        compose.onNodeWithText("Secret required").assertIsDisplayed()
        compose.onNodeWithText("Paste your OpenAI key").assertIsDisplayed()
        assertTrue(compose.onAllNodesWithText("OPENAI_API_KEY", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty())
        compose.onNodeWithTag("secure-input-send").assertIsNotEnabled()
        compose.onNodeWithTag("secure-input-field").performTextInput("sk-test")
        compose.onNodeWithTag("secure-input-send").assertIsEnabled()

        compose.onNodeWithTag("secure-input-cancel").performClick()
        compose.waitForModel { gateway.answers.isNotEmpty() }
        assertEquals("Cancel answers an empty value, as desktop and macOS do", listOf("secret r2 "), gateway.answers)
        waitForNoSheet()
        assertFalse(activitySecure())
    }

    @Test
    fun aFailedAnswerSaysWhyAndTheSheetStaysToTryAgain() = withApp { gateway, _, _ ->
        gateway.emit(SessionEvent.SudoRequested(SudoPrompt("r6", "", false)))
        waitForSheet()
        compose.onNodeWithText("This agent did not provide the command. Cancel if you cannot verify it in the conversation.")
            .assertIsDisplayed()
        gateway.failure = tech.route.angelos.android.core.HermesException.Connection("socket closed")
        compose.onNodeWithTag("secure-input-field").performTextInput(secret)
        compose.onNodeWithTag("secure-input-send").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("secure-input-failed").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("secure-input-failed").assert(hasText("socket closed", substring = true))
        assertFalse("a failure never shows the value", compose.onAllNodesWithText(secret, substring = true).fetchSemanticsNodes().isNotEmpty())
        assertEquals("", fieldText())
        gateway.failure = null
        compose.onNodeWithTag("secure-input-field").performTextInput("second-try")
        compose.onNodeWithTag("secure-input-send").assertIsEnabled().performClick()
        waitForNoSheet()
        assertEquals(listOf("sudo r6 $secret", "sudo r6 second-try"), gateway.answers)
    }

    @Test
    fun aWithdrawnPromptClosesTheSheetAndReleasesFlagSecure() = withApp { gateway, _, _ ->
        gateway.emit(SessionEvent.SudoRequested(SudoPrompt("r3", "systemctl restart nginx", false)))
        waitForSheet()
        compose.onNodeWithTag("secure-input-field").performTextInput(secret)
        assertTrue(activitySecure())
        gateway.emit(SessionEvent.PromptSettled("r3"))
        waitForNoSheet()
        assertFalse(activitySecure())
        assertTrue(gateway.answers.isEmpty())
        assertTrue(compose.onAllNodesWithTag("pending-prompt-bar").fetchSemanticsNodes().isEmpty())
    }

    @Test
    fun backHidesThePromptBehindTheThreadsCardWhichBringsItBackEmpty() = withApp { gateway, _, _ ->
        gateway.emit(SessionEvent.SudoRequested(SudoPrompt("r4", "apt upgrade", false)))
        waitForSheet()
        compose.onNodeWithTag("secure-input-field").performTextInput(secret)
        compose.runOnUiThread { (sheetDialog() as ComponentDialog).onBackPressedDispatcher.onBackPressed() }
        waitForNoSheet()
        assertFalse("hidden, nothing secret is on screen", activitySecure())
        assertTrue("Back is no answer", gateway.answers.isEmpty())

        // No pending bar; the thread's own card brings the prompt back.
        compose.onNodeWithTag("secure-prompt-card").assertIsDisplayed()
        compose.onNodeWithTag("secure-prompt-enter").performClick()
        waitForSheet()
        assertEquals("what was typed went with the sheet", "", fieldText())
        assertTrue(activitySecure())
    }

    @Test
    fun leavingTheScreenForgetsWhatWasTypedAndKeepsRecentsBlank() = withApp { gateway, _, _ ->
        gateway.emit(SessionEvent.SudoRequested(SudoPrompt("r7", "apt update", false)))
        waitForSheet()
        compose.onNodeWithTag("secure-input-field").performTextInput(secret)
        compose.activityRule.scenario.moveToState(Lifecycle.State.CREATED)
        assertTrue("still FLAG_SECURE while in Recents", activitySecure())
        compose.activityRule.scenario.moveToState(Lifecycle.State.RESUMED)
        waitForSheet()
        assertEquals("what was typed did not outlive the stop", "", fieldText())
        assertTrue(gateway.answers.isEmpty())
    }

    @Test
    fun theKeyboardMayNotLearnOrCorrectWhatIsTyped() = withApp { gateway, _, _ ->
        gateway.emit(SessionEvent.SecretRequested(SecretPrompt("r8", "GITHUB_TOKEN", "", false)))
        waitForSheet()
        compose.focusWindowOf(compose.onNodeWithTag("secure-input-field"))
        compose.onNodeWithTag("secure-input-field").performClick()
        val info = EditorInfo()
        compose.waitForModel { textEditor(sheetDialog().window!!.decorView) != null }
        compose.runOnIdle { assertNotNull(textEditor(sheetDialog().window!!.decorView)!!.onCreateInputConnection(info)) }
        assertTrue("no personalized learning", info.imeOptions and EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING != 0)
        assertEquals(InputType.TYPE_TEXT_VARIATION_PASSWORD, info.inputType and InputType.TYPE_MASK_VARIATION)
        assertEquals("no autocorrect", 0, info.inputType and InputType.TYPE_TEXT_FLAG_AUTO_CORRECT)
    }

    @Test
    fun theTypedValueIsNeverInSavedStateTheDraftOrTheActivitysState() {
        val registry = SaveableStateRegistry(restoredValues = null) { true }
        withApp(registry = registry) { gateway, model, _ ->
            gateway.emit(SessionEvent.SudoRequested(SudoPrompt("r5", "apt update", false)))
            waitForSheet()
            compose.onNodeWithTag("secure-input-field").performTextInput(secret)
            val saved = compose.runOnIdle { registry.performSave() }
            assertTrue("the screen saves state, just not the value", saved.isNotEmpty())
            assertFalse("rememberSaveable holds no part of it", holds(saved, secret))
            assertFalse(model.chat.selected.value!!.draft.value.contains(secret))
            // All the activity would keep if the system stopped it now.
            val bundle = Bundle()
            compose.runOnUiThread { InstrumentationRegistry.getInstrumentation().callActivityOnSaveInstanceState(compose.activity, bundle) }
            assertFalse("the activity's saved state holds no part of it", holds(bundle, secret))
        }
    }

    @Test
    fun theSentValueNeverReachesTheChatCacheOrALog() {
        val store = InMemoryChatCacheStore()
        withApp(store = store) { gateway, model, _ ->
            ShadowLog.clear()
            gateway.emit(SessionEvent.SudoRequested(SudoPrompt("r9", "apt update", false)))
            waitForSheet()
            compose.onNodeWithTag("secure-input-field").performTextInput(secret)
            compose.onNodeWithTag("secure-input-send").performClick()
            waitForNoSheet()
            gateway.emit(SessionEvent.MessageComplete("Updated the packages.", "complete", null, null, null, null, null))
            // The settled chat is written to the device (no write delay here).
            compose.waitForModel { store.slots.keys.any { it.startsWith("chat") } }
            assertTrue(model.chat.selected.value!!.transcript.value.entries.isNotEmpty())
            assertTrue("no slot holds the value", store.slots.values.none { secret in String(it, Charsets.UTF_8) })
            assertTrue("no log line holds the value", ShadowLog.getLogs().none { secret in it.msg.orEmpty() })
            assertEquals(listOf("sudo r9 $secret"), gateway.answers)
        }
    }

    /**
     * Is the sheet oversized too? A sudo prompt carrying a very long command, on a short 320dp window
     * at double text: the sheet stays inside the window, and the field, Cancel and Send (the
     * answers) can all be reached, whatever the command's length.
     */
    @Test
    @Config(qualifiers = "w320dp-h568dp")
    fun aVeryLongCommandKeepsTheSheetInsideAShortNarrowWindowWithItsAnswersReachable() = withApp(fontScale = 2f) { gateway, _, _ ->
        val command = (1..80).joinToString("\n") { "apt-get install --yes package-$it " + "z".repeat(40) }
        gateway.emit(SessionEvent.SudoRequested(SudoPrompt("r10", command, false)))
        waitForSheet()
        val density = compose.density.density
        val sheet = compose.onNodeWithTag("secure-input-sheet").fetchSemanticsNode().boundsInRoot
        assertTrue(
            "the sheet $sheet lies inside the 320x568dp window",
            sheet.left >= -0.5f && sheet.right <= 320 * density + 0.5f && sheet.top >= -0.5f && sheet.bottom <= 568 * density + 0.5f,
        )
        val box = compose.onNodeWithTag("secure-input-command").fetchSemanticsNode().boundsInRoot
        assertTrue("the command ($box) is bounded to 160dp", box.height <= 160 * density + 0.5f)
        for (tag in listOf("secure-input-field", "secure-input-cancel", "secure-input-send")) {
            compose.onNodeWithTag(tag).performScrollTo().assertIsDisplayed()
        }
        // Still FLAG_SECURE, and still answers as before: the value goes once, to this request.
        assertTrue(SecureWindows.isSecure(sheetDialog().window!!))
        compose.onNodeWithTag("secure-input-field").performTextInput(secret)
        compose.onNodeWithTag("secure-input-send").performScrollTo().performClick()
        waitForNoSheet()
        assertEquals(listOf("sudo r10 $secret"), gateway.answers)
    }

    // MARK: - Harness

    private fun activitySecure(): Boolean = SecureWindows.isSecure(compose.activity.window)

    private fun sheetDialog() = requireNotNull(ShadowDialog.getLatestDialog()) { "no dialog is showing" }

    private fun waitForSheet() = compose.waitUntil(5_000) {
        compose.onAllNodesWithTag("secure-input-sheet").fetchSemanticsNodes().isNotEmpty()
    }

    private fun waitForNoSheet() = compose.waitUntil(5_000) {
        compose.onAllNodesWithTag("secure-input-sheet").fetchSemanticsNodes().isEmpty()
    }

    private fun fieldText(): String =
        compose.onNodeWithTag("secure-input-field").fetchSemanticsNode().config
            .getOrElseNullable(SemanticsProperties.EditableText) { null }?.text.orEmpty()

    /** The view the keyboard would talk to: the one with a text input session. */
    private fun textEditor(view: View): View? {
        if (view.onCheckIsTextEditor()) return view
        if (view is ViewGroup) {
            for (i in 0 until view.childCount) textEditor(view.getChildAt(i))?.let { return it }
        }
        return null
    }

    /** Whether [needle] is anywhere in [value]: bundles, saved maps and lists, states, text. */
    private fun holds(value: Any?, needle: String, depth: Int = 0): Boolean = when {
        value == null || depth > 40 -> false
        value is CharSequence -> needle in value.toString()
        value is CharArray -> needle in String(value)
        value is Bundle -> value.keySet().any { @Suppress("DEPRECATION") holds(value.get(it), needle, depth + 1) }
        value is SparseArray<*> -> (0 until value.size()).any { holds(value.valueAt(it), needle, depth + 1) }
        value is Map<*, *> -> value.entries.any { holds(it.key, needle, depth + 1) || holds(it.value, needle, depth + 1) }
        value is Iterable<*> -> value.any { holds(it, needle, depth + 1) }
        value is Array<*> -> value.any { holds(it, needle, depth + 1) }
        value is State<*> -> holds(value.value, needle, depth + 1)
        else -> needle in value.toString()
    }

    private fun withApp(
        store: ChatCacheStore = NoChatCacheStore,
        registry: SaveableStateRegistry? = null,
        fontScale: Float = 1f,
        block: (SecureGateway, AppModel, ChatCacheStore) -> Unit,
    ) {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val gateway = SecureGateway(core)
                val model = AppModel(
                    manager, gateway, hostResolver = { emptyArray() },
                    chatCacheStore = store, chatCacheLimits = ChatCacheLimits(writeDelayMs = 0),
                )
                try {
                    compose.runOnUiThread {
                        compose.activity.setContentView(ComposeView(compose.activity).apply {
                            setContent {
                                val density = LocalDensity.current
                                CompositionLocalProvider(LocalDensity provides Density(density.density, fontScale)) {
                                    if (registry != null) {
                                        CompositionLocalProvider(LocalSaveableStateRegistry provides registry) {
                                            AngelosTheme { AngelosApp(model) }
                                        }
                                    } else {
                                        AngelosTheme { AngelosApp(model) }
                                    }
                                }
                            }
                        })
                    }
                    compose.waitUntil(5_000) { compose.onAllNodesWithText("No recent sessions").fetchSemanticsNodes().isNotEmpty() }
                    compose.runOnUiThread { model.chat.openSession("g1", "new", "default") }
                    compose.waitUntil(5_000) { compose.onAllNodesWithTag("chat-composer").fetchSemanticsNodes().isNotEmpty() }
                    gateway.emit(SessionEvent.MessageStart("turn"))
                    block(gateway, model, store)
                } finally {
                    gateway.gate?.complete(Unit)
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    private class SecureGateway(core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        val answers = CopyOnWriteArrayList<String>()
        @Volatile var gate: CompletableDeferred<Unit>? = null
        @Volatile var failure: Exception? = null

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override suspend fun connect(gatewayId: String) = Unit

        override fun hasRestAccess(gatewayId: String): Boolean = true

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
            listOf(ProfileSessions(ProfileSummary("default", null, true, null, null), sessions = emptyList(), error = null))

        override suspend fun createSession(gatewayId: String, profile: String?, options: CreateSessionOptions) =
            SessionSnapshot(
                "new", "new", "default", false, 1, 1, 0u, emptyList(), emptyList(),
                SessionInfoUpdate(null, null, null, null, null, null, null, null, null, null, null, null),
            )

        override suspend fun resumeSession(gatewayId: String, sessionId: String, profile: String?, includeMessages: Boolean) =
            SessionSnapshot(
                sessionId, sessionId, profile ?: "default", false, 1, 1, 0u, emptyList(), emptyList(),
                SessionInfoUpdate(null, null, null, null, null, null, null, null, null, null, null, null),
            )

        private suspend fun answer(line: String) {
            answers += line
            gate?.await()
            failure?.let { throw it }
        }

        override suspend fun respondSudo(gatewayId: String, requestId: String, password: String) = answer("sudo $requestId $password")

        override suspend fun respondSecret(gatewayId: String, requestId: String, value: String) = answer("secret $requestId $value")

        fun emit(event: SessionEvent) = listener.onSessionEvent("g1", "new", event)
    }
}
