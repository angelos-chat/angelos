package tech.route.angelos.android.ui

import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.foundation.layout.Column
import androidx.compose.ui.graphics.asImageBitmap
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Color
import android.net.Uri
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.core.CreateSessionOptions
import tech.route.angelos.android.core.FsImage
import tech.route.angelos.android.core.FsTextFile
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ChatMessage
import tech.route.angelos.android.model.ChatTranscript
import tech.route.angelos.android.model.FileOpener
import tech.route.angelos.android.model.FileSaveOutcome
import tech.route.angelos.android.model.FileSaver
import tech.route.angelos.android.model.FileSharer
import tech.route.angelos.android.model.PublicDownloads
import tech.route.angelos.android.model.SentAttachment
import tech.route.angelos.android.model.SessionRef
import tech.route.angelos.android.model.StreamingMessage
import java.io.ByteArrayOutputStream
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class MessageFilesUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    private fun png(width: Int = 40, height: Int = 20): ByteArray = ByteArrayOutputStream().also {
        Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888).apply { eraseColor(Color.RED) }
            .compress(Bitmap.CompressFormat.PNG, 100, it)
    }.toByteArray()

    @Test
    fun tallScreenshotKeepsCaptionBelowFourByFivePicture() {
        val bitmap = Bitmap.createBitmap(824, 1830, Bitmap.Config.ARGB_8888).asImageBitmap()
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent { AngelosTheme {
                    Column {
                        PreviewPicture(bitmap, "824 × 1830")
                        FileCardRow(androidx.compose.ui.res.painterResource(tech.route.angelos.android.R.drawable.ic_chat_image),
                            "screen.png", "PNG · 45 KB", caption = true) {}
                    }
                } }
            })
        }
        val picture = compose.onNodeWithTag("message-file-preview").getUnclippedBoundsInRoot()
        val caption = compose.onNodeWithTag("media-caption").getUnclippedBoundsInRoot()
        assertTrue(kotlin.math.abs((picture.bottom - picture.top).value - (picture.right - picture.left).value * 1.25f) < 1f)
        assertTrue(caption.top >= picture.bottom)
    }

    @Test
    fun landscapePairStaysLandscapeAndSharesOneHeight() {
        val first = tech.route.angelos.android.core.MessageFile(
            path = "/srv/out/r1-chip-states.png",
            name = "r1-chip-states.png",
            kind = tech.route.angelos.android.core.MessageFileKind.IMAGE,
        )
        val second = tech.route.angelos.android.core.MessageFile(
            path = "/srv/out/r2-list.png",
            name = "r2-list.png",
            kind = tech.route.angelos.android.core.MessageFileKind.IMAGE,
        )
        val bytes = mapOf(
            first.path to png(1335, 835),
            second.path to png(1335, 610),
        )
        val actions = TimelineActions(
            files = MessageFileActions(preview = { bytes[it.path] }),
        )
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        androidx.compose.runtime.CompositionLocalProvider(LocalTimelineActions provides actions) {
                            MessageFileList(listOf(first, second))
                        }
                    }
                }
            })
        }
        compose.waitUntil(5_000) {
            compose.onAllNodesWithTag("message-file-preview", useUnmergedTree = true).fetchSemanticsNodes().size == 2
        }
        compose.waitForIdle()
        val previews = compose.onAllNodesWithTag("message-file-preview", useUnmergedTree = true)
        val b0 = previews[0].getUnclippedBoundsInRoot()
        val b1 = previews[1].getUnclippedBoundsInRoot()
        val w0 = (b0.right - b0.left).value
        val h0 = (b0.bottom - b0.top).value
        val w1 = (b1.right - b1.left).value
        val h1 = (b1.bottom - b1.top).value
        assertTrue("first landscape tile must stay landscape, not 4:5 (w=$w0 h=$h0)", w0 > h0)
        assertTrue("second landscape tile must stay landscape, not 4:5 (w=$w1 h=$h1)", w1 > h1)
        assertTrue("pair tiles must share one height (h0=$h0 h1=$h1)", kotlin.math.abs(h0 - h1) < 1f)
    }

    @Test
    fun cachedPairSeedsPairSizesOnFirstComposition() {
        val first = tech.route.angelos.android.core.MessageFile(
            path = "/srv/out/tall.png",
            name = "tall.png",
            kind = tech.route.angelos.android.core.MessageFileKind.IMAGE,
        )
        val second = tech.route.angelos.android.core.MessageFile(
            path = "/srv/out/wide.png",
            name = "wide.png",
            kind = tech.route.angelos.android.core.MessageFileKind.IMAGE,
        )
        val cache = MessagePreviewCache()
        val widthPx = kotlin.math.round(340f * compose.activity.resources.displayMetrics.density).toInt()
        cache["${first.path}@$widthPx"] = MessagePreviewCache.Entry(
            android.graphics.Bitmap.createBitmap(400, 500, android.graphics.Bitmap.Config.ARGB_8888).asImageBitmap(),
            1024,
        )
        cache["${second.path}@$widthPx"] = MessagePreviewCache.Entry(
            android.graphics.Bitmap.createBitmap(1200, 600, android.graphics.Bitmap.Config.ARGB_8888).asImageBitmap(),
            1024,
        )
        val actions = TimelineActions(
            files = MessageFileActions(preview = { error("cached pair must not refetch previews") }),
        )
        compose.mainClock.autoAdvance = false
        try {
            compose.runOnUiThread {
                compose.activity.setContentView(ComposeView(compose.activity).apply {
                    setContent {
                        AngelosTheme {
                            androidx.compose.runtime.CompositionLocalProvider(
                                LocalTimelineActions provides actions,
                                LocalMessagePreviews provides cache,
                            ) {
                                MessageFileList(listOf(first, second))
                            }
                        }
                    }
                })
            }
            val previews = compose.onAllNodesWithTag("message-file-preview", useUnmergedTree = true)
            assertEquals(2, previews.fetchSemanticsNodes().size)
            val b0 = previews[0].getUnclippedBoundsInRoot()
            val b1 = previews[1].getUnclippedBoundsInRoot()
            val h0 = (b0.bottom - b0.top).value
            val h1 = (b1.bottom - b1.top).value
            assertTrue("cached pair must share one height on first frame (h0=$h0 h1=$h1)", kotlin.math.abs(h0 - h1) < 1f)
        } finally {
            compose.mainClock.autoAdvance = true
        }
    }

    @Test
    fun filesInARepliesAreCardsThatOpenInTheViewerAndSaveWithoutShowingTheirPath() {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val gateway = FilesGateway(core)
                gateway.images["/srv/out/chart.png"] = png()
                gateway.files["/srv/out/notes.txt"] = "the notes".toByteArray()
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                val saver = RecordingSaver()
                model.chat.fileSaver = saver
                try {
                    compose.runOnUiThread {
                        compose.activity.setContentView(ComposeView(compose.activity).apply {
                            setContent { AngelosTheme { AngelosApp(model) } }
                        })
                    }
                    compose.waitUntil(5_000) { compose.onAllNodesWithText("No recent sessions").fetchSemanticsNodes().isNotEmpty() }
                    compose.runOnUiThread { model.chat.openSession("g1", "new", "default") }
                    compose.waitUntil(5_000) { compose.onAllNodesWithTag("chat-composer").fetchSemanticsNodes().isNotEmpty() }
                    gateway.emit(SessionEvent.MessageStart("turn"))
                    gateway.emit(SessionEvent.MessageComplete(
                        "Here is the chart.\nMEDIA:/srv/out/chart.png\nMEDIA:/srv/out/notes.txt\nMEDIA:/srv/out/gone.md",
                        "complete", null, null, null, null, null,
                    ))
                    compose.waitUntil(5_000) {
                        compose.onAllNodesWithTag("message-file-preview", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.waitUntil(5_000) { compose.onAllNodesWithText("No longer on the server").fetchSemanticsNodes().isNotEmpty() }

                    // Each file is a card with its name and kind; the bubble never shows where it is.
                    compose.onNodeWithText("Here is the chart.").assertIsDisplayed()
                    compose.onNode(hasContentDescription("Image chart.png")).assertIsDisplayed()
                    compose.onNode(hasContentDescription("File notes.txt")).assertIsDisplayed()
                    assertTrue(compose.onAllNodesWithText("/srv/out", substring = true, useUnmergedTree = true).fetchSemanticsNodes().isEmpty())
                    assertTrue(compose.onAllNodesWithContentDescription("/srv/out", substring = true, useUnmergedTree = true).fetchSemanticsNodes().isEmpty())
                    // The file the gateway lost cannot be saved: it has no menu.
                    assertTrue(compose.onAllNodesWithContentDescription("More actions for gone.md").fetchSemanticsNodes().isEmpty())

                    // Save as… in the card's menu asks where, as Save did.
                    compose.onNodeWithContentDescription("More actions for notes.txt").performClick()
                    compose.onNodeWithText("Save as…").performClick()
                    compose.waitForModel { saver.saved.isNotEmpty() }
                    assertEquals("notes.txt", saver.saved.single().second)
                    assertArrayEquals("the notes".toByteArray(), saver.saved.single().first)

                    // The image opens in the viewer, zoomable, and saves as it was read.
                    compose.onNode(hasContentDescription("Image chart.png")).performClick()
                    compose.waitUntil(5_000) { compose.onAllNodesWithTag("zoomable-image").fetchSemanticsNodes().isNotEmpty() }
                    compose.onNodeWithTag("file-viewer-save").performClick()
                    compose.waitForModel { saver.saved.size == 2 }
                    assertEquals("chart.png" to "image/png", saver.saved.last().second to saver.saved.last().third)
                    // Closing the viewer returns cleanly to the chat timeline.
                    compose.onNodeWithTag("picture-viewer-close").performClick()
                    compose.waitUntil(5_000) { compose.onAllNodesWithTag("picture-viewer").fetchSemanticsNodes().isEmpty() }
                    compose.onNode(hasContentDescription("Image chart.png")).assertIsDisplayed()
                    // Previews and the viewer read through the gateway's `/` root only; nothing else was fetched.
                    assertTrue(gateway.reads.all { it.endsWith("chart.png") || it.endsWith("notes.txt") || it.endsWith("gone.md") })
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    @Test
    fun imageViewerOpensAndClosesCleanlyFromSingleAndTwoUpGridAndWhileDecoding() {
        val first = tech.route.angelos.android.core.MessageFile(
            path = "/srv/out/one.png",
            name = "one.png",
            kind = tech.route.angelos.android.core.MessageFileKind.IMAGE,
        )
        val second = tech.route.angelos.android.core.MessageFile(
            path = "/srv/out/two.png",
            name = "two.png",
            kind = tech.route.angelos.android.core.MessageFileKind.IMAGE,
        )
        val bytes = mapOf(
            first.path to png(800, 500),
            second.path to png(600, 900),
        )
        var gate: CompletableDeferred<Unit>? = null
        val actions = TimelineActions(
            files = MessageFileActions(preview = { file ->
                gate?.await()
                bytes[file.path]
            }),
        )
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        androidx.compose.runtime.CompositionLocalProvider(LocalTimelineActions provides actions) {
                            MessageFileList(listOf(first, second))
                        }
                    }
                }
            })
        }
        compose.waitUntil(5_000) {
            compose.onAllNodesWithTag("message-file-preview", useUnmergedTree = true).fetchSemanticsNodes().size == 2
        }

        // Open first tile from two-up grid, verify viewer shows, close via close button.
        compose.onNode(hasContentDescription("Image one.png")).performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("zoomable-image").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("picture-viewer-close").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("picture-viewer").fetchSemanticsNodes().isEmpty() }

        // Open second tile while viewer preview fetch is suspended, close mid-flight, then release gate.
        val inflight = CompletableDeferred<Unit>()
        gate = inflight
        compose.onNode(hasContentDescription("Image two.png")).performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("picture-viewer").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("picture-viewer-close").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("picture-viewer").fetchSemanticsNodes().isEmpty() }
        inflight.complete(Unit)
        compose.waitForIdle()
        compose.onNode(hasContentDescription("Image two.png")).assertIsDisplayed()
    }

    @Test
    fun fileViewerOverlayClosesCleanlyViaBackAndButtonForImage() = withFilesApp { gateway, model ->
        gateway.images["/srv/out/direct.png"] = png(120, 80)
        val target = tech.route.angelos.android.model.SessionTarget(SessionRef("g1", "new"), "default", "New")
        model.chat.rail.launchOpenFile(target, "/srv/out/direct.png", root = "/")
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("zoomable-image").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithContentDescription("Close file").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("file-viewer-overlay").fetchSemanticsNodes().isEmpty() }

        // Reopen and close via system back (BackHandler).
        model.chat.rail.launchOpenFile(target, "/srv/out/direct.png", root = "/")
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("zoomable-image").fetchSemanticsNodes().isNotEmpty() }
        compose.runOnUiThread { compose.activity.onBackPressedDispatcher.onBackPressed() }
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("file-viewer-overlay").fetchSemanticsNodes().isEmpty() }
    }

    @Test
    fun sampleSizeAndPreviewPictureHandleZeroOrInvalidDimensions() {
        assertEquals(1, sampleSize(0, 100, 300, 300))
        assertEquals(1, sampleSize(100, 0, 300, 300))
        assertEquals(1, sampleSize(100, 100, 0, 300))
        assertEquals(1, sampleSize(100, 100, 300, 0))
        assertEquals(1, sampleSize(-10, -10, -10, -10))

        val bitmap = Bitmap.createBitmap(1, 1, Bitmap.Config.ARGB_8888).asImageBitmap()
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        PreviewPicture(bitmap, null, pairRatio = Float.NaN)
                    }
                }
            })
        }
        compose.onNodeWithTag("message-file-preview").assertIsDisplayed()
    }

    @Test
    fun shareOffersACopyWithAReadGrantAndALargeFileShowsItsDownloadWithCancel() {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val gateway = FilesGateway(core)
                gateway.files["/srv/out/notes.txt"] = "the notes".toByteArray()
                gateway.files["/srv/out/disk.iso"] = ByteArray(8 * 1024) { 1 }
                gateway.sizes["/srv/out/disk.iso"] = 40L * 1024 * 1024
                gateway.binary += "/srv/out/disk.iso"
                gateway.downloadGate = CompletableDeferred()
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                model.chat.fileSaver = RecordingSaver()
                try {
                    compose.runOnUiThread {
                        compose.activity.setContentView(ComposeView(compose.activity).apply {
                            setContent { AngelosTheme { AngelosApp(model) } }
                        })
                    }
                    compose.waitUntil(5_000) { compose.onAllNodesWithText("No recent sessions").fetchSemanticsNodes().isNotEmpty() }
                    compose.runOnUiThread { model.chat.openSession("g1", "new", "default") }
                    compose.waitUntil(5_000) { compose.onAllNodesWithTag("chat-composer").fetchSemanticsNodes().isNotEmpty() }
                    gateway.emit(SessionEvent.MessageStart("turn"))
                    gateway.emit(SessionEvent.MessageComplete("Files.\nMEDIA:/srv/out/notes.txt\nMEDIA:/srv/out/disk.iso", "complete", null, null, null, null, null))
                    compose.waitUntil(5_000) { compose.onAllNodesWithContentDescription("More actions for notes.txt").fetchSemanticsNodes().isNotEmpty() }

                    // Share: the system's share sheet with one content URI from the shared folder, read-only.
                    compose.onNodeWithContentDescription("More actions for notes.txt").performClick()
                    compose.onNodeWithText("Share").performClick()
                    val chooser = compose.waitForStartedActivity()
                    assertEquals(Intent.ACTION_CHOOSER, chooser.action)
                    @Suppress("DEPRECATION")
                    val send = chooser.getParcelableExtra<Intent>(Intent.EXTRA_INTENT)!!
                    assertEquals(Intent.ACTION_SEND, send.action)
                    @Suppress("DEPRECATION")
                    val uri = send.getParcelableExtra<Uri>(Intent.EXTRA_STREAM)!!
                    assertEquals("${compose.activity.packageName}.files", uri.authority)
                    assertTrue(uri.path!!.startsWith("/shared/"))
                    assertTrue(send.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION != 0)
                    assertEquals(0, send.flags and Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
                    val copy = java.io.File(compose.activity.cacheDir, uri.path!!)
                    assertEquals("the notes", copy.readText())

                    // A tap downloads a file over the gateway's 16 MB read to the device, the ring
                    // around its icon showing how far; a second tap cancels. Its card's one text read
                    // tells its size, and that it is not text the viewer shows.
                    compose.waitForModel { gateway.reads.contains("text /srv/out/disk.iso") }
                    compose.onNode(hasContentDescription("File disk.iso")).assert(hasClickLabel("Download disk.iso")).performClick()
                    compose.waitUntil(5_000) { compose.onAllNodesWithTag("message-file-ring", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty() }
                    compose.onNodeWithText("Downloading…", substring = true).assertIsDisplayed()
                    val downloads = java.io.File(compose.activity.filesDir, "downloads")
                    compose.waitForModel { downloads.walkTopDown().any { it.name == ".disk.iso.download" } }
                    compose.onNode(hasContentDescription("File disk.iso", substring = true))
                        .assert(hasClickLabel("Cancel downloading disk.iso")).performClick()
                    compose.waitUntil(5_000) { compose.onAllNodesWithTag("message-file-ring", useUnmergedTree = true).fetchSemanticsNodes().isEmpty() }
                    compose.waitForModel { downloads.walkTopDown().none { it.isFile } }
                    assertTrue(gateway.reads.none { it == "file /srv/out/disk.iso" })
                    compose.onNode(hasContentDescription("File disk.iso")).assert(hasClickLabel("Download disk.iso"))
                } finally {
                    gateway.downloadGate?.complete(Unit)
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    /** A video downloads on a tap, then plays in the chat's own player; Close stops it, and a tap plays it again. */
    @Test
    fun aVideoDownloadsThenPlaysInTheAppAndOpenWithHandsItOn() = withFilesApp { gateway, _ ->
        gateway.files["/srv/out/run.mp4"] = byteArrayOf(0, 0, 0, 24)
        gateway.binary += "/srv/out/run.mp4"
        gateway.emit(SessionEvent.MessageStart("turn"))
        gateway.emit(SessionEvent.MessageComplete("The run.\nMEDIA:/srv/out/run.mp4", "complete", null, null, null, null, null))
        val card = hasContentDescription("Video run.mp4", substring = true)
        compose.waitUntil(5_000) { compose.onAllNodes(card and hasClickLabel("Download run.mp4")).fetchSemanticsNodes().isNotEmpty() }

        // Downloaded on a tap, it plays here: no other app is asked.
        compose.onNode(card).performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("video-player").fetchSemanticsNodes().isNotEmpty() }
        assertTrue(opener.opened.isEmpty())
        // Its name shows on the card and in the player's bar.
        assertEquals(2, compose.onAllNodesWithText("run.mp4", useUnmergedTree = true).fetchSemanticsNodes().size)

        // Close stops it; the card now plays it from the device.
        compose.onNodeWithTag("video-close").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("video-player").fetchSemanticsNodes().isEmpty() }
        compose.waitUntil(5_000) { compose.onAllNodes(card and hasClickLabel("Play run.mp4")).fetchSemanticsNodes().isNotEmpty() }
        compose.onNode(card).performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("video-player").fetchSemanticsNodes().isNotEmpty() }

        // Open with hands it to an app the user picks, and the player closes.
        compose.onNodeWithTag("video-open-with").performClick()
        compose.waitForModel { opener.opened.size == 1 }
        assertEquals("run.mp4", opener.opened.single().second)
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("video-player").fetchSemanticsNodes().isEmpty() }
        assertEquals("read from the gateway once", 1, gateway.reads.count { it.endsWith("/srv/out/run.mp4") && !it.startsWith("text") })
    }

    /**
     * Telegram's way: a tap downloads the file with a ring around its icon and opens it with an
     * app; once downloaded it says so, opens again at once, and its menu saves it to Downloads or
     * deletes the download.
     */
    @Test
    fun aTapDownloadsAFileWithARingThenOpensItAndItsMenuSavesItToDownloadsAndDeletesIt() = withFilesApp { gateway, _ ->
        gateway.files["/srv/out/minutes.docx"] = byteArrayOf(1, 2, 3, 4)
        gateway.binary += "/srv/out/minutes.docx"
        gateway.readGate = CompletableDeferred()
        gateway.emit(SessionEvent.MessageStart("turn"))
        gateway.emit(SessionEvent.MessageComplete("Minutes.\nMEDIA:/srv/out/minutes.docx", "complete", null, null, null, null, null))
        compose.waitForModel { gateway.reads.contains("text /srv/out/minutes.docx") }
        val card = hasContentDescription("File minutes.docx", substring = true)
        compose.waitUntil(5_000) { compose.onAllNodes(card and hasClickLabel("Download minutes.docx")).fetchSemanticsNodes().isNotEmpty() }

        // The ring shows from the tap, before the gateway answers.
        compose.onNode(card).performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("message-file-ring", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty() }
        assertTrue(opener.opened.isEmpty())
        gateway.readGate!!.complete(Unit)

        // Downloaded: it opens with an app, and the card says it is on the device.
        compose.waitForModel { opener.opened.size == 1 }
        val (file, name, type) = opener.opened.single()
        assertEquals("minutes.docx", name)
        assertTrue(type, type.isNotBlank())
        assertArrayEquals(byteArrayOf(1, 2, 3, 4), file.readBytes())
        assertTrue(file.canonicalPath.startsWith(root.canonicalPath))
        compose.waitUntil(5_000) { compose.onAllNodes(card and hasClickLabel("Open minutes.docx")).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("message-file-ring", useUnmergedTree = true).assertDoesNotExist()
        compose.onNode(card).performClick()
        compose.waitForModel { opener.opened.size == 2 }
        assertEquals("opened from the device, not read again", 1, gateway.reads.count { it == "file /srv/out/minutes.docx" })

        // Save to Downloads, from the menu: no picker.
        compose.onNodeWithContentDescription("More actions for minutes.docx").performClick()
        compose.onNodeWithText("Save to Downloads").performClick()
        compose.waitForModel { downloads.saved.isNotEmpty() }
        assertEquals("minutes.docx", downloads.saved.single().second)
        compose.waitUntil(5_000) { compose.onAllNodesWithText("Saved “minutes.docx” to Downloads/Angelos.").fetchSemanticsNodes().isNotEmpty() }

        // Delete download: the card offers to download it again.
        compose.onNodeWithContentDescription("More actions for minutes.docx").performClick()
        compose.onNodeWithText("Delete download").performClick()
        compose.waitUntil(5_000) { compose.onAllNodes(card and hasClickLabel("Download minutes.docx")).fetchSemanticsNodes().isNotEmpty() }
        compose.waitForModel { !file.exists() }
    }

    /**
     * A file downloaded in an earlier run shows as downloaded as soon as its chat shows it, and
     * opens without the gateway; when no app opens its kind, the chat says so and offers Share.
     */
    @Test
    fun aDownloadAlreadyOnTheDeviceShowsOpenAtOnceAndWithNoAppToOpenItOffersShare() = withFilesApp { gateway, model ->
        opener.answer = false
        val folder = requireNotNull(model.chat.messageFiles.downloadFolder(SessionRef("g1", "new"), "/srv/out/data.angelosq"))
        val kept = java.io.File(folder, "data.angelosq").apply { parentFile!!.mkdirs(); writeBytes(byteArrayOf(5, 5)) }
        gateway.binary += "/srv/out/data.angelosq"
        gateway.files["/srv/out/data.angelosq"] = byteArrayOf(5, 5)
        gateway.emit(SessionEvent.MessageStart("turn"))
        gateway.emit(SessionEvent.MessageComplete("Data.\nMEDIA:/srv/out/data.angelosq", "complete", null, null, null, null, null))
        val card = hasContentDescription("File data.angelosq", substring = true)
        compose.waitUntil(5_000) { compose.onAllNodes(card and hasClickLabel("Open data.angelosq")).fetchSemanticsNodes().isNotEmpty() }

        compose.onNode(card).performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("unopenable-file").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("No app on this device can open “data.angelosq”.", substring = true).assertIsDisplayed()
        compose.onNodeWithTag("unopenable-share").performClick()
        compose.waitForModel { sharer.shared.isNotEmpty() }
        assertEquals("the download itself is offered", kept.canonicalFile, sharer.shared.single().first.canonicalFile)
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("unopenable-file").fetchSemanticsNodes().isEmpty() }
        assertTrue("never read from the gateway", gateway.reads.none { it == "file /srv/out/data.angelosq" || it == "download /srv/out/data.angelosq" })
    }

    /**
     * An APK that this app may not hand to the installer (no REQUEST_INSTALL_PACKAGES): the chat says
     * how to install it and offers Save to Downloads, from where the Files app installs it.
     */
    @Test
    fun anApkTheInstallerWillNotTakeOffersSaveToDownloads() = withFilesApp { gateway, model ->
        opener.answer = false
        val folder = requireNotNull(model.chat.messageFiles.downloadFolder(SessionRef("g1", "new"), "/srv/out/app-release.apk"))
        java.io.File(folder, "app-release.apk").apply { parentFile!!.mkdirs(); writeBytes(byteArrayOf(0x50, 0x4b)) }
        gateway.binary += "/srv/out/app-release.apk"
        gateway.files["/srv/out/app-release.apk"] = byteArrayOf(0x50, 0x4b)
        gateway.emit(SessionEvent.MessageStart("turn"))
        gateway.emit(SessionEvent.MessageComplete("Build.\nMEDIA:/srv/out/app-release.apk", "complete", null, null, null, null, null))
        val card = hasContentDescription("File app-release.apk", substring = true)
        compose.waitUntil(5_000) { compose.onAllNodes(card and hasClickLabel("Open app-release.apk")).fetchSemanticsNodes().isNotEmpty() }

        compose.onNode(card).performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("unopenable-file").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("To install “app-release.apk”, save it to Downloads, then open it from the Files app.").assertIsDisplayed()
        assertTrue("no Share for an APK", compose.onAllNodesWithTag("unopenable-share").fetchSemanticsNodes().isEmpty())
        compose.onNodeWithTag("unopenable-save-downloads").performClick()
        compose.waitForModel { downloads.saved.isNotEmpty() }
        assertEquals("app-release.apk", downloads.saved.single().second)
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("unopenable-file").fetchSemanticsNodes().isEmpty() }
        compose.waitUntil(5_000) { compose.onAllNodesWithText("Saved “app-release.apk” to Downloads/Angelos.").fetchSemanticsNodes().isNotEmpty() }
    }

    private val root: java.io.File get() = java.io.File(directory.root, "downloaded")
    private val opener = RecordingOpener()
    private val sharer = RecordingSharer()
    private val downloads = RecordingDownloads()

    /** The app on a gateway of [FilesGateway] with a new chat open, the file seams recorded. */
    private fun withFilesApp(block: (FilesGateway, AppModel) -> Unit) {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val gateway = FilesGateway(core)
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                // Set before the screen: a seam set from outside is left as it is.
                model.chat.downloadsRoot = root
                model.chat.fileOpener = opener
                model.chat.fileSharer = sharer.also { it.folder.mkdirs() }
                model.chat.publicDownloads = downloads
                try {
                    compose.runOnUiThread {
                        compose.activity.setContentView(ComposeView(compose.activity).apply {
                            setContent { AngelosTheme { AngelosApp(model) } }
                        })
                    }
                    compose.waitUntil(5_000) { compose.onAllNodesWithText("No recent sessions").fetchSemanticsNodes().isNotEmpty() }
                    compose.runOnUiThread { model.chat.openSession("g1", "new", "default") }
                    compose.waitUntil(5_000) { compose.onAllNodesWithTag("chat-composer").fetchSemanticsNodes().isNotEmpty() }
                    block(gateway, model)
                } finally {
                    gateway.readGate?.complete(Unit)
                    gateway.downloadGate?.complete(Unit)
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    private fun hasClickLabel(label: String) = SemanticsMatcher("click label is \"$label\"") {
        it.config.getOrNull(SemanticsActions.OnClick)?.label == label
    }

    private class RecordingOpener : FileOpener {
        @Volatile var answer = true
        val opened = CopyOnWriteArrayList<Triple<java.io.File, String, String>>()
        override fun open(file: java.io.File, displayName: String, contentType: String): Boolean {
            opened += Triple(file, displayName, contentType)
            return answer
        }
    }

    private inner class RecordingSharer : FileSharer {
        override val folder: java.io.File get() = java.io.File(directory.root, "shared")
        val shared = CopyOnWriteArrayList<Triple<java.io.File, String, String>>()
        override fun share(file: java.io.File, displayName: String, contentType: String) {
            shared += Triple(file, displayName, contentType)
        }
    }

    private class RecordingDownloads : PublicDownloads {
        val saved = CopyOnWriteArrayList<Triple<ByteArray, String, String>>()
        override suspend fun save(file: java.io.File, displayName: String, contentType: String): String {
            saved += Triple(file.readBytes(), displayName, contentType)
            return "Downloads/Angelos"
        }
    }

    /** The next activity the app started, once it has (the share sheet is started from the model's work). */
    private fun androidx.compose.ui.test.junit4.AndroidComposeTestRule<*, MainActivity>.waitForStartedActivity(): Intent {
        var started: Intent? = null
        waitForModel { (started ?: Shadows.shadowOf(activity).nextStartedActivity?.also { started = it }) != null }
        return started!!
    }

    @Test
    fun aSentImageShowsItsThumbnailAndOtherFilesTheirNameAndType() {
        val photo = directory.newFile("photo.png").apply { writeBytes(png(60, 40)) }
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        FollowingTimeline(
                            streaming = MutableStateFlow(StreamingMessage()),
                            transcript = ChatTranscript(listOf(
                                ChatMessage(
                                    ChatMessage.Role.User, "Look at these",
                                    attachments = listOf("photo.png", "report.pdf"),
                                    sent = listOf(
                                        SentAttachment("photo.png", "image/png", 2_048, preview = photo),
                                        SentAttachment("report.pdf", "application/pdf", 9_000, pages = 3),
                                    ),
                                    id = "u1",
                                ),
                            )),
                            secureInput = null,
                            modifier = Modifier.fillMaxSize(),
                        )
                    }
                }
            })
        }
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("sent-file-preview", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty() }
        compose.onNode(hasContentDescription("Image photo.png")).assertIsDisplayed()
        compose.onNodeWithText("report.pdf").assertIsDisplayed()
        compose.onNodeWithText("PDF · 3 pages").assertIsDisplayed()
    }

    private class RecordingSaver : FileSaver {
        val saved = CopyOnWriteArrayList<Triple<ByteArray, String, String>>()
        override suspend fun save(data: ByteArray, suggestedName: String, contentType: String): FileSaveOutcome {
            saved += Triple(data, suggestedName, contentType)
            return FileSaveOutcome.Saved("content://saved/$suggestedName")
        }
    }

    private class FilesGateway(core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        val images = mutableMapOf<String, ByteArray>()
        val files = mutableMapOf<String, ByteArray>()
        val reads = CopyOnWriteArrayList<String>()

        /** A file's size as its text read tells it, when it is not its bytes' (a large one). */
        val sizes = mutableMapOf<String, Long>()

        /** Files whose text read says they are binary, not text the viewer shows. */
        val binary = mutableSetOf<String>()

        /** Holds a download halfway until completed. */
        @Volatile var downloadGate: CompletableDeferred<Unit>? = null

        /** Holds a file's whole read until completed. */
        @Volatile var readGate: CompletableDeferred<Unit>? = null

        /** As the core does: the body goes to `.name.download` beside [destination], renamed when whole. */
        override suspend fun fsDownload(
            gatewayId: String,
            profile: String?,
            sessionId: String?,
            root: String,
            path: String,
            destination: String,
        ): ULong {
            reads += "download $path"
            val data = files[path] ?: throw HermesException.Rpc(404L, "not found")
            val target = java.io.File(destination)
            val partial = java.io.File(target.parentFile, ".${target.name}.download")
            partial.outputStream().use { out ->
                out.write(data, 0, data.size / 2)
                out.flush()
                downloadGate?.await()
                out.write(data, data.size / 2, data.size - data.size / 2)
            }
            partial.renameTo(target)
            return data.size.toULong()
        }

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override suspend fun connect(gatewayId: String) = Unit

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

        override suspend fun fsReadImage(gatewayId: String, profile: String?, sessionId: String?, root: String, path: String): FsImage {
            reads += "image $path"
            return FsImage(path, "image/png", images[path] ?: throw HermesException.Rpc(404L, "not found"))
        }

        override suspend fun fsReadFile(gatewayId: String, profile: String?, sessionId: String?, root: String, path: String): FsImage {
            reads += "file $path"
            readGate?.await()
            return FsImage(path, "text/plain", files[path] ?: throw HermesException.Rpc(404L, "not found"))
        }

        override suspend fun fsReadText(gatewayId: String, profile: String?, sessionId: String?, root: String, path: String): FsTextFile {
            reads += "text $path"
            val data = files[path] ?: throw HermesException.Rpc(404L, "not found")
            return FsTextFile(path, String(data), "text", "text/plain", (sizes[path] ?: data.size.toLong()).toULong(), false, path in binary)
        }

        fun emit(event: SessionEvent) = listener.onSessionEvent("g1", "new", event)
    }
}
