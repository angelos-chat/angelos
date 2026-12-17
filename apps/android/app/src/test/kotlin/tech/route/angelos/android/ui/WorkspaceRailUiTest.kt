package tech.route.angelos.android.ui

import android.net.Uri
import android.webkit.WebResourceRequest
import android.webkit.WebView
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextReplacement
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.DefaultCwd
import tech.route.angelos.android.core.FsEntry
import tech.route.angelos.android.core.FsImage
import tech.route.angelos.android.core.FsListing
import tech.route.angelos.android.core.FsStat
import tech.route.angelos.android.core.FsTextFile
import tech.route.angelos.android.core.FsWriteOutcome
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.ProjectInfo
import tech.route.angelos.android.core.ProjectNode
import tech.route.angelos.android.core.ProjectTree
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.SubagentUpdate
import tech.route.angelos.android.core.TranscriptMessage
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ProfileScope
import tech.route.angelos.android.model.RailPane
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * Robolectric + Compose UI tests for Phase A6 Pass 1:
 * - Preview WebView security rules (same-origin main frame, subframe web-only, user-tap handoff to
 *   browser, loopback port isolation, JS enabled with no bridge, no file/content access, storage
 *   cleanup on close).
 * - Editor confirmation dialog, server-side conflict refusal, binary & truncated read-only behavior.
 * - Workspace pane entry point, Details/Files/Preview tabs, message file tap opening in viewer,
 *   and background bar above the composer.
 */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class WorkspaceRailUiTest {
    /** The chat's Workspace is in its ⋯ menu on phones. */
    private fun openWorkspace() {
        compose.onNodeWithContentDescription("Session actions").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("menu-workspace").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("menu-workspace").performClick()
    }

    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun previewWebViewEnforcesSettingsAndNavigationAndInterceptRules() {
        val webView = WebView(compose.activity)
        configurePreviewWebView(webView)
        assertTrue(webView.settings.javaScriptEnabled)
        assertFalse(webView.settings.allowFileAccess)
        assertFalse(webView.settings.allowContentAccess)
        assertFalse(webView.settings.allowFileAccessFromFileURLs)
        assertFalse(webView.settings.allowUniversalAccessFromFileURLs)

        val openedInBrowser = mutableListOf<String>()
        val client = PreviewWebViewClient(
            origin = "http://127.0.0.1:61234",
            onOpenInBrowser = { openedInBrowser += it },
        )

        // 1. Main-frame navigation stays on the opened origin.
        assertFalse(
            client.shouldOverrideUrlLoading(
                webView,
                fakeRequest("http://127.0.0.1:61234/docs", isMainFrame = true, hasGesture = false),
            ),
        )
        assertNull(
            client.shouldInterceptRequest(
                webView,
                fakeRequest("http://127.0.0.1:61234/app.js", isMainFrame = false, hasGesture = false),
            ),
        )

        // 2. Link tapped by user leaving the origin opens in the system browser.
        assertTrue(
            client.shouldOverrideUrlLoading(
                webView,
                fakeRequest("https://example.com/out", isMainFrame = true, hasGesture = true),
            ),
        )
        assertEquals(listOf("https://example.com/out"), openedInBrowser)

        // 3. Non-gesture main-frame navigation leaving origin is blocked without opening browser.
        assertTrue(
            client.shouldOverrideUrlLoading(
                webView,
                fakeRequest("https://evil.example/redirect", isMainFrame = true, hasGesture = false),
            ),
        )
        assertEquals(1, openedInBrowser.size)

        // 4. Subframes may load web pages only, not file:/content:/javascript:.
        assertFalse(
            client.shouldOverrideUrlLoading(
                webView,
                fakeRequest("https://www.youtube.com/embed/x", isMainFrame = false, hasGesture = false),
            ),
        )
        assertTrue(
            client.shouldOverrideUrlLoading(
                webView,
                fakeRequest("file:///etc/passwd", isMainFrame = false, hasGesture = true),
            ),
        )
        val blockedFile = client.shouldInterceptRequest(
            webView,
            fakeRequest("file:///etc/passwd", isMainFrame = false, hasGesture = false),
        )
        assertNotNull(blockedFile)
        assertEquals(403, blockedFile!!.statusCode)
        val blockedContent = client.shouldInterceptRequest(
            webView,
            fakeRequest("content://media/external/file/1", isMainFrame = false, hasGesture = false),
        )
        assertNotNull(blockedContent)
        assertEquals(403, blockedContent!!.statusCode)

        // 5. Requests to loopback ports other than the page's own origin's port are refused.
        for (badLoopback in listOf(
            "http://127.0.0.1:8080/api",
            "http://localhost:61234/",
            "http://[::1]:61234/",
        )) {
            assertTrue(
                client.shouldOverrideUrlLoading(
                    webView,
                    fakeRequest(badLoopback, isMainFrame = true, hasGesture = true),
                ),
            )
            val intercepted = client.shouldInterceptRequest(
                webView,
                fakeRequest(badLoopback, isMainFrame = false, hasGesture = false),
            )
            assertNotNull(intercepted)
            assertEquals(403, intercepted!!.statusCode)
        }
        assertEquals(1, openedInBrowser.size)

        // 6. Storage cleanup runs cleanly on dispose/close.
        clearPreviewWebViewStorage(webView)
    }

    @Test
    fun editorAsksBeforeSavingRefusesConflictsAndOpensBinaryOrTruncatedReadOnly() {
        withUiModel { gateway, model ->
            gateway.textFiles["/srv/app/hello.txt"] = "hello\n"
            gateway.binaryFiles += "/srv/app/blob.bin"
            gateway.textFiles["/srv/app/blob.bin"] = "\u0000\u0001"
            gateway.truncatedFiles += "/srv/app/huge.log"
            gateway.textFiles["/srv/app/huge.log"] = "partial"
            gateway.folders["/srv/app"] = listOf(
                FsEntry("hello.txt", "/srv/app/hello.txt", isDirectory = false),
                FsEntry("blob.bin", "/srv/app/blob.bin", isDirectory = false),
                FsEntry("huge.log", "/srv/app/huge.log", isDirectory = false),
            )

            openChat(model)

            // Open Workspace -> Files (the tab shows once the chat's project is read)
            openWorkspace()
            compose.onNodeWithTag("workspace-pane").assertIsDisplayed()
            compose.waitUntil(5_000) { paneHasTab("Files") }
            compose.onNode(paneTab("Files")).performClick()
            compose.waitUntil(5_000) {
                compose.onAllNodesWithText("hello.txt").fetchSemanticsNodes().isNotEmpty()
            }

            // Binary file: shows error, no Edit button.
            compose.onNodeWithText("blob.bin").performClick()
            compose.waitUntil(5_000) {
                compose.onAllNodesWithText("binary", substring = true).fetchSemanticsNodes().isNotEmpty()
            }
            assertTrue(compose.onAllNodesWithText("Edit").fetchSemanticsNodes().isEmpty())
            compose.onNodeWithContentDescription("Close file").performClick()

            // Truncated file: read-only banner, no Edit button.
            compose.onNodeWithText("huge.log").performClick()
            compose.waitUntil(5_000) {
                compose.onAllNodesWithText("truncated", substring = true).fetchSemanticsNodes().isNotEmpty()
            }
            assertTrue(compose.onAllNodesWithText("Edit").fetchSemanticsNodes().isEmpty())
            compose.onNodeWithContentDescription("Close file").performClick()

            // Editable file: asks before saving, refuses server-side conflict.
            compose.onNodeWithText("hello.txt").performClick()
            compose.waitUntil(5_000) {
                compose.onAllNodesWithText("Edit").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithText("Edit").performClick()
            compose.onNodeWithTag("file-editor-field").performTextReplacement("updated\n")
            compose.onNodeWithText("Save").performClick()

            // Confirmation dialog appears before any write.
            compose.onNodeWithText("Save changes to “hello.txt”?").assertIsDisplayed()
            assertEquals(0, gateway.writeCount)

            // Simulate server-side conflict before confirming.
            gateway.textFiles["/srv/app/hello.txt"] = "remote-change\n"
            compose.onNodeWithTag("confirm-action-dialog").assertIsDisplayed()
            compose.onAllNodesWithText("Save")[1].performClick()
            compose.waitUntil(5_000) {
                compose.onAllNodesWithText("changed on the gateway host", substring = true)
                    .fetchSemanticsNodes().isNotEmpty()
            }
            assertEquals(0, gateway.writeCount)
        }
    }

    @Test
    fun messageFileOpensInViewerAndBackgroundBarAppearsAboveComposer() {
        withUiModel { gateway, model ->
            gateway.textFiles["/tmp/report.txt"] = "ok\n"
            gateway.resumeMessages = listOf(
                TranscriptMessage("assistant", "See MEDIA:/tmp/report.txt", null, null, null, null, null, 1L, null),
            )
            openChat(model)

            // Background bar appears above composer when a subagent starts.
            gateway.emit(
                "s1",
                SessionEvent.Subagent(
                    "subagent.start",
                    SubagentUpdate(
                        subagentId = "sub1",
                        parentId = null,
                        delegationId = null,
                        childSessionId = null,
                        goal = "Running tests",
                        taskIndex = 0u,
                        taskCount = 1u,
                        depth = 0u,
                        model = null,
                        status = "running",
                        toolName = "terminal",
                        toolPreview = "pytest",
                        text = null,
                        summary = null,
                        toolCount = null,
                        durationSeconds = null,
                        filesWritten = emptyList(),
                    ),
                ),
            )
            compose.waitUntil(5_000) {
                compose.onAllNodesWithText("1 agent running").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithTag("composer-background-bar").assertIsDisplayed()

            // The message names its file with a card, never its gateway path; a tap opens it in
            // the same FileViewerOverlay.
            compose.waitUntil(5_000) {
                compose.onAllNodes(hasContentDescription("File report.txt")).fetchSemanticsNodes().isNotEmpty()
            }
            assertTrue(compose.onAllNodesWithText("/tmp/report.txt", substring = true, useUnmergedTree = true).fetchSemanticsNodes().isEmpty())
            compose.onNode(hasContentDescription("File report.txt")).performClick()
            compose.waitUntil(5_000) {
                compose.onAllNodesWithTag("file-viewer-overlay").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithTag("file-viewer-overlay").assertIsDisplayed()
        }
    }

    @Test
    fun reloadingAForwardedPreviewPageForwardsAgainAndReloadsTheWebView() {
        withUiModel(ssh = true) { _, model ->
            val rail = model.chat.rail
            val forwarded = mutableListOf<UShort>()
            val released = mutableListOf<UShort>()
            rail.previewForwarder = { _, port ->
                forwarded += port
                (61230 + forwarded.size).toUShort()
            }
            rail.previewForwardReleaser = { _, port -> released += port }
            openChat(model)
            val ref = tech.route.angelos.android.model.SessionRef("g1", "s1")

            compose.runOnUiThread {
                rail.openPreview(ref, "http://localhost:5173/app", reveal = true)
                rail.showRail(tech.route.angelos.android.model.RailPane.Preview)
            }
            compose.waitUntil(5_000) {
                compose.onAllNodesWithTag("preview-webview").fetchSemanticsNodes().isNotEmpty()
            }
            assertEquals(listOf<UShort>(5173u), forwarded)
            assertEquals("http://127.0.0.1:61231/app", rail.state.value.previews[ref]?.selected?.page?.value)

            compose.onNodeWithTag("preview-reload").performClick()
            compose.waitForModel {
                rail.state.value.previews[ref]?.selected?.page?.value == "http://127.0.0.1:61232/app" &&
                    compose.onAllNodesWithTag("preview-webview").fetchSemanticsNodes().isNotEmpty()
            }
            assertEquals("a reload forwards the remote port again", listOf<UShort>(5173u, 5173u), forwarded)
            assertEquals("http://127.0.0.1:61232", rail.state.value.previews[ref]?.selected?.origin)
            compose.onNodeWithTag("preview-webview").assertIsDisplayed()
        }
    }

    /** The app cannot see a gateway's `P2P_FORWARD_PORTS`, so it names hermes-p2p's defaults as such. */
    @Test
    fun aP2pChatsPreviewAddressFieldNamesTheDefaultForwardedPorts() {
        withUiModel(p2p = true) { _, model ->
            openChat(model)
            compose.runOnUiThread { model.chat.rail.showRail(RailPane.Preview) }
            compose.waitUntil(5_000) {
                compose.onAllNodesWithTag("preview-address-input").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithTag("preview-address-hint", useUnmergedTree = true).assertIsDisplayed()
            compose.onNodeWithText(
                "P2P forwards dev servers on 1313, 3000–3299, 4000–4999, 5000–5199, 5500–5599, 6006, 7860, " +
                    "8000–8099, 8501, 8888–8890 by default",
                useUnmergedTree = true,
            ).assertIsDisplayed()
        }
    }

    @Test
    fun theFourPass2TabsAreReachableFromTheWorkspacePane() {
        withUiModel { _, model ->
            openChat(model)
            compose.runOnUiThread { model.chat.rail.showRail(tech.route.angelos.android.model.RailPane.Details) }
            compose.waitUntil(5_000) { compose.onAllNodesWithTag("workspace-pane").fetchSemanticsNodes().isNotEmpty() }
            compose.waitUntil(5_000) { paneHasTab("Review") }
            for ((tab, tag) in listOf(
                "Review" to "review-pane",
                "Artifacts" to "artifacts-pane",
                "Agents & Processes" to "activity-pane",
                "Checkpoints" to "checkpoints-pane",
            )) {
                compose.onNodeWithText(tab).performClick()
                compose.waitUntil(5_000) { compose.onAllNodesWithTag(tag).fetchSemanticsNodes().isNotEmpty() }
            }
        }
    }

    // MARK: - Files and Review only within a project

    @Test
    fun aChatOutsideAProjectShowsNoFilesOrReviewTab() {
        withUiModel { gateway, model ->
            gateway.projectFolders = null
            gateway.cwd = "/home/ana"
            gateway.folders["/home/ana"] = listOf(FsEntry("secret.txt", "/home/ana/secret.txt", isDirectory = false))
            openChat(model)
            // The owner looked at Files last.
            compose.runOnUiThread { model.chat.rail.showRail(RailPane.Files) }
            compose.waitUntil(5_000) { compose.onAllNodesWithTag("workspace-pane").fetchSemanticsNodes().isNotEmpty() }
            compose.waitForIdle()
            assertFalse(paneHasTab("Files"))
            assertFalse(paneHasTab("Review"))
            compose.waitForModel { model.chat.projectTrees.value[ProfileScope("g1", "default")]?.value != null }
            assertFalse("not after the projects are read either", paneHasTab("Files"))
            assertFalse(paneHasTab("Review"))
            assertTrue(paneHasTab("Agents & Processes"))
            assertTrue(paneHasTab("Checkpoints"))
            assertTrue("Details shows in Files' place", paneHas("Session ID"))
            assertFalse(paneHas("secret.txt"))
            assertEquals(emptyList<String>(), gateway.listedRoots)
            assertEquals(0, gateway.defaultCwdAsked)
            assertEquals("the preference waits for a project chat", RailPane.Files, model.chat.rail.railPreferences.value.railPane)
        }
    }

    @Test
    fun aProjectChatRootsFilesAtTheProjectFolderNotItsWorkingFolder() {
        withUiModel { gateway, model ->
            gateway.cwd = "/home/ana"
            gateway.folders["/srv/app"] = listOf(FsEntry("hello.txt", "/srv/app/hello.txt", isDirectory = false))
            gateway.folders["/home/ana"] = listOf(FsEntry("secret.txt", "/home/ana/secret.txt", isDirectory = false))
            openChat(model)
            openWorkspace()
            compose.waitUntil(5_000) { paneHasTab("Files") }
            compose.onNode(paneTab("Files")).performClick()
            compose.waitUntil(5_000) { paneHas("hello.txt") }
            assertTrue(paneHas("/srv/app"))
            assertFalse(paneHas("secret.txt"))
            assertEquals(setOf("/srv/app"), gateway.listedRoots.toSet())
            assertEquals(0, gateway.defaultCwdAsked)
        }
    }

    @Test
    fun aMultiFolderProjectStartsAtTheFolderHoldingTheCwdAndOffersAPicker() {
        withUiModel { gateway, model ->
            gateway.projectFolders = listOf("/srv/app", "/srv/lib")
            gateway.cwd = "/srv/lib/src"
            gateway.folders["/srv/app"] = listOf(FsEntry("hello.txt", "/srv/app/hello.txt", isDirectory = false))
            gateway.folders["/srv/lib"] = listOf(FsEntry("lib.rs", "/srv/lib/lib.rs", isDirectory = false))
            openChat(model)
            openWorkspace()
            compose.waitUntil(5_000) { paneHasTab("Files") }
            compose.onNode(paneTab("Files")).performClick()
            compose.waitUntil(5_000) { paneHas("lib.rs") }
            assertFalse(paneHas("hello.txt"))
            compose.onNode(inPane("lib")).assertIsSelected()

            compose.onNode(inPane("app")).assertIsNotSelected().performClick()
            compose.waitUntil(5_000) { paneHas("hello.txt") }
            assertFalse(paneHas("lib.rs"))
            compose.onNode(inPane("app")).assertIsSelected()
        }
    }

    @Test
    fun archivingTheProjectWhileTheWorkspaceShowsHidesFilesAndReviewUntilItIsBack() {
        withUiModel { gateway, model ->
            gateway.folders["/srv/app"] = listOf(FsEntry("hello.txt", "/srv/app/hello.txt", isDirectory = false))
            openChat(model)
            openWorkspace()
            compose.waitUntil(5_000) { paneHasTab("Files") }
            compose.onNode(paneTab("Files")).performClick()
            compose.waitUntil(5_000) { paneHas("hello.txt") }

            val scope = ProfileScope("g1", "default")
            compose.runOnUiThread { model.chat.launchSetProjectArchived(scope, "app", "App", archived = true) }
            compose.waitUntil(5_000) { !paneHasTab("Files") }
            assertFalse(paneHasTab("Review"))
            assertFalse(paneHas("hello.txt"))
            assertTrue(paneHas("Session ID"))

            // Restored: Files is back, and shown again.
            compose.runOnUiThread { model.chat.launchSetProjectArchived(scope, "app", "App", archived = false) }
            compose.waitUntil(5_000) { paneHas("hello.txt") }
        }
    }

    // MARK: - Helpers

    private fun inPane(text: String) = hasText(text) and hasAnyAncestor(hasTestTag("workspace-pane"))

    private fun paneTab(text: String) = inPane(text) and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Tab)

    private fun paneHas(text: String) = compose.onAllNodes(inPane(text)).fetchSemanticsNodes().isNotEmpty()

    private fun paneHasTab(text: String) = compose.onAllNodes(paneTab(text)).fetchSemanticsNodes().isNotEmpty()

    private fun fakeRequest(url: String, isMainFrame: Boolean, hasGesture: Boolean): WebResourceRequest =
        object : WebResourceRequest {
            override fun getUrl(): Uri = Uri.parse(url)
            override fun isForMainFrame(): Boolean = isMainFrame
            override fun isRedirect(): Boolean = false
            override fun hasGesture(): Boolean = hasGesture
            override fun getMethod(): String = "GET"
            override fun getRequestHeaders(): MutableMap<String, String> = mutableMapOf()
        }

    private fun openChat(model: AppModel) {
        compose.runOnUiThread {
            val activity = compose.activity
            activity.setContentView(
                ComposeView(activity).apply {
                    setContent { AngelosTheme { AngelosApp(model) } }
                },
            )
        }
        compose.waitUntil(5_000) {
            compose.onAllNodesWithText("Session One").fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNodeWithText("Session One").performClick()
        compose.waitUntil(5_000) {
            compose.onAllNodesWithTag("chat-composer").fetchSemanticsNodes().isNotEmpty()
        }
    }

    private fun withUiModel(
        ssh: Boolean = false,
        p2p: Boolean = false,
        block: (UiFakeGateway, AppModel) -> Unit,
    ) {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            val gateway = GatewayConfig(
                id = "g1",
                name = "Home",
                endpoint = "ws://127.0.0.1:1/api/ws",
                authToken = null,
                operatorName = "Ana",
                isActive = true,
                mode = if (ssh) "ssh" else "remote",
                sshHost = if (ssh) "box" else null,
                sshUser = null,
                sshPort = null,
                sshKeyPath = null,
                sshKeyId = null,
                sshRemotePort = null,
                credentialKind = "session_token",
                runsOnThisMac = false,
                hasAuthToken = false,
                tokenUnreadableReason = null,
                pinnedCaPem = null,
            )
            manager.addGateway(
                if (p2p) {
                    gateway.copy(
                        mode = "p2p",
                        endpoint = "",
                        p2pServerKey = "11".repeat(32),
                        p2pDeviceKeyId = "dev1",
                        p2pDevicePublicKey = "22".repeat(32),
                    )
                } else {
                    gateway
                },
            )
            HermesClient(manager).use { core ->
                val gateway = UiFakeGateway(core)
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                try {
                    block(gateway, model)
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    private class UiFakeGateway(
        private val delegate: HermesClientInterface,
    ) : HermesClientInterface by delegate {
        private lateinit var listener: GatewayListener
        val folders = mutableMapOf<String, List<FsEntry>>()
        val textFiles = mutableMapOf<String, String>()
        val binaryFiles = mutableSetOf<String>()
        val truncatedFiles = mutableSetOf<String>()
        var resumeMessages: List<TranscriptMessage> = emptyList()
        var writeCount = 0
        var cwd = "/srv/app"

        /** The stored project's folders, the primary first; `null`: s1 is in no project. */
        var projectFolders: List<String>? = listOf("/srv/app")
        var projectArchived = false

        /** The roots Files listed under, and how often the gateway's default folder was asked. */
        val listedRoots = mutableListOf<String>()
        var defaultCwdAsked = 0

        override suspend fun projectTree(gatewayId: String, profile: String?): ProjectTree {
            val inProject = projectFolders != null && !projectArchived
            val app = ProjectNode("app", "App", projectFolders?.firstOrNull(), null, null, false, false, 1u, null, listOf("s1"))
            val none = ProjectNode("none", "No project", null, null, null, false, true, 1u, null, listOf("s1"))
            return ProjectTree(listOf(if (inProject) app else none), null)
        }

        override suspend fun listProjects(gatewayId: String, profile: String?): List<ProjectInfo> = listOf(storedProject())

        override suspend fun setProjectArchived(
            gatewayId: String,
            profile: String?,
            projectId: String,
            archived: Boolean,
        ): List<ProjectInfo> {
            projectArchived = archived
            return listOf(storedProject())
        }

        private fun storedProject() =
            ProjectInfo("app", "App", projectFolders?.firstOrNull(), projectArchived, projectFolders.orEmpty())

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override suspend fun connect(gatewayId: String) {
            listener.onConnectionState(gatewayId, ConnectionStatus.Connected)
        }

        override suspend fun connectSsh(
            gatewayId: String,
            answers: tech.route.angelos.android.core.SshAnswers,
        ): tech.route.angelos.android.core.SshConnectOutcome {
            listener.onConnectionState(gatewayId, ConnectionStatus.Connected)
            return tech.route.angelos.android.core.SshConnectOutcome.Connected
        }

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> = listOf(
            ProfileSessions(
                profile = ProfileSummary("default", null, true, null, null),
                sessions = listOf(
                    SessionSummary(
                        sessionId = "s1",
                        profile = "default",
                        title = "Session One",
                        updatedAt = 1u,
                        startedAt = null,
                        messageCount = 1u,
                        running = false,
                        preview = null,
                        model = null,
                        source = "gui",
                    ),
                ),
                error = null,
            ),
        )

        override suspend fun resumeSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            includeMessages: Boolean,
        ): SessionSnapshot = SessionSnapshot(
            sessionId = sessionId,
            storedSessionId = sessionId,
            profile = profile ?: "default",
            running = false,
            revision = 1,
            executionGeneration = 1,
            messageCount = resumeMessages.size.toUInt(),
            pending = emptyList(),
            messages = resumeMessages,
            info = SessionInfoUpdate(
                model = "claude-sonnet",
                provider = null,
                reasoningEffort = null,
                fast = null,
                serviceTier = null,
                approvalMode = null,
                yolo = null,
                running = null,
                title = "Session One",
                cwd = cwd,
                profileName = "default",
                contextLength = null,
            ),
        )

        override suspend fun fsDefaultCwd(gatewayId: String, profile: String?): DefaultCwd {
            defaultCwdAsked++
            return DefaultCwd("/srv/app", "main")
        }

        override suspend fun fsList(gatewayId: String, profile: String?, root: String, path: String): FsListing {
            listedRoots += root
            return FsListing(path, folders[path].orEmpty(), null)
        }

        override suspend fun fsReadText(
            gatewayId: String,
            profile: String?,
            sessionId: String?,
            root: String,
            path: String,
        ): FsTextFile {
            val text = textFiles[path] ?: throw HermesException.Rpc(404L, "Not found")
            val binary = path in binaryFiles
            val truncated = path in truncatedFiles
            return FsTextFile(
                path = path,
                text = text,
                language = "text",
                mimeType = if (binary) "application/octet-stream" else "text/plain",
                byteSize = text.toByteArray(Charsets.UTF_8).size.toULong(),
                truncated = truncated,
                binary = binary,
            )
        }

        override suspend fun fsStat(
            gatewayId: String,
            profile: String?,
            sessionId: String?,
            root: String,
            path: String,
        ): FsStat {
            val text = textFiles[path] ?: throw HermesException.Rpc(404L, "Not found")
            val size = text.toByteArray(Charsets.UTF_8).size.toULong()
            return FsStat(path = path, size = size, stamp = "ui:$size", mtimeMs = null)
        }

        override suspend fun fsReadFile(
            gatewayId: String,
            profile: String?,
            sessionId: String?,
            root: String,
            path: String,
        ): FsImage {
            val text = textFiles[path] ?: throw HermesException.Rpc(404L, "Not found")
            return FsImage(path = path, mimeType = "text/html", data = text.toByteArray(Charsets.UTF_8))
        }

        override suspend fun fsGitRoot(gatewayId: String, profile: String?, path: String): String? = null

        override suspend fun fsWriteText(
            gatewayId: String,
            profile: String?,
            sessionId: String?,
            root: String,
            path: String,
            content: String,
        ): FsWriteOutcome {
            writeCount++
            textFiles[path] = content
            return FsWriteOutcome(true, path, content.toByteArray(Charsets.UTF_8).size.toULong())
        }

        fun emit(sessionId: String, event: SessionEvent) {
            listener.onSessionEvent("g1", sessionId, event)
        }
    }
}
