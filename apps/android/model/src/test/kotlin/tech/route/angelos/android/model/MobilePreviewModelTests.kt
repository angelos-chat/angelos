package tech.route.angelos.android.model

import tech.route.angelos.android.core.Artifact
import tech.route.angelos.android.core.ArtifactKind
import tech.route.angelos.android.core.FilePreviewKind
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MessageFile
import tech.route.angelos.android.core.MessageFileKind
import tech.route.angelos.android.core.PreviewLinkAccess
import tech.route.angelos.android.core.PreviewRoot
import tech.route.angelos.android.core.PreviewTarget
import tech.route.angelos.android.core.ProjectInfo
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SudoPrompt
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * JVM model tests for Mobile Preview Phase 1 (MR A: D2, D4, D5, D6, D7):
 * - Synthetic HTTPS per-tab origins & confined PreviewRoot (`ExactFile` vs `Project`), never `/`
 * - Late project-root reconciliation (`ExactFile` -> `Project`)
 * - Visibility/background/pause gating: hidden, backgrounded, or paused tabs do zero work
 * - Stat baseline, live reload on stamp change & `ToolComplete`, missing-file reappearance
 * - `require_rest` refusal, reserved gateway web URL check, secure-input reveal fence
 * - Entry points: HTML/SVG cards default to Preview; images/PDF stay native with "Open in Preview"
 */
class MobilePreviewModelTests {
    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun markdownUsesNativePreviewAndPreservesRawEditAcrossTabs() =
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1", cwd = "/srv/app")
            val rail = model.chat.rail
            val path = "/srv/app/notes.md"
            fake.textFiles[path] = "# Old"
            fake.statStamps[path] = "v1"
            fun selected() = requireNotNull(rail.state.value.previews[ref]?.selected)
            fun open(name: String) = rail.openPreview(ref, name, reveal = true, provenance = PreviewProvenance.File)
            val card = MessageFile("notes.md", "notes.md", MessageFileKind.DOCUMENT)
            model.chat.messageFiles.launchTap(SessionTarget(ref, "default", "S1"), card).join()
            val md = selected()
            withTimeout(5_000) {
                rail.state.first { it.previews[ref]?.files?.get(md.id)?.loadedText == "# Old" }
            }
            assertEquals(FilePreviewKind.MARKDOWN, md.fileKind)
            assertEquals(PreviewMode.Preview, md.mode)
            assertTrue(md.canToggleSource && !md.usesWebView)
            rail.setPreviewMode(ref, md.id, PreviewMode.Source)
            rail.editMarkdown(ref, md.id, "# New")
            open("/srv/app/page.html")
            assertTrue(selected().usesWebView && selected().canToggleSource)
            open("/srv/app/notes.txt")
            assertFalse(selected().canToggleSource)
            open(path)
            assertEquals(md.id, selected().id)
            assertTrue(selected().showsSource)
            rail.setPreviewMode(ref, md.id, PreviewMode.Preview)
            rail.requestSaveMarkdown(ref, md.id)
            assertNull(model.chat.pendingConfirmation.value)
            assertEquals("# New", rail.state.value.previews[ref]?.files?.get(md.id)?.draftText)
            rail.setPreviewMode(ref, md.id, PreviewMode.Source)
            rail.requestSaveMarkdown(ref, md.id)
            fake.statStamps[path] = "v2"
            model.chat.confirm(requireNotNull(model.chat.pendingConfirmation.value))
            assertEquals("v2", selected().watch?.stamp)
            assertEquals("# New", fake.textFiles[path])
            assertEquals(false, rail.state.value.previews[ref]?.files?.get(md.id)?.isEditing)

            val large = "/srv/app/large.mdown"
            fake.textFiles[large] = "# Start"
            fake.truncatedFiles += large
            fake.statStamps[large] = "v1"
            open(large)
            withTimeout(5_000) {
                rail.state.first { it.previews[ref]?.selected?.markdownTruncated == true }
            }
            assertTrue(selected().showsSource)
            assertFalse(selected().canToggleSource)
        }

    @Test
    fun markdownDraftSurvivesCloseRequestsAndGatewayInactivity() =
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1", cwd = "/srv/app")
            val rail = model.chat.rail
            val path = "/srv/app/notes.md"
            val highlight = rail.codeHighlighter
            val release = CompletableDeferred<Unit>()
            val finished = CompletableDeferred<Unit>()
            rail.codeHighlighter = { text, language ->
                release.await()
                highlight(text, language).also { finished.complete(Unit) }
            }
            fake.textFiles[path] = "# Original"
            rail.openPreview(ref, path, reveal = true, provenance = PreviewProvenance.File)
            val id = requireNotNull(rail.state.value.previews[ref]?.selectedId)
            withTimeout(5_000) {
                rail.state.first { it.previews[ref]?.files?.get(id)?.isEditable == true }
            }
            rail.setPreviewMode(ref, id, PreviewMode.Source)
            rail.editMarkdown(ref, id, "# Draft")
            rail.setPreviewMode(ref, id, PreviewMode.Preview)
            release.complete(Unit)
            withTimeout(5_000) { finished.await() }
            assertEquals("# Draft", rail.state.value.previews[ref]?.files?.get(id)?.draftText)
            rail.closePreviewTab(ref, id)
            assertEquals(id, rail.state.value.previews[ref]?.selectedId)
            assertTrue(model.chat.lastNotice.value?.contains("Raw") == true)
            rail.closePreviews(ref, "")
            assertEquals(id, rail.state.value.previews[ref]?.selectedId)
            rail.onGatewayInactive(ref.gatewayId)
            fake.statErrors[path] = HermesException.Rpc(404L, "Missing stat route")
            rail.onGatewayConnected(ref.gatewayId)
            delay(50)
            val file = requireNotNull(rail.state.value.previews[ref]?.files?.get(id))
            assertTrue(file.isEditing)
            assertEquals("# Draft", file.draftText)
            assertEquals("# Original", file.loadedText)
            rail.setPreviewMode(ref, id, PreviewMode.Source)
            rail.editMarkdown(ref, id, null)
            rail.closePreviewTab(ref, id)
            assertNull(rail.state.value.previews[ref]?.selected)
        }

    @Test
    fun siblingMarkdownNavigationLoadsNativeTextWhenStatFails() =
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1", cwd = "/srv/app")
            val rail = model.chat.rail
            fake.storedProjectsList = listOf(
                ProjectInfo(id = "p1", name = "Demo", primaryPath = "/srv/app", archived = false, folders = emptyList()),
            )
            model.chat.refreshStoredProjects(ProfileScope("g1", "default"))
            fake.textFiles["/srv/app/index.html"] = "<a href='notes.md'>Notes</a>"
            fake.textFiles["/srv/app/notes.md"] = "# Notes"
            fake.statErrors["/srv/app/notes.md"] = HermesException.Rpc(404L, "Missing stat route")
            rail.openPreview(ref, "/srv/app/index.html", reveal = true, provenance = PreviewProvenance.File)
            val state = withTimeout(5_000) { rail.state.first { it.previews[ref]?.selected?.page?.value != null } }
            val tab = requireNotNull(state.previews[ref]?.selected)
            val token = requireNotNull(tab.fileToken)
            assertNotNull(rail.previewFileBinding(token))
            rail.onPreviewPageFinished(ref, tab.id, "https://$token.angelos-preview.invalid/notes.md")
            val loaded = withTimeout(5_000) {
                rail.state.first { it.previews[ref]?.files?.get(tab.id)?.loadedText == "# Notes" }
            }
            assertNull(rail.previewFileBinding(token))
            assertEquals(FilePreviewKind.MARKDOWN, loaded.previews[ref]?.selected?.fileKind)
            assertEquals(PreviewMode.Preview, loaded.previews[ref]?.selected?.mode)
            assertTrue(fake.calls("fsStat").any { it.endsWith("/notes.md") })
        }

    @Test
    fun htmlFileTabUsesSyntheticOriginConfinedRootAndReconcilesWhenProjectsLoad() =
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1", cwd = "/srv/proj/pages")
            val rail = model.chat.rail
            fake.storedProjectsList = emptyList()
            rail.previewStatPollBaseMs = 200L
            rail.previewStatPollMaxMs = 800L
            fake.textFiles["/srv/proj/pages/index-v7.19.html"] = "<h1>v1</h1>"
            fake.statStamps["/srv/proj/pages/index-v7.19.html"] = "stamp-1"

            // Open by bare filename with file provenance before projects load -> ExactFile mode.
            rail.openPreview(ref, "index-v7.19.html", reveal = true, provenance = PreviewProvenance.File)
            delay(50)
            val earlyTab = requireNotNull(rail.state.value.previews[ref]?.selected)
            assertTrue(rail.isRailVisible)
            assertEquals(RailPane.Preview, rail.railPane)
            assertEquals(FilePreviewKind.WEB_DOCUMENT, earlyTab.fileKind)
            assertEquals(PreviewMode.Preview, earlyTab.mode)
            assertEquals("/srv/proj/pages/index-v7.19.html", earlyTab.displayAddress)
            assertFalse("logical address never exposes token origin", earlyTab.displayAddress.contains("angelos-preview"))
            assertEquals(
                PreviewRoot.ExactFile("/srv/proj/pages/index-v7.19.html", "index-v7.19.html"),
                earlyTab.fileRoot,
            )
            assertEquals(
                "https://${earlyTab.fileToken}.angelos-preview.invalid/index-v7.19.html",
                earlyTab.page?.value,
            )
            assertTrue(
                "baseline stat uses bound exact-file root, never /",
                fake.calls("fsStat").any { it == "fsStat g1 /srv/proj/pages/index-v7.19.html /srv/proj/pages/index-v7.19.html" },
            )
            assertTrue("never reads preview with root /", fake.calls("fsStat").none { it.contains(" / ") })
            assertNotNull(rail.previewFileBinding(earlyTab.fileToken!!))

            // Projects finish loading -> root reconciles from ExactFile to Project and reloads.
            fake.storedProjectsList = listOf(
                ProjectInfo(
                    id = "p1",
                    name = "Demo",
                    primaryPath = "/srv/proj",
                    archived = false,
                    folders = emptyList(),
                ),
            )
            model.chat.refreshStoredProjects(ProfileScope("g1", "default"))
            delay(50)
            val reconciled = requireNotNull(rail.state.value.previews[ref]?.selected)
            assertEquals(
                PreviewRoot.Project("/srv/proj", "pages/index-v7.19.html"),
                reconciled.fileRoot,
            )
            assertEquals(
                "https://${reconciled.fileToken}.angelos-preview.invalid/pages/index-v7.19.html",
                reconciled.page?.value,
            )
            assertTrue("reload token bumped on root upgrade", reconciled.reloadToken > earlyTab.reloadToken)
            assertTrue(
                "stat after upgrade uses project root",
                fake.calls("fsStat").any { it == "fsStat g1 /srv/proj /srv/proj/pages/index-v7.19.html" },
            )

            // Toggling to Source mode reads confined fsReadText under project root (never /).
            rail.setPreviewMode(ref, reconciled.id, PreviewMode.Source)
            delay(40)
            assertNull("binding cancelled in Source mode", rail.previewFileBinding(reconciled.fileToken!!))
            assertTrue(
                "Source read uses project root, never /",
                fake.calls("fsReadText").any { it == "fsReadText g1 /srv/proj /srv/proj/pages/index-v7.19.html" },
            )

            // Forbidden project root (/tmp) stays ExactFile.
            fake.textFiles["/tmp/demo.html"] = "<p>tmp</p>"
            fake.statStamps["/tmp/demo.html"] = "tmp-1"
            rail.openPreview(ref, "/tmp/demo.html", reveal = true, provenance = PreviewProvenance.File)
            delay(40)
            val tmpTab = requireNotNull(rail.state.value.previews[ref]?.selected)
            assertEquals(PreviewRoot.ExactFile("/tmp/demo.html", "demo.html"), tmpTab.fileRoot)
        }

    @Test
    fun hiddenBackgroundedAndPausedTabsDoZeroWorkAndLiveReloadTracksChangesAndReappearance() =
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1", cwd = "/srv/proj")
            val rail = model.chat.rail
            rail.previewStatPollBaseMs = 25L
            rail.previewStatPollMaxMs = 100L
            fake.textFiles["/srv/proj/app.html"] = "<h1>v1</h1>"
            fake.statStamps["/srv/proj/app.html"] = "s1"

            // 1. Opening a tab while rail is hidden does ZERO work.
            rail.openPreview(ref, "/srv/proj/app.html", reveal = false, provenance = PreviewProvenance.File)
            delay(60)
            assertTrue("hidden tab performs no stat", fake.calls("fsStat").isEmpty())
            assertTrue("hidden tab performs no text read", fake.calls("fsReadText").isEmpty())
            assertTrue("hidden tab performs no file read", fake.calls("fsReadFile").isEmpty())

            // 2. Showing Preview runs baseline stat, creates binding, and polls for stamp changes.
            rail.showRail(RailPane.Preview)
            delay(40)
            val initialTab = requireNotNull(rail.state.value.previews[ref]?.selected)
            val token = requireNotNull(initialTab.fileToken)
            val binding1 = requireNotNull(rail.previewFileBinding(token))
            assertFalse(binding1.loadJob.isCancelled)
            val tokenBefore = initialTab.reloadToken

            // Stamp changes -> poller bumps reloadToken and replaces binding.
            fake.statStamps["/srv/proj/app.html"] = "s2"
            delay(60)
            val afterEdit = requireNotNull(rail.state.value.previews[ref]?.selected)
            assertTrue("stamp change triggers reload", afterEdit.reloadToken > tokenBefore)
            assertTrue("previous loadJob cancelled on reload", binding1.loadJob.isCancelled)

            // 3. Missing file (404) backs off and reloads automatically when it reappears.
            val beforeMissing = afterEdit.reloadToken
            fake.statErrors["/srv/proj/app.html"] = HermesException.Rpc(404L, "Not found")
            delay(50)
            fake.statErrors.remove("/srv/proj/app.html")
            fake.statStamps["/srv/proj/app.html"] = "s2" // even same stamp must reload after 404
            fake.emit(ref, SessionEvent.ToolComplete("t1", "write_file", "ok", null, null, null, null))
            delay(50)
            val afterReappear = requireNotNull(rail.state.value.previews[ref]?.selected)
            assertTrue("reappeared file reloads", afterReappear.reloadToken > beforeMissing)

            // 4. Backgrounding stops polling and cancels active binding.
            val liveBinding = requireNotNull(rail.previewFileBinding(token))
            model.onBackground()
            assertTrue("backgrounding cancels active binding", liveBinding.loadJob.isCancelled)
            val statsAtBg = fake.calls("fsStat").size
            delay(80)
            assertEquals("no stat polls while backgrounded", statsAtBg, fake.calls("fsStat").size)

            // 5. Foregrounding resumes; pausing gateway cancels binding and blocks reloads/polls.
            model.onForeground()
            delay(40)
            assertNotNull(rail.previewFileBinding(token))
            model.setGatewayPaused("g1", true)
            assertNull("pausing drops active file binding", rail.previewFileBinding(token))
            val statsAtPause = fake.calls("fsStat").size
            rail.reloadPreview(ref, afterReappear.id)
            delay(80)
            assertEquals("paused gateway does zero stat polls or reloads", statsAtPause, fake.calls("fsStat").size)

            // 6. Closing tab frees binding.
            rail.closePreviewTab(ref, afterReappear.id)
            assertTrue(rail.state.value.previews[ref]?.tabs.orEmpty().isEmpty())
            assertNull(rail.previewFileBinding(token))
        }

    @Test
    fun requireRestReservedGatewayUrlAndSecureInputFenceAreEnforced() =
        railWithModel(
            directory,
            gateway = railTestGateway("g1").copy(endpoint = "wss://gw.example:8443/api/ws"),
        ) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1", cwd = "/srv/proj")
            val rail = model.chat.rail
            rail.previewStatPollBaseMs = 20L
            rail.previewStatPollMaxMs = 60L

            // 1. Secure-input prompt blocks PreviewOpen from revealing the rail over the prompt.
            fake.emit(ref, SessionEvent.SudoRequested(SudoPrompt("srq-1", "sudo ls", false)))
            delay(20)
            assertNotNull(model.chat.presentedSecureInput)
            fake.emit(ref, SessionEvent.PreviewOpen("https://example.com/a", "A"))
            delay(20)
            assertFalse("PreviewOpen must not reveal rail over secure-input prompt", rail.isRailVisible)
            assertEquals(1, rail.state.value.previews[ref]?.tabs?.size)
            model.chat.respondSecureInput(requireNotNull(model.chat.presentedSecureInput), value = "")
            assertNull(model.chat.presentedSecureInput)

            // 2. Reserved gateway API/dashboard origin is refused in Preview.
            rail.openPreview(ref, "https://gw.example:8443/dashboard", reveal = false)
            val reservedTab = requireNotNull(rail.state.value.previews[ref]?.selected)
            assertTrue(
                "gateway API origin must resolve to Unsupported, got ${reservedTab.target}",
                reservedTab.target is PreviewTarget.Unsupported,
            )

            // 3. `require_rest` refusal stops stat polling and exposes the refusal message on the tab.
            fake.fail["fsStat"] = HermesException.Unavailable(
                "Files reads the gateway's REST API, and this gateway's credential (a ticket) gives none.",
            )
            rail.openPreview(ref, "/srv/proj/index.html", reveal = true, provenance = PreviewProvenance.File)
            delay(50)
            val restTab = requireNotNull(rail.state.value.previews[ref]?.selected)
            assertTrue(restTab.restRefused)
            assertTrue(restTab.loadError?.contains("REST API") == true)
            val callsAfterRefusal = fake.calls("fsStat").size
            delay(80)
            assertEquals("no further stat polling after require_rest", callsAfterRefusal, fake.calls("fsStat").size)
        }

    @Test
    fun entryPointsRouteHtmlSvgCardsAndArtifactsToPreviewAndKeepImagesPdfNative() =
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1", cwd = "/srv/proj")
            val target = SessionTarget(ref, "default", "S1")
            val files = model.chat.messageFiles
            val rail = model.chat.rail
            fake.textFiles["/srv/proj/index-v7.19.html"] = "<h1>hi</h1>"
            fake.textFiles["/srv/proj/diagram.svg"] = "<svg/>"
            fake.images["/srv/proj/photo.png"] = byteArrayOf(1, 2, 3)
            fake.files["/srv/proj/doc.pdf"] = byteArrayOf(4, 5, 6)

            // HTML card tap -> opens in Preview (revealing Preview pane), not FileViewerOverlay.
            val htmlCard = MessageFile("index-v7.19.html", "index-v7.19.html", MessageFileKind.DOCUMENT)
            files.launchTap(target, htmlCard).join()
            assertNull(rail.state.value.openFile)
            assertTrue(rail.isRailVisible)
            assertEquals(RailPane.Preview, rail.railPane)
            assertEquals("/srv/proj/index-v7.19.html", rail.state.value.previews[ref]?.selected?.displayAddress)

            // Image & PDF card taps keep native FileViewerOverlay (`ZoomableImage` / `PdfPages`).
            val pngCard = MessageFile("/srv/proj/photo.png", "photo.png", MessageFileKind.IMAGE)
            files.launchTap(target, pngCard).join()
            assertEquals("/srv/proj/photo.png", rail.state.value.openFile?.path)
            rail.closeOpenFile()

            val pdfCard = MessageFile("/srv/proj/doc.pdf", "doc.pdf", MessageFileKind.DOCUMENT)
            files.launchTap(target, pdfCard).join()
            assertEquals("/srv/proj/doc.pdf", rail.state.value.openFile?.path)
            rail.closeOpenFile()

            // Explicit "Open in Preview" menu action opens PDF in Preview (using native PdfPages inside Preview).
            files.launchOpenInPreview(target, pdfCard).join()
            delay(30)
            val pdfPreview = requireNotNull(rail.state.value.previews[ref]?.selected)
            assertEquals(FilePreviewKind.BINARY_RENDERABLE, pdfPreview.fileKind)
            assertTrue(pdfPreview.usesNativeFileView)
            assertEquals("/srv/proj/doc.pdf", pdfPreview.displayAddress)

            // Artifacts pane HTML/SVG opens in Preview.
            rail.openArtifact(target, Artifact(ArtifactKind.FILE, "/srv/proj/diagram.svg", "diagram.svg", null))
            assertEquals("/srv/proj/diagram.svg", rail.state.value.previews[ref]?.selected?.displayAddress)

            // "Open in Preview" applies to gateway file cards only, never external URL cards.
            assertTrue(pdfCard.isPreviewable)
            assertTrue(htmlCard.isPreviewable)
            assertFalse(MessageFile("https://example.com/demo.html", "demo.html", MessageFileKind.DOCUMENT).isPreviewable)
            assertFalse(MessageFile("https://example.com/doc.pdf", "doc.pdf", MessageFileKind.DOCUMENT).isPreviewable)
        }

    @Test
    fun openingHtmlFileInDefaultRecentModeLoadsProjectsAndUpgradesToProjectRoot() =
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1", cwd = "/srv/proj/pages")
            val rail = model.chat.rail
            fake.storedProjectsList = listOf(
                ProjectInfo("p1", "Demo", "/srv/proj", archived = false, folders = emptyList()),
            )
            fake.textFiles["/srv/proj/pages/index.html"] = "<h1>ok</h1>"
            fake.textFiles["/tmp/other.html"] = "<h1>tmp</h1>"

            rail.openPreview(ref, "/srv/proj/pages/index.html", reveal = true, provenance = PreviewProvenance.File)
            delay(50)
            assertEquals(
                PreviewRoot.Project("/srv/proj", "pages/index.html"),
                rail.state.value.previews[ref]?.selected?.fileRoot,
            )
            assertEquals(1, fake.calls("listProjects").size)

            // Subsequent ExactFile open reuses cached project load rather than refetching.
            rail.openPreview(ref, "/tmp/other.html", reveal = true, provenance = PreviewProvenance.File)
            delay(40)
            assertEquals(
                PreviewRoot.ExactFile("/tmp/other.html", "other.html"),
                rail.state.value.previews[ref]?.selected?.fileRoot,
            )
            assertEquals(1, fake.calls("listProjects").size)
        }

    @Test
    fun hidingOrSwitchingPanesCancelsInFlightNativeAndForwardPreviewLoads() =
        railWithModel(
            directory,
            gateway = railTestGateway("g1").copy(mode = "ssh", sshHost = "host"),
        ) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1", cwd = "/srv/proj")
            val rail = model.chat.rail
            fake.files["/srv/proj/doc.pdf"] = byteArrayOf(1, 2, 3)
            fake.fileReadGate = CompletableDeferred()

            // Switching panes cancels in-flight native file read and clears interrupted Loading entry.
            rail.openPreview(ref, "/srv/proj/doc.pdf", reveal = true, provenance = PreviewProvenance.File)
            delay(40)
            val pdfId = requireNotNull(rail.state.value.previews[ref]?.selected?.id)
            assertTrue(rail.state.value.previews[ref]?.files?.get(pdfId)?.content is LoadState.Loading)
            rail.setRailPane(RailPane.Files)
            assertNull(rail.state.value.previews[ref]?.files?.get(pdfId))

            // Returning to Preview reloads the interrupted file cleanly.
            fake.fileReadGate = null
            rail.setRailPane(RailPane.Preview)
            delay(40)
            assertTrue(rail.state.value.previews[ref]?.files?.get(pdfId)?.content is LoadState.Loaded)

            // Hiding the rail cancels an in-flight SSH preview forward job.
            val forwardGate = CompletableDeferred<Unit>()
            var forwardCancelled = false
            rail.previewForwarder = { _, _ ->
                try {
                    forwardGate.await()
                    9001u
                } finally {
                    if (!forwardGate.isCompleted) forwardCancelled = true
                }
            }
            rail.openPreview(ref, "http://localhost:5173/", reveal = true)
            delay(30)
            rail.closeRail()
            delay(30)
            assertTrue("hiding rail must cancel pending forward job", forwardCancelled)
        }

    @Test
    fun previewSharesStoredProjectFoldersAndStillConfinesForbiddenRoots() =
        railWithModel(directory) { _, fake, model ->
            fake.projectPrimary = "/srv/a"
            fake.projectFolders = listOf("/srv/a", "/srv/b")
            fake.textFiles["/srv/b/index.html"] = "<h1>b</h1>"
            val ref = railOpenSession(model, fake, "s1", cwd = "/home/ana")
            val rail = model.chat.rail
            rail.openPreview(ref, "/srv/b/index.html", reveal = true, provenance = PreviewProvenance.File)
            delay(50)
            assertEquals(
                PreviewRoot.Project("/srv/b", "index.html"),
                rail.state.value.previews[ref]?.selected?.fileRoot,
            )

            // Even if a stored project lists a home folder (allowed for Files), Preview keeps ExactFile.
            fake.projectPrimary = "/home/ana"
            fake.projectFolders = listOf("/home/ana")
            fake.textFiles["/home/ana/page.html"] = "<h1>home</h1>"
            model.chat.loadProjects(ProfileScope("g1", "default"), force = true).join()
            rail.openPreview(ref, "/home/ana/page.html", reveal = true, provenance = PreviewProvenance.File)
            delay(50)
            assertEquals(
                PreviewRoot.ExactFile("/home/ana/page.html", "page.html"),
                rail.state.value.previews[ref]?.selected?.fileRoot,
            )
        }

    @Test
    fun p2pDevServerPreviewForwardsSharesReleasesHandlesErrorsAndReacquiresAfterRealSuspend() =
        railWithModel(
            directory,
            gateway = railTestGateway("p2p1").copy(
                mode = "p2p",
                endpoint = "",
                p2pServerKey = "11".repeat(32),
                p2pDeviceKeyId = "dev1",
                p2pDevicePublicKey = "22".repeat(32),
            ),
        ) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1", gatewayId = "p2p1", cwd = "/srv/proj")
            val rail = model.chat.rail

            // 1. https://localhost on P2P gives the explicit unsupported message without mangling scheme.
            rail.openPreview(ref, "https://localhost:5173/app", reveal = true)
            delay(20)
            val httpsTab = requireNotNull(rail.state.value.previews[ref]?.selected)
            val httpsTarget = httpsTab.target as? PreviewTarget.Unsupported
            assertNotNull("https://localhost on P2P must be Unsupported", httpsTarget)
            assertEquals("https://localhost:5173/app", httpsTarget?.target)
            assertTrue(httpsTarget?.reason?.contains("HTTPS dev servers aren't supported over P2P yet") == true)
            rail.closePreviewTab(ref, httpsTab.id)

            // 2. Pre-flight error (legacy server too old) renders exact message cleanly in tab.
            val tooOld = "This gateway's P2P server is too old for dev-server preview; upgrade hermes-p2p"
            fake.fail["forwardPreview"] = HermesException.Unavailable(tooOld)
            rail.openPreview(ref, "http://localhost:5173/app", reveal = true)
            delay(40)
            val failedTab = requireNotNull(rail.state.value.previews[ref]?.selected)
            assertEquals(LoadState.Failed(tooOld), failedTab.page)
            rail.closePreviewTab(ref, failedTab.id)
            fake.fail.remove("forwardPreview")

            // 3. localhost & [::1] on the same port share ONE client.forwardPreview lease and release only when last tab closes.
            val callsAfterErr = fake.calls("forwardPreview").size
            rail.openPreview(ref, "http://localhost:5173/app?x=1", reveal = true)
            delay(40)
            val tab1 = requireNotNull(rail.state.value.previews[ref]?.selected)
            assertEquals("http://127.0.0.1:40173/app?x=1", tab1.page?.value)
            assertEquals("http://127.0.0.1:40173", tab1.origin)

            rail.openPreview(ref, "[::1]:5173/other", reveal = true)
            delay(40)
            val tab2 = requireNotNull(rail.state.value.previews[ref]?.selected)
            assertEquals("http://127.0.0.1:40173/other", tab2.page?.value)
            assertEquals(callsAfterErr + 1, fake.calls("forwardPreview").size)

            // Closing first tab keeps lease alive; closing second releases it.
            rail.closePreviewTab(ref, tab1.id)
            delay(30)
            assertTrue("lease must stay active while second tab uses port", fake.calls("releasePreview").isEmpty())
            rail.closePreviewTab(ref, tab2.id)
            delay(30)
            assertEquals(1, fake.calls("releasePreview").size)

            // 4. Stale lease dropped if tab closes while forwardPreview is awaiting.
            val gate = CompletableDeferred<Unit>()
            fake.forwardPreviewGate = gate
            rail.openPreview(ref, "127.0.0.1:3000", reveal = true)
            delay(30)
            val tab3 = requireNotNull(rail.state.value.previews[ref]?.selected)
            rail.closePreviewTab(ref, tab3.id)
            gate.complete(Unit)
            fake.forwardPreviewGate = null
            delay(40)
            // Either cancelled before returning or released immediately after return; active cache must be empty.
            assertTrue(rail.state.value.previews[ref]?.tabs.orEmpty().isEmpty())

            // 5. Real suspension after grace (`onP2pSuspended`) clears lease and re-acquires automatically on reconnect;
            //    short background within grace keeps the lease without re-acquiring.
            rail.openPreview(ref, "http://localhost:5173/live", reveal = true)
            delay(40)
            val liveTab = requireNotNull(rail.state.value.previews[ref]?.selected)
            val beforeUrl = liveTab.page?.value
            val forwardsBeforeBg = fake.calls("forwardPreview").size
            rail.onAppActiveChanged(false)
            rail.onAppActiveChanged(true)
            delay(30)
            assertEquals("within grace must keep lease without re-acquiring", forwardsBeforeBg, fake.calls("forwardPreview").size)
            assertEquals(beforeUrl, rail.state.value.previews[ref]?.selected?.page?.value)

            // Real suspension clears lease & resets tab to Loading; returning to foreground + connected re-acquires!
            rail.onAppActiveChanged(false)
            rail.onP2pSuspended()
            assertTrue(rail.state.value.previews[ref]?.selected?.page is LoadState.Loading)
            rail.onAppActiveChanged(true)
            rail.onGatewayConnected("p2p1")
            delay(40)
            assertEquals(forwardsBeforeBg + 1, fake.calls("forwardPreview").size)
            assertNotEquals(beforeUrl, rail.state.value.previews[ref]?.selected?.page?.value)
        }

    /** `core/src/preview_ports.rs`, mirroring hermes-p2p `forward.mjs` `DEFAULT_FORWARD_PORTS`. */
    @Test
    fun aP2pChatFlagsArtifactLinksOutsideTheDefaultForwardedPortsAndHintsTheDefaults() =
        railWithModel(
            directory,
            gateway = railTestGateway("p2p1").copy(
                mode = "p2p",
                endpoint = "",
                p2pServerKey = "11".repeat(32),
                p2pDeviceKeyId = "dev1",
                p2pDevicePublicKey = "22".repeat(32),
            ),
        ) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1", gatewayId = "p2p1", cwd = "/srv/proj")
            val rail = model.chat.rail
            fun link(url: String) = Artifact(ArtifactKind.LINK, url, url, 1.0)
            assertEquals(PreviewLinkAccess.Openable, rail.artifactLinkAccess(ref, link("http://127.0.0.1:3000/")))
            assertEquals("Vite's 5173 is a default", PreviewLinkAccess.Openable, rail.artifactLinkAccess(ref, link("http://localhost:5173")))
            assertEquals(PreviewLinkAccess.P2pNotForwardedByDefault(9000u), rail.artifactLinkAccess(ref, link("http://localhost:9000/")))
            assertEquals(PreviewLinkAccess.P2pNotForwardedByDefault(8642u), rail.artifactLinkAccess(ref, link("http://127.0.0.1:8642")))
            assertEquals(PreviewLinkAccess.NotLoopbackWeb, rail.artifactLinkAccess(ref, link("https://example.com/docs")))
            assertNull(rail.artifactLinkAccess(ref, Artifact(ArtifactKind.FILE, "/srv/proj/index.html", "index.html", 1.0)))
            assertEquals(
                "P2P forwards dev servers on 1313, 3000–3299, 4000–4999, 5000–5199, 5500–5599, 6006, 7860, " +
                    "8000–8099, 8501, 8888–8890 by default",
                rail.previewAddressHint(ref),
            )
        }

    @Test
    fun aGatewaysOwnPortIsNeverOfferedForPreviewAndADirectChatGetsNoP2pHint() =
        railWithModel(directory) { _, fake, model ->
            // `railTestGateway` dials ws://127.0.0.1:1, so loopback port 1 is the gateway's own.
            val ref = railOpenSession(model, fake, "s1")
            val rail = model.chat.rail
            val own = Artifact(ArtifactKind.LINK, "http://127.0.0.1:1/api/status", "status", 1.0)
            val dev = Artifact(ArtifactKind.LINK, "http://localhost:9000", "localhost:9000", 1.0)
            assertEquals(PreviewLinkAccess.GatewayReserved, rail.artifactLinkAccess(ref, own))
            assertEquals("only a P2P chat is flagged", PreviewLinkAccess.Openable, rail.artifactLinkAccess(ref, dev))
            assertNull(rail.previewAddressHint(ref))

            rail.openArtifact(rail.railTarget(ref)!!, own)
            delay(20)
            assertNull("no Preview tab for the gateway's own port", rail.state.value.previews[ref]?.selected)
            assertEquals(WorkspaceRailController.RESERVED_GATEWAY_PORT_REASON, model.chat.lastNotice.value)
        }

    @Test
    fun p2pPreviewReacquiresThroughForegroundAndReconnectAndRewritesAddress() =
        railWithModel(
            directory,
            gateway = railTestGateway("p2p1").copy(
                mode = "p2p",
                endpoint = "",
                p2pServerKey = "11".repeat(32),
                p2pDeviceKeyId = "dev1",
                p2pDevicePublicKey = "22".repeat(32),
            ),
            p2pBackgroundGraceMs = 0L,
        ) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1", gatewayId = "p2p1", cwd = "/srv/proj")
            val rail = model.chat.rail
            rail.openPreview(ref, "http://localhost:5173/app", reveal = true)
            delay(40)
            val tab = requireNotNull(rail.state.value.previews[ref]?.selected)
            val firstUrl = tab.page?.value
            assertEquals("http://127.0.0.1:40173/app", firstUrl)

            // onPreviewPageFinished maps the ephemeral local origin back to the logical origin.
            rail.onPreviewPageFinished(ref, tab.id, "http://127.0.0.1:40173/settings?tab=2")
            assertEquals("http://localhost:5173/settings?tab=2", rail.state.value.previews[ref]?.selected?.displayAddress)

            // Real onBackground()/onForeground() suspends, moves to Reconnecting before appActive, and re-acquires after appForegrounded().
            model.onBackground()
            delay(40)
            assertTrue(rail.state.value.previews[ref]?.selected?.page is LoadState.Loading)
            model.onForeground()
            delay(80)
            assertEquals(2, fake.calls("forwardPreview").size)
            assertTrue(fake.calls.indexOf("appForegrounded") < fake.calls.lastIndexOf("forwardPreview p2p1 5173"))
            val secondUrl = rail.state.value.previews[ref]?.selected?.page?.value
            assertNotNull(secondUrl)
            assertNotEquals(firstUrl, secondUrl)

            // Reconnecting -> Connected resets to Loading (never stuck on Failed) and re-acquires automatically.
            fake.emitConnection("p2p1", tech.route.angelos.android.core.ConnectionStatus.Reconnecting(1u, 1000u, "lost"))
            delay(40)
            assertTrue(rail.state.value.previews[ref]?.selected?.page is LoadState.Loading)
            fake.emitConnection("p2p1", tech.route.angelos.android.core.ConnectionStatus.Connected)
            delay(60)
            assertEquals(3, fake.calls("forwardPreview").size)
            assertNotEquals(secondUrl, rail.state.value.previews[ref]?.selected?.page?.value)
        }
}
