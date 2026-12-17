package tech.route.angelos.android.ui

import android.net.Uri
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebView
import android.widget.FrameLayout
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.ComposeView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.LifecycleRegistry
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.DefaultCwd
import tech.route.angelos.android.core.FsImage
import tech.route.angelos.android.core.FsListing
import tech.route.angelos.android.core.FsStat
import tech.route.angelos.android.core.FsTextFile
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.PreviewOriginMode
import tech.route.angelos.android.core.PreviewRoot
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.previewFileCsp
import tech.route.angelos.android.core.previewFileOrigin
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.PreviewFileBinding
import tech.route.angelos.android.model.PreviewProvenance
import tech.route.angelos.android.model.SessionRef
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
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/**
 * Robolectric tests for Android Mobile Preview Phase 1 (D2, D6, D7, Must-haves):
 * - Synthetic HTTPS `PreviewFileInterceptor`: MIME/encoding split, security headers on ALL
 *   responses (200 + errors), generic error bodies, wrong-token / exact-file / traversal / method /
 *   budget / cancellation handling, https CDN passthrough vs http/loopback 403.
 * - WebView hardening, `onRenderProcessGone` crash recovery ("Preview stopped" + "Reload"),
 *   cross-origin external links routed through `TrustedLinks` (`OpenLinkDialog`), Preview/Source
 *   toggle, logical address (never exposing synthetic token), and paused-gateway card ("Resume").
 */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class PreviewFileInterceptorTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun interceptorServesProjectSiblingsWithSecurityHeadersAndEnforcesAllRefusals() {
        val token = "550e8400-e29b-41d4-a716-446655440000"
        val otherToken = "660e8400-e29b-41d4-a716-446655440000"
        val origin = requireNotNull(previewFileOrigin(token, PreviewOriginMode.SYNTHETIC_HTTPS))
        val projectRoot = PreviewRoot.Project("/srv/proj", "index-v7.19.html")
        val binding = PreviewFileBinding(
            ref = SessionRef("g1", "s1"),
            tabId = "t1",
            profile = "default",
            token = token,
            root = projectRoot,
            entryPath = "/srv/proj/index-v7.19.html",
            reloadToken = 0,
        )
        val payloads = mapOf(
            "/srv/proj/index-v7.19.html" to FsImage("/srv/proj/index-v7.19.html", "application/octet-stream", "<h1>v7.19</h1>".toByteArray()),
            "/srv/proj/style.css" to FsImage("/srv/proj/style.css", "text/css", "body{}".toByteArray()),
            "/srv/proj/app.js" to FsImage("/srv/proj/app.js", "application/octet-stream", "console.log(1)".toByteArray()),
            "/srv/proj/logo.png" to FsImage("/srv/proj/logo.png", "image/png", byteArrayOf(1, 2, 3, 4)),
        )
        val reportedErrors = mutableListOf<Pair<Boolean, String>>()
        val interceptor = PreviewFileInterceptor(
            origin = origin,
            bindingProvider = { binding },
            reader = { _, path -> payloads[path] ?: throw HermesException.Rpc(404L, "Missing $path") },
            maxLoadBytes = 64L,
            onLoadError = { isEntry, msg -> reportedErrors += isEntry to msg },
        )

        fun assertSecurityHeaders(resp: android.webkit.WebResourceResponse) {
            assertEquals(previewFileCsp(), resp.responseHeaders["Content-Security-Policy"])
            assertEquals("nosniff", resp.responseHeaders["X-Content-Type-Options"])
            assertEquals("no-store", resp.responseHeaders["Cache-Control"])
        }

        // 1. Entry HTML and sibling CSS/JS/PNG return 200 with bare mimeType + separate encoding.
        val htmlResp = requireNotNull(interceptor.intercept("$origin/index-v7.19.html", "GET", true))
        assertEquals(200, htmlResp.statusCode)
        assertEquals("text/html", htmlResp.mimeType)
        assertEquals("utf-8", htmlResp.encoding)
        assertSecurityHeaders(htmlResp)
        assertEquals("<h1>v7.19</h1>", htmlResp.data.readBytes().toString(Charsets.UTF_8))

        val pngResp = requireNotNull(interceptor.intercept("$origin/logo.png", "GET", false))
        assertEquals(200, pngResp.statusCode)
        assertEquals("image/png", pngResp.mimeType)
        assertNull("binary response must have null encoding", pngResp.encoding)
        assertSecurityHeaders(pngResp)

        // 2. HEAD succeeds with empty body and security headers; POST gets 405.
        val headResp = requireNotNull(interceptor.intercept("$origin/style.css", "HEAD", false))
        assertEquals(200, headResp.statusCode)
        assertEquals("text/css", headResp.mimeType)
        assertEquals("utf-8", headResp.encoding)
        assertEquals(0, headResp.data.readBytes().size)
        assertSecurityHeaders(headResp)

        val postResp = requireNotNull(interceptor.intercept("$origin/index-v7.19.html", "POST", false))
        assertEquals(405, postResp.statusCode)
        assertSecurityHeaders(postResp)

        // 3. Another tab's synthetic origin, uppercase token, traversal -> 403 (never null!).
        for (badUrl in listOf(
            "https://$otherToken.angelos-preview.invalid/index-v7.19.html",
            "https://${token.uppercase()}.angelos-preview.invalid/index-v7.19.html",
            "$origin/../etc/passwd",
            "$origin/%2e%2e/etc/passwd",
            "$origin/%252e%252e/etc/passwd",
        )) {
            val resp = requireNotNull(interceptor.intercept(badUrl, "GET", false))
            assertEquals("expected 403 for $badUrl", 403, resp.statusCode)
            assertSecurityHeaders(resp)
            val body = resp.data.readBytes().toString(Charsets.UTF_8)
            assertFalse("generic error body must never leak host path", body.contains("/srv/"))
        }

        // 4. Missing file -> 404 with generic body (no host path) and security headers.
        val missingResp = requireNotNull(interceptor.intercept("$origin/missing.js", "GET", false))
        assertEquals(404, missingResp.statusCode)
        assertSecurityHeaders(missingResp)
        assertFalse(missingResp.data.readBytes().toString(Charsets.UTF_8).contains("/srv/"))

        // 5. Over cumulative load budget -> 413 with security headers.
        val overBudget = requireNotNull(interceptor.intercept("$origin/app.js", "GET", false))
        assertEquals(200, overBudget.statusCode) // total 14+4+6+14 = 38 <= 64
        // Charge enough to push past 64 bytes:
        val over1 = requireNotNull(interceptor.intercept("$origin/app.js", "GET", false))
        assertEquals(200, over1.statusCode) // 52
        val over2 = requireNotNull(interceptor.intercept("$origin/app.js", "GET", false))
        assertEquals(413, over2.statusCode) // 66 > 64
        assertSecurityHeaders(over2)
        assertTrue(reportedErrors.any { it.second.contains("32 MB") })
        // Top-level navigation resets the per-load budget for the new page and its subresources.
        assertEquals(200, requireNotNull(interceptor.intercept("$origin/index-v7.19.html", "GET", true)).statusCode)
        assertEquals(200, requireNotNull(interceptor.intercept("$origin/app.js", "GET", false)).statusCode)

        // 6. Exact-file mode blocks sibling CSS with 403.
        val exactBinding = PreviewFileBinding(
            ref = SessionRef("g1", "s1"),
            tabId = "t2",
            profile = "default",
            token = token,
            root = PreviewRoot.ExactFile("/tmp/demo.html", "demo.html"),
            entryPath = "/tmp/demo.html",
            reloadToken = 0,
        )
        val exactInterceptor = PreviewFileInterceptor(
            origin = origin,
            bindingProvider = { exactBinding },
            reader = { _, p -> FsImage(p, "text/html", "<p>ok</p>".toByteArray()) },
        )
        assertEquals(200, requireNotNull(exactInterceptor.intercept("$origin/demo.html", "GET", true)).statusCode)
        val siblingBlocked = requireNotNull(exactInterceptor.intercept("$origin/style.css", "GET", false))
        assertEquals(403, siblingBlocked.statusCode)
        assertSecurityHeaders(siblingBlocked)

        // 7. Cancelled per-load Job -> 503 with security headers.
        exactBinding.cancel()
        val cancelledResp = requireNotNull(exactInterceptor.intercept("$origin/demo.html", "GET", true))
        assertEquals(503, cancelledResp.statusCode)
        assertSecurityHeaders(cancelledResp)

        // 8. Non-synthetic subresources: https CDN -> null; http and loopback -> 403.
        assertNull(interceptor.intercept("https://cdn.example.com/tailwind.js", "GET", false))
        assertEquals(403, requireNotNull(interceptor.intercept("http://cdn.example.com/tailwind.js", "GET", false)).statusCode)
        assertEquals(403, requireNotNull(interceptor.intercept("https://localhost:8443/x.js", "GET", false)).statusCode)
    }

    @Test
    @Suppress("DEPRECATION")
    fun webViewHardeningCrashRecoveryTrustedLinksAndPausedUiWorkEndToEnd() {
        // 1. WebView hardening settings (D2).
        val webView = WebView(compose.activity)
        configurePreviewWebView(webView)
        assertTrue(webView.settings.javaScriptEnabled)
        assertTrue("DOM storage stays ON for agent apps", webView.settings.domStorageEnabled)
        assertFalse(webView.settings.allowFileAccess)
        assertFalse(webView.settings.allowContentAccess)
        assertFalse(webView.settings.databaseEnabled)
        assertFalse(webView.settings.javaScriptCanOpenWindowsAutomatically)
        assertEquals(WebSettings.LOAD_NO_CACHE, webView.settings.cacheMode)
        assertEquals(WebSettings.MIXED_CONTENT_NEVER_ALLOW, webView.settings.mixedContentMode)

        // 2. onRenderProcessGone returns true (never crashes host app) and invokes recovery hook.
        var crashNotified = false
        val client = PreviewWebViewClient(
            origin = "https://example.com",
            onOpenInBrowser = {},
            onRenderProcessGone = { crashNotified = true },
        )
        val detail = object : RenderProcessGoneDetail() {
            override fun didCrash(): Boolean = true
            override fun rendererPriorityAtExit(): Int = 0
        }
        assertTrue(client.onRenderProcessGone(webView, detail))
        assertTrue(crashNotified)
        val parent = FrameLayout(compose.activity).apply { addView(webView) }
        assertNotNull(webView.parent)
        clearPreviewWebViewStorage(webView)
        assertNull("WebView must be detached from parent before destroy", webView.parent)
        assertEquals(0, parent.childCount)

        // 3. End-to-end UI: logical address (no token leak), Preview/Source toggle, TrustedLinks
        //    on external handoff, renderer crash card, and paused-gateway card.
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(
                GatewayConfig(
                    id = "g1",
                    name = "Home",
                    endpoint = "ws://127.0.0.1:1/api/ws",
                    authToken = null,
                    operatorName = "Ana",
                    isActive = true,
                    mode = "remote",
                    sshHost = null,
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
                ),
            )
            HermesClient(manager).use { core ->
                val gateway = PreviewUiFakeGateway(core)
                gateway.textFiles["/srv/app/index-v7.19.html"] = "<h1>hello-preview</h1>"
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                try {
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

                    val ref = SessionRef("g1", "s1")
                    compose.runOnUiThread {
                        model.chat.rail.openPreview(
                            ref = ref,
                            source = "/srv/app/index-v7.19.html",
                            reveal = true,
                            provenance = PreviewProvenance.File,
                        )
                    }
                    compose.waitUntil(5_000) {
                        compose.onAllNodesWithTag("preview-webview").fetchSemanticsNodes().isNotEmpty()
                    }
                    // Logical path shown in address bar; synthetic token host never shown in UI.
                    assertTrue(
                        compose.onAllNodesWithText("angelos-preview.invalid", substring = true).fetchSemanticsNodes().isEmpty(),
                    )
                    compose.onNodeWithTag("preview-mode-source").assertIsDisplayed().performClick()
                    compose.waitUntil(5_000) {
                        compose.onAllNodesWithText("hello-preview", substring = true).fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.onNodeWithTag("preview-mode-preview").performClick()
                    compose.waitUntil(5_000) {
                        compose.onAllNodesWithTag("preview-webview").fetchSemanticsNodes().isNotEmpty()
                    }

                    // Renderer crash -> shows "Preview stopped." + "Reload".
                    val tabId = requireNotNull(model.chat.rail.state.value.previews[ref]?.selected?.id)
                    compose.runOnUiThread { model.chat.rail.onPreviewRenderProcessGone(ref, tabId) }
                    compose.waitUntil(5_000) {
                        compose.onAllNodesWithTag("preview-crashed-card").fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.onNodeWithText("Preview stopped.").assertIsDisplayed()
                    compose.onNodeWithText("Reload").performClick()
                    compose.waitUntil(5_000) {
                        compose.onAllNodesWithTag("preview-webview").fetchSemanticsNodes().isNotEmpty()
                    }

                    // External plain-http target prompts via TrustedLinks (`OpenLinkDialog`), not direct ACTION_VIEW.
                    compose.runOnUiThread {
                        model.chat.rail.openPreview(ref, "http://intranet.example/page", reveal = true)
                    }
                    compose.waitUntil(5_000) {
                        compose.onAllNodesWithText("Open in Browser").fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.onNodeWithText("Open in Browser").performClick()
                    compose.waitUntil(5_000) {
                        compose.onAllNodesWithTag("open-link").fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.onNodeWithTag("open-link-cancel").performClick()

                    // Paused gateway -> tears down WebView and shows "Gateway paused" + "Resume".
                    compose.runOnUiThread { model.launchSetGatewayPaused("g1", true) }
                    compose.waitUntil(5_000) {
                        compose.onAllNodesWithTag("preview-paused-card").fetchSemanticsNodes().isNotEmpty()
                    }
                    assertTrue(compose.onAllNodesWithTag("preview-webview").fetchSemanticsNodes().isEmpty())
                    compose.onNode(hasText("Resume") and hasAnyAncestor(hasTestTag("preview-paused-card"))).assertIsDisplayed()
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    @Test
    fun backgroundForegroundRebindsInterceptorAndPausesWebViewViaLifecycle() {
        val token = "550e8400-e29b-41d4-a716-446655440000"
        val origin = requireNotNull(previewFileOrigin(token, PreviewOriginMode.SYNTHETIC_HTTPS))
        fun makeBinding() = PreviewFileBinding(SessionRef("g1", "s1"), "t1", "default", token, PreviewRoot.Project("/srv/proj", "index.html"), "/srv/proj/index.html", 0)
        var currentBinding: PreviewFileBinding? = makeBinding()
        val interceptor = PreviewFileInterceptor(origin, { currentBinding }, { _, p -> FsImage(p, "text/html", "<h1>ok</h1>".toByteArray()) })
        assertEquals(200, requireNotNull(interceptor.intercept("$origin/index.html", "GET", true)).statusCode)
        currentBinding?.cancel()
        currentBinding = null
        assertEquals(503, requireNotNull(interceptor.intercept("$origin/index.html", "GET", true)).statusCode)
        assertEquals(403, requireNotNull(interceptor.intercept("https://660e8400-e29b-41d4-a716-446655440000.angelos-preview.invalid/index.html", "GET", true)).statusCode)
        currentBinding = makeBinding()
        assertEquals(200, requireNotNull(interceptor.intercept("$origin/index.html", "GET", true)).statusCode)

        val owner = object : LifecycleOwner {
            val registry = LifecycleRegistry(this).apply { currentState = Lifecycle.State.RESUMED }
            override val lifecycle: Lifecycle get() = registry
        }
        val controller = PreviewWebViewController()
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    CompositionLocalProvider(LocalLifecycleOwner provides owner) {
                        PreviewWebView("t1", "$origin/index.html", origin, 0, true, controller, { currentBinding }, { _, p -> FsImage(p, "text/html", "<h1>ok</h1>".toByteArray()) }, {}, {}, { _, _ -> }, {}, {})
                    }
                }
            })
        }
        compose.waitUntil(5_000) { controller.webView != null }
        val view = requireNotNull(controller.webView)
        assertFalse(shadowOf(view).wasOnPauseCalled())
        assertTrue(shadowOf(view).wasOnResumeCalled())
        compose.runOnUiThread { owner.registry.handleLifecycleEvent(Lifecycle.Event.ON_PAUSE) }
        compose.waitForIdle()
        assertTrue(shadowOf(view).wasOnPauseCalled())
        compose.runOnUiThread { owner.registry.handleLifecycleEvent(Lifecycle.Event.ON_RESUME) }
        compose.waitForIdle()
        assertTrue(shadowOf(view).wasOnResumeCalled())
    }

    @Test
    fun webTabDoesNotSnapBackOnInPageNavigationOrRedirectAndReloadsOnTokenChange() {
        val controller = PreviewWebViewController()
        var reloadToken by mutableIntStateOf(0)
        var recompositionTick by mutableIntStateOf(0)
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    @Suppress("UNUSED_VARIABLE") val ignored = recompositionTick
                    PreviewWebView("web-1", "https://example.com/", "https://example.com", reloadToken, true, controller, { null }, { _, _ -> error("unused") }, {}, {}, { _, _ -> }, {}, {})
                }
            })
        }
        compose.waitUntil(5_000) { controller.webView != null }
        val view = requireNotNull(controller.webView)
        assertEquals("https://example.com/", shadowOf(view).lastLoadedUrl)
        compose.runOnUiThread { view.loadUrl("https://example.com/en/"); recompositionTick++ }
        compose.waitForIdle()
        assertEquals("https://example.com/en/", shadowOf(view).lastLoadedUrl)
        compose.runOnUiThread { reloadToken++ }
        compose.waitForIdle()
        assertEquals("https://example.com/", shadowOf(view).lastLoadedUrl)
    }

    @Test
    fun fileTabInPageNavigationDoesNotDoubleLoadOrDropQueryAndFragment() {
        val token = "550e8400-e29b-41d4-a716-446655440000"
        val origin = requireNotNull(previewFileOrigin(token, PreviewOriginMode.SYNTHETIC_HTTPS))
        val binding = PreviewFileBinding(SessionRef("g1", "s1"), "file-1", "default", token, PreviewRoot.Project("/srv/proj", "index.html"), "/srv/proj/index.html", 0)
        val controller = PreviewWebViewController()
        var url by mutableStateOf("$origin/index.html")
        var reloadToken by mutableIntStateOf(0)
        var tick by mutableIntStateOf(0)
        val finished = mutableListOf<String>()
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    @Suppress("UNUSED_VARIABLE") val ignored = tick
                    PreviewWebView("file-1", url, origin, reloadToken, true, controller, { binding }, { _, p -> FsImage(p, "text/html", "<h1>ok</h1>".toByteArray()) }, {}, { finished += it }, { _, _ -> }, {}, {})
                }
            })
        }
        compose.waitUntil(5_000) { controller.webView != null }
        val view = requireNotNull(controller.webView)
        val navigated = "$origin/about.html?tab=2#details"
        compose.runOnUiThread { view.loadUrl(navigated); view.webViewClient.onPageFinished(view, navigated); tick++ }
        compose.waitForIdle()
        assertEquals(listOf(navigated), finished)
        assertEquals(navigated, shadowOf(view).lastLoadedUrl)
        compose.runOnUiThread { url = "$origin/about.html" }
        compose.waitForIdle()
        assertEquals(navigated, shadowOf(view).lastLoadedUrl)
        compose.runOnUiThread { reloadToken++ }
        compose.waitForIdle()
        assertEquals("$origin/about.html", shadowOf(view).lastLoadedUrl)
    }

    private class PreviewUiFakeGateway(
        private val delegate: HermesClientInterface,
    ) : HermesClientInterface by delegate {
        private lateinit var listener: GatewayListener
        val textFiles = mutableMapOf<String, String>()

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override suspend fun connect(gatewayId: String) {
            listener.onConnectionState(gatewayId, ConnectionStatus.Connected)
        }

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> = listOf(
            ProfileSessions(
                profile = ProfileSummary("default", null, true, null, null),
                sessions = listOf(
                    SessionSummary("s1", "default", "Session One", 1u, null, 0u, false, null, null, "gui"),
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
            messageCount = 0u,
            pending = emptyList(),
            messages = emptyList(),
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
                cwd = "/srv/app",
                profileName = "default",
                contextLength = null,
            ),
        )

        override suspend fun fsDefaultCwd(gatewayId: String, profile: String?): DefaultCwd =
            DefaultCwd("/srv/app", "main")

        override suspend fun fsList(gatewayId: String, profile: String?, root: String, path: String): FsListing =
            FsListing(path, emptyList(), null)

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

        override suspend fun fsReadText(
            gatewayId: String,
            profile: String?,
            sessionId: String?,
            root: String,
            path: String,
        ): FsTextFile {
            val text = textFiles[path] ?: throw HermesException.Rpc(404L, "Not found")
            return FsTextFile(path, text, "html", "text/html", text.toByteArray().size.toULong(), false, false)
        }

        override suspend fun fsReadFile(
            gatewayId: String,
            profile: String?,
            sessionId: String?,
            root: String,
            path: String,
        ): FsImage {
            val text = textFiles[path] ?: throw HermesException.Rpc(404L, "Not found")
            return FsImage(path, "text/html", text.toByteArray(Charsets.UTF_8))
        }
    }
}
