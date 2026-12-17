package tech.route.angelos.android.model

import tech.route.angelos.android.core.CodeHighlightEngine
import tech.route.angelos.android.core.CodeLanguage
import tech.route.angelos.android.core.CodeTokenKind
import tech.route.angelos.android.core.DefaultCwd
import tech.route.angelos.android.core.FsEntry
import tech.route.angelos.android.core.FsImage
import tech.route.angelos.android.core.FsListing
import tech.route.angelos.android.core.FsTextFile
import tech.route.angelos.android.core.FsWriteOutcome
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.GatewayProcess
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.PreviewNavigationDecision
import tech.route.angelos.android.core.PreviewTarget
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.SubagentUpdate
import tech.route.angelos.android.core.SyntaxToken
import tech.route.angelos.android.core.SyntaxTokenKind
import tech.route.angelos.android.core.TranscriptMessage
import tech.route.angelos.android.core.highlightSyntax
import tech.route.angelos.android.core.previewNavigationAllowed
import tech.route.angelos.android.core.previewNavigationDecision
import tech.route.angelos.android.core.previewRequestAllowed
import tech.route.angelos.android.core.previewSubframeAllowed
import tech.route.angelos.android.core.resolvePreviewTarget
import java.util.concurrent.Executors
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * JVM ports of the Pass 1 subset of `WorkspaceRailTests.swift` and `WorkspaceModelTests.swift`:
 * preferences persistence, lazy Files with error/retry, file viewer (syntax highlight, image,
 * binary, truncated, lossy UTF-8), editor confirmation & server-side conflict refusal, `@file:` /
 * `@folder:` reference insertion, `revealInFiles`, Preview events + URL resolution + SSH
 * forwarding + navigation policy decisions, cleanup on session close/gateway removal, and pure
 * helpers.
 */
class WorkspaceRailTests {
    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun theRailPanePersistsAndAnOlderPreferenceStillLoads() {
        val prefs = InMemoryPreferences()
        withRailModel(prefs = prefs) { _, _, model ->
            model.chat.rail.showRail(RailPane.Files)
            val saved = WorkspacePreferences.fromJson(prefs.workspacePreferencesJson())
            assertEquals(WorkspacePreferences(inspectorVisible = true, railPane = RailPane.Files), saved)

            val legacy = WorkspacePreferences.fromJson("""{"inspectorVisible":true,"sidebarGrouping":"project"}""")
            assertEquals(
                WorkspacePreferences(inspectorVisible = true, sidebarGrouping = SidebarGrouping.Project),
                legacy,
            )
            val unknown = WorkspacePreferences.fromJson("""{"inspectorVisible":false,"railPane":"terminal"}""")
            assertEquals(RailPane.Details, unknown.railPane)
        }
    }

    @Test
    fun filesLoadLazilyAndAFailedFolderCanBeRetried() {
        withRailModel { _, fake, model ->
            fake.projectPrimary = "/home/ana"
            fake.projectFolders = listOf("/home/ana")
            fake.folders["g1"] = mapOf(
                "/home/ana" to listOf(
                    FsEntry("src", "/home/ana/src", isDirectory = true),
                    FsEntry("x.md", "/home/ana/x.md", isDirectory = false),
                ),
                "/home/ana/src" to listOf(FsEntry("main.rs", "/home/ana/src/main.rs", isDirectory = false)),
            )
            val ref = openSession(model, fake, "s1", cwd = null)
            val target = model.chat.rail.railTarget(ref)!!
            model.chat.rail.refreshFiles(target)
            assertEquals("/home/ana", model.chat.rail.state.value.files[ref]?.rootPath)
            assertNull(model.chat.rail.state.value.files[ref]?.listings?.get("/home/ana/src"))

            fake.fail["fsList"] = HermesException.Connection("gone")
            model.chat.rail.toggleFolder(target, "/home/ana/src")
            assertEquals(
                "Connection failed: gone",
                model.chat.rail.state.value.files[ref]?.listings?.get("/home/ana/src")?.error,
            )
            model.chat.rail.toggleFolder(target, "/home/ana/src")
            assertFalse("/home/ana/src" in model.chat.rail.state.value.files[ref]!!.expanded)

            fake.fail.remove("fsList")
            model.chat.rail.toggleFolder(target, "/home/ana/src")
            assertEquals(
                listOf("main.rs"),
                model.chat.rail.state.value.files[ref]?.listings?.get("/home/ana/src")?.value?.map { it.name },
            )

            fake.listingErrors["/home/ana/gone"] = "ENOENT"
            model.chat.rail.toggleFolder(target, "/home/ana/gone")
            assertEquals(
                "This folder no longer exists on the gateway host.",
                model.chat.rail.state.value.files[ref]?.listings?.get("/home/ana/gone")?.error,
            )

            // The session reports a folder later: a refresh stays at the project's folder, keeps
            // open folders, and never asks for the gateway's default folder.
            fake.emit(ref, SessionEvent.Info(emptySessionInfo.copy(cwd = "/home/ana/src")))
            delay(20)
            fake.fail["fsDefaultCwd"] = HermesException.Connection("must not be asked")
            model.chat.rail.refreshFiles(target)
            assertEquals(1, model.chat.rail.state.value.files[ref]?.listings?.get("/home/ana/src")?.value?.size)
        }
    }

    @Test
    fun aFailedProjectReadShowsNoFilesAndALaterReadDoes() {
        withRailModel { _, fake, model ->
            val ref = openSession(model, fake, "s1", cwd = null)
            val target = model.chat.rail.railTarget(ref)!!
            fake.fail["projectTree"] = HermesException.Unavailable("No REST access")
            model.chat.rail.refreshFiles(target)
            assertNull(model.chat.rail.state.value.files[ref])
            assertTrue(fake.calls("fsList").isEmpty())

            fake.fail.remove("projectTree")
            model.chat.rail.refreshFiles(target)
            assertEquals("/srv/app", model.chat.rail.state.value.files[ref]?.rootPath)
        }
    }

    @Test
    fun theViewerShowsHighlightedTextOrAnImageAndRefusesBinaryFiles() {
        withRailModel { _, fake, model ->
            val ref = openSession(model, fake, "s1")
            val target = model.chat.rail.railTarget(ref)!!
            fake.textFiles["/srv/app/main.rs"] = "fn main() { let x = 1; } // hi"
            fake.images["/srv/app/logo.png"] = byteArrayOf(0x89.toByte(), 0x50)
            fake.binaryFiles += "/srv/app/blob.bin"
            fake.textFiles["/srv/app/blob.bin"] = "\u0000\u0001"
            model.chat.rail.refreshFiles(target)

            model.chat.rail.openFile(target, "/srv/app/main.rs")
            val textContent = model.chat.rail.state.value.openFile?.content?.value as FileContent.Text
            assertEquals("rust", textContent.file.language)
            assertEquals(CodeLanguage.RUST, textContent.language)
            assertEquals(CodeHighlightEngine.TREE_SITTER, textContent.code.engine)
            val line0 = textContent.code.lines[0]
            assertEquals(CodeTokenKind.KEYWORD, line0.spans.first().kind)
            assertEquals("fn", line0.text.substring(line0.spans.first().start.toInt(), line0.spans.first().end.toInt()))
            assertEquals(CodeTokenKind.COMMENT, line0.spans.last().kind)
            assertEquals("// hi", line0.text.substring(line0.spans.last().start.toInt(), line0.spans.last().end.toInt()))
            assertEquals("/srv/app/main.rs", model.chat.rail.state.value.files[ref]?.selected)

            model.chat.rail.openFile(target, "/srv/app/logo.png")
            val imageContent = model.chat.rail.state.value.openFile?.content?.value as FileContent.Image
            assertEquals(listOf(0x89.toByte(), 0x50), imageContent.image.data.toList())
            assertEquals("fsReadImage g1 /srv/app /srv/app/logo.png", fake.calls.last { it.startsWith("fsReadImage") })

            model.chat.rail.openFile(target, "/srv/app/blob.bin")
            assertTrue(model.chat.rail.state.value.openFile?.content?.error?.contains("binary") == true)
            assertFalse(model.chat.rail.state.value.openFile!!.isEditable)

            model.chat.rail.openFile(target, "/srv/app/missing.txt")
            assertEquals("Gateway error 404: File not found", model.chat.rail.state.value.openFile?.content?.error)

            model.chat.rail.closeOpenFile()
            assertNull(model.chat.rail.state.value.openFile)
        }
    }

    @Test
    fun theEditorAsksBeforeSavingAndRefusesServerSideConflictsAndTruncatedFiles() {
        withRailModel { _, fake, model ->
            val ref = openSession(model, fake, "s1")
            val target = model.chat.rail.railTarget(ref)!!
            fake.textFiles["/srv/app/notes.txt"] = "v1\n"
            fake.truncatedFiles += "/srv/app/huge.log"
            fake.textFiles["/srv/app/huge.log"] = "partial"
            model.chat.rail.refreshFiles(target)

            // Truncated file is read-only.
            model.chat.rail.openFile(target, "/srv/app/huge.log")
            assertFalse(model.chat.rail.state.value.openFile!!.isEditable)
            model.chat.rail.beginEditingOpenFile()
            assertFalse(model.chat.rail.state.value.openFile!!.isEditing)

            // Editable file: asks for confirmation before saving.
            model.chat.rail.openFile(target, "/srv/app/notes.txt")
            assertTrue(model.chat.rail.state.value.openFile!!.isEditable)
            model.chat.rail.beginEditingOpenFile()
            assertTrue(model.chat.rail.state.value.openFile!!.isEditing)

            model.chat.rail.requestSaveOpenFile("v2\n")
            val confirmation = requireNotNull(model.chat.pendingConfirmation.value)
            assertTrue(confirmation.isDestructive)
            assertEquals("Save changes to “notes.txt”?", confirmation.heading)
            assertTrue(fake.calls.none { it.startsWith("fsWriteText") })

            // Server-side conflict: remote changed while editing -> refuses to overwrite.
            fake.textFiles["/srv/app/notes.txt"] = "remote-v2\n"
            model.chat.confirm(confirmation)
            assertTrue(fake.calls.none { it.startsWith("fsWriteText") })
            assertEquals(
                "This file changed on the gateway host since you opened it. Reload before saving.",
                model.chat.rail.state.value.openFile?.saveError,
            )

            // Reload picks up remote-v2, then confirmed save writes v3.
            model.chat.rail.reloadOpenFile()
            assertEquals("remote-v2\n", model.chat.rail.state.value.openFile?.loadedText)
            model.chat.rail.beginEditingOpenFile()
            model.chat.rail.requestSaveOpenFile("v3\n")
            model.chat.confirm(requireNotNull(model.chat.pendingConfirmation.value))
            assertEquals("v3\n", fake.textFiles["/srv/app/notes.txt"])
            assertEquals("fsWriteText g1 /srv/app /srv/app/notes.txt", fake.calls.last { it.startsWith("fsWriteText") })
            assertFalse(model.chat.rail.state.value.openFile!!.isEditing)
            assertTrue(model.chat.lastNotice.value?.contains("Saved") == true)
        }
    }

    @Test
    fun aReferenceGoesIntoTheComposerAndRevealInFilesOpensParentFolders() {
        withRailModel { _, fake, model ->
            val ref = openSession(model, fake, "s1")
            val target = model.chat.rail.railTarget(ref)!!
            val session = model.chat.selected.value!!
            fake.folders["g1"] = mapOf(
                "/srv/app" to emptyList(),
                "/srv/app/a" to emptyList(),
                "/srv/app/a/b" to listOf(FsEntry("c.txt", "/srv/app/a/b/c.txt", isDirectory = false)),
            )
            model.chat.rail.refreshFiles(target)
            model.chat.editDraft(session, "look at").join()
            model.chat.rail.insertReference(target, "/srv/app/src/my file.rs", isDirectory = false)
            assertEquals("look at @file:`src/my file.rs` ", session.draft.value)
            assertEquals(ref, model.chat.composerFocusRequest.value)

            model.chat.rail.insertReference(target, "/srv/app/src", isDirectory = true)
            assertTrue(session.draft.value.endsWith("@folder:src "))

            model.chat.rail.insertReference(target, "relative", isDirectory = false)
            assertNotNull(model.chat.lastError.value)

            model.chat.rail.revealInFiles(target, "/srv/app/a/b/c.txt")
            assertEquals(setOf("/srv/app/a", "/srv/app/a/b"), model.chat.rail.state.value.files[ref]?.expanded)
            assertEquals("/srv/app/a/b/c.txt", model.chat.rail.state.value.files[ref]?.selected)
            assertEquals(RailPane.Files, model.chat.rail.railPane)

            model.chat.rail.revealInFiles(target, "/etc/passwd")
            assertTrue(model.chat.lastError.value?.contains("outside") == true)
        }
    }

    @Test
    fun previewEventsOpenTabsAndOnlyTheFocusedSessionBringsThePaneForward() {
        withRailModel { _, fake, model ->
            val a = openSession(model, fake, "a")
            val b = openSession(model, fake, "b")
            model.chat.rail.setRailPane(RailPane.Details)

            // Unfocused session a receives preview.open: opens tab quietly without stealing pane.
            fake.emit(a, SessionEvent.PreviewOpen("https://example.com/docs", "Docs"))
            delay(20)
            assertEquals(listOf("Docs"), model.chat.rail.state.value.previews[a]?.tabs?.map { it.title })
            assertEquals(RailPane.Details, model.chat.rail.railPane)

            // Focused session b receives preview.open: brings Preview pane forward.
            fake.emit(b, SessionEvent.PreviewOpen("https://example.com/b", ""))
            delay(20)
            assertEquals(RailPane.Preview, model.chat.rail.railPane)
            val tab = requireNotNull(model.chat.rail.state.value.previews[b]?.selected)
            assertEquals("https://example.com/b", tab.page?.value)
            assertEquals("https://example.com", tab.origin)

            // Duplicate open selects existing tab instead of duplicating.
            fake.emit(b, SessionEvent.PreviewOpen("https://example.com/b", ""))
            delay(20)
            assertEquals(1, model.chat.rail.state.value.previews[b]?.tabs?.size)

            // Remote gateway: localhost is unreachable directly.
            fake.emit(b, SessionEvent.PreviewOpen("http://localhost:5173", "Dev"))
            delay(20)
            assertTrue(model.chat.rail.state.value.previews[b]?.selected?.target is PreviewTarget.Unreachable)
            assertNull(model.chat.rail.state.value.previews[b]?.selected?.page)

            // File preview binds a confined root and synthetic HTTPS origin (never root "/").
            fake.textFiles["/srv/app/index.html"] = "<h1>hi</h1>"
            fake.emit(b, SessionEvent.PreviewOpen("/srv/app/index.html", ""))
            delay(40)
            val fileTab = requireNotNull(model.chat.rail.state.value.previews[b]?.selected)
            assertTrue(model.chat.rail.isRailVisible)
            assertTrue(fileTab.origin?.endsWith(".angelos-preview.invalid") == true)
            assertEquals("https://${fileTab.fileToken}.angelos-preview.invalid/index.html", fileTab.page?.value)
            assertEquals("fsStat g1 /srv/app /srv/app/index.html", fake.calls.last { it.startsWith("fsStat") })
            assertTrue("HTML preview must not read with root /", fake.calls("fsReadText").none { it.contains(" / ") })

            fake.emit(b, SessionEvent.PreviewClose("https://example.com/b"))
            delay(20)
            assertEquals(2, model.chat.rail.state.value.previews[b]?.tabs?.size)
            fake.emit(b, SessionEvent.PreviewClose(""))
            delay(20)
            assertEquals(0, model.chat.rail.state.value.previews[b]?.tabs?.size)
        }
    }

    @Test
    fun aLoopbackPreviewOnAnSshGatewayIsForwardedAndConfinedAndReleased() {
        val sshGateway = GatewayConfig(
            id = "box",
            name = "BOX",
            endpoint = "ws://127.0.0.1/api/ws",
            authToken = null,
            operatorName = "ops",
            isActive = true,
            mode = "ssh",
            sshHost = "box",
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
        withRailModel(gateway = sshGateway) { _, fake, model ->
            val forwarded = mutableListOf<UShort>()
            val released = mutableListOf<UShort>()
            model.chat.rail.previewForwarder = { gwId, port ->
                assertEquals("box", gwId)
                forwarded += port
                61234u
            }
            model.chat.rail.previewForwardReleaser = { _, port ->
                released += port
            }
            val ref = openSession(model, fake, "s1", gatewayId = "box")
            fake.emit(ref, SessionEvent.PreviewOpen("http://localhost:5173/app?x=1", "Dev server"))
            delay(30)
            val tab = requireNotNull(model.chat.rail.state.value.previews[ref]?.selected)
            assertEquals(listOf<UShort>(5173u), forwarded)
            assertEquals("http://127.0.0.1:61234/app?x=1", tab.page?.value)
            assertEquals("http://127.0.0.1:61234", tab.origin)
            val origin = requireNotNull(tab.origin)
            assertTrue(previewNavigationAllowed(origin, "http://127.0.0.1:61234/next"))
            assertFalse(previewNavigationAllowed(origin, "http://127.0.0.1:5173/"))

            model.chat.rail.closePreviewTab(ref, tab.id)
            delay(20)
            assertEquals(listOf<UShort>(5173u), released)
        }
    }

    @Test
    fun previewNavigationPolicyIsolatesOriginSubframesAndLoopbackPorts() {
        val origin = "http://127.0.0.1:61234"
        assertEquals(
            PreviewNavigationDecision.Allow,
            previewNavigationDecision(origin, "http://127.0.0.1:61234/docs", isMainFrame = true, isUserGesture = false),
        )
        assertEquals(
            PreviewNavigationDecision.OpenInBrowser("https://example.com/out"),
            previewNavigationDecision(origin, "https://example.com/out", isMainFrame = true, isUserGesture = true),
        )
        assertEquals(
            PreviewNavigationDecision.Block,
            previewNavigationDecision(origin, "https://example.com/out", isMainFrame = true, isUserGesture = false),
        )
        assertEquals(
            PreviewNavigationDecision.Block,
            previewNavigationDecision(origin, "http://127.0.0.1:8080/api", isMainFrame = true, isUserGesture = true),
        )
        assertEquals(
            PreviewNavigationDecision.Block,
            previewNavigationDecision(origin, "http://127.0.0.1:8080/api", isMainFrame = false, isUserGesture = false),
        )
        assertFalse(previewRequestAllowed(origin, "http://127.0.0.1:8080/api", isMainFrame = false))
        assertTrue(previewSubframeAllowed("https://www.youtube.com/embed/x"))
        assertFalse(previewSubframeAllowed("file:///etc/passwd"))
        assertTrue(
            resolvePreviewTarget("https://example.com/docs", "/srv/app", testGateway("g1")) is PreviewTarget.Web,
        )
    }

    @Test
    fun closingTheSessionForgetsTheRailAndBackgroundActivityFormatsSummary() {
        withRailModel { _, fake, model ->
            val ref = openSession(model, fake, "s1")
            val target = model.chat.rail.railTarget(ref)!!
            model.chat.rail.refreshFiles(target)
            model.chat.rail.openPreview(ref, "https://example.com", reveal = false)
            model.chat.rail.openFile(target, "/srv/app/a.txt")
            fake.emit(
                ref,
                SessionEvent.Subagent(
                    "subagent.start",
                    SubagentUpdate(
                        subagentId = "sub1",
                        parentId = null,
                        delegationId = null,
                        childSessionId = null,
                        goal = "Index repo",
                        taskIndex = 0u,
                        taskCount = 1u,
                        depth = 0u,
                        model = null,
                        status = "running",
                        toolName = "read_file",
                        toolPreview = "src/a.rs",
                        text = null,
                        summary = null,
                        toolCount = null,
                        durationSeconds = null,
                        filesWritten = emptyList(),
                    ),
                ),
            )
            delay(20)
            val bg = model.chat.rail.backgroundActivity(ref)
            assertEquals("1 subagent running", bg.summary)
            assertEquals(listOf("Index repo — read_file"), bg.lines)

            model.chat.closeSession(ref)
            assertNull(model.chat.rail.state.value.files[ref])
            assertNull(model.chat.rail.state.value.previews[ref])
            assertNull(model.chat.rail.state.value.activity[ref])
            assertNull(model.chat.rail.state.value.openFile)
        }
    }

    @Test
    fun theHighlighterMarksKeywordsStringsCommentsAndNumbers() {
        val lines = highlightSyntax("let s = \"a // b\" # c\nx = 42 /* note */ y", "python")
        assertEquals(
            listOf(
                SyntaxToken(SyntaxTokenKind.PLAIN, "let s = "),
                SyntaxToken(SyntaxTokenKind.STRING, "\"a // b\""),
                SyntaxToken(SyntaxTokenKind.PLAIN, " "),
                SyntaxToken(SyntaxTokenKind.COMMENT, "# c"),
            ),
            lines[0],
        )
        assertTrue(lines[1].contains(SyntaxToken(SyntaxTokenKind.NUMBER, "42")))
        assertTrue(lines[1].contains(SyntaxToken(SyntaxTokenKind.COMMENT, "/* note */")))
    }

    // MARK: - Test harness (shared with Batch9 suites via `RailHarness.kt`)

    private fun testGateway(id: String) = railTestGateway(id)

    private suspend fun openSession(
        model: AppModel,
        fake: FakeRailGateway,
        sessionId: String,
        gatewayId: String = "g1",
        cwd: String? = "/srv/app",
    ): SessionRef = railOpenSession(model, fake, sessionId, gatewayId, cwd)

    private fun withRailModel(
        gateway: GatewayConfig = testGateway("g1"),
        prefs: InMemoryPreferences = InMemoryPreferences(),
        block: suspend (MultiGatewayManager, FakeRailGateway, AppModel) -> Unit,
    ) = railWithModel(directory, gateway, prefs, block = block)
}
