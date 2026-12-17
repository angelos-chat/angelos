package tech.route.angelos.android.model

import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.MessageFile
import tech.route.angelos.android.core.MessageFileKind
import tech.route.angelos.android.core.MessageFileReference
import java.io.File
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/** JVM port of the message-file model (`HermesAppModel+MessageFiles.swift`). */
class MessageFilesTest {
    @get:Rule
    val directory = TemporaryFolder()

    private val chart = MessageFile("/srv/out/chart.png", "chart.png", MessageFileKind.IMAGE)
    private val report = MessageFile("/srv/out/report.pdf", "report.pdf", MessageFileKind.DOCUMENT)
    private val plan = MessageFile("/srv/out/plan.md", "plan.md", MessageFileKind.DOCUMENT)

    private class Saver : FileSaver {
        val saved = mutableListOf<Triple<ByteArray, String, String>>()
        var askedForLargeFiles = 0
        var cancelledDownloads = 0
        override suspend fun save(data: ByteArray, suggestedName: String, contentType: String): FileSaveOutcome {
            saved += Triple(data, suggestedName, contentType)
            return FileSaveOutcome.Saved("content://saved/$suggestedName")
        }

        override suspend fun saveFile(suggestedName: String, contentType: String, produce: suspend () -> File): FileSaveOutcome {
            askedForLargeFiles += 1
            val file = try {
                produce()
            } catch (e: CancellationException) {
                cancelledDownloads += 1
                throw e
            }
            return save(file.readBytes(), suggestedName, contentType)
        }
    }

    private class Sharer(override val folder: File) : FileSharer {
        val shared = mutableListOf<Triple<File, String, String>>()
        val contents = mutableListOf<ByteArray>()
        override fun share(file: File, displayName: String, contentType: String) {
            shared += Triple(file, displayName, contentType)
            contents += file.readBytes()
        }
    }

    private fun filesUnder(folder: File) = folder.walkTopDown().filter { it.isFile }.toList()

    @Test
    fun aPreviewIsReadOnceAndAFileTheGatewayLostIsGone() = railWithModel(directory) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1")
        val target = SessionTarget(ref, "default", "S1")
        val files = model.chat.messageFiles
        fake.images[chart.path] = byteArrayOf(1, 2, 3)
        fake.files[report.path] = byteArrayOf(4, 5)

        assertArrayEquals(byteArrayOf(1, 2, 3), files.preview(target, chart))
        assertArrayEquals(byteArrayOf(1, 2, 3), files.preview(target, chart))
        assertEquals(listOf("fsReadImage g1 / /srv/out/chart.png"), fake.calls("fsReadImage"))
        // A PDF's first page needs its bytes.
        assertArrayEquals(byteArrayOf(4, 5), files.preview(target, report))
        assertEquals(listOf("fsReadFile g1 / /srv/out/report.pdf"), fake.calls("fsReadFile"))
        // Nothing to preview for other files.
        assertNull(files.preview(target, plan))

        val lost = chart.copy(path = "/srv/out/old.png", name = "old.png")
        assertNull(files.preview(target, lost))
        assertTrue(files.isGone(target, lost))
        assertTrue(files.key(ref, lost.path) in files.gone.value)

        // Any other file is asked about once.
        assertTrue(files.isGone(target, plan))
        assertTrue(files.isGone(target, plan))
        fake.textFiles["/srv/out/kept.md"] = "kept"
        assertFalse(files.isGone(target, plan.copy(path = "/srv/out/kept.md")))
        assertEquals(2, fake.calls("fsReadText").size)
    }

    @Test
    fun aWebAddressOrRelativePathWithoutCwdIsNeverReadAndRelativeWithCwdResolves() = railWithModel(directory) { _, fake, model ->
        // Without a session cwd, relative paths are never read.
        val noCwdRef = railOpenSession(model, fake, "s-nocwd", cwd = null)
        val noCwdTarget = SessionTarget(noCwdRef, "default", "NoCwd")
        val files = model.chat.messageFiles
        val link = MessageFile("https://example.com/a.png", "a.png", MessageFileKind.IMAGE)
        val relative = MessageFile("out/b.png", "b.png", MessageFileKind.IMAGE)
        assertNull(files.preview(noCwdTarget, link))
        assertNull(files.preview(noCwdTarget, relative))
        assertFalse(files.isGone(noCwdTarget, plan.copy(path = "notes/plan.md")))
        assertNull(files.resolvedGatewayPath(noCwdRef, relative))
        assertTrue(listOf("fsReadImage", "fsReadFile", "fsReadText").all { fake.calls(it).isEmpty() })

        // With an absolute session cwd, GatewayRelative resolves against cwd (matching Desktop & iOS).
        val ref = railOpenSession(model, fake, "s1", cwd = "/srv/app")
        val target = SessionTarget(ref, "default", "S1")
        assertEquals("/srv/app/out/b.png", files.resolvedGatewayPath(ref, relative))
        assertTrue(files.isReadable(ref, relative))
        fake.images["/srv/app/out/b.png"] = byteArrayOf(5, 6, 7)
        assertArrayEquals(byteArrayOf(5, 6, 7), files.preview(target, relative))
        assertEquals(listOf("fsReadImage g1 / /srv/app/out/b.png"), fake.calls("fsReadImage"))

        files.launchOpen(target, relative).join()
        assertEquals("/srv/app/out/b.png" to "/", model.chat.rail.state.value.openFile?.path to model.chat.rail.state.value.openFile?.root)

        val saver = Saver()
        model.chat.fileSaver = saver
        fake.files["/srv/app/notes/plan.md"] = "hello".toByteArray()
        files.launchSave(target, MessageFile("notes/plan.md", "plan.md", MessageFileKind.DOCUMENT)).join()
        assertEquals("hello", String(saver.saved.single().first))

        // Traversal outside cwd stays unsafe even when cwd is present.
        assertNull(files.resolvedGatewayPath(ref, MessageFile("../secret.png", "secret.png", MessageFileKind.IMAGE)))
    }

    @Test
    fun saveCopiesTheFileWhereTheUserPicksAndNeverAGoneOne() = railWithModel(directory) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1")
        val target = SessionTarget(ref, "default", "S1")
        val files = model.chat.messageFiles
        val saver = Saver()
        model.chat.fileSaver = saver
        fake.files[report.path] = byteArrayOf(7, 8, 9)

        files.launchSave(target, report).join()
        assertEquals(1, saver.saved.size)
        assertArrayEquals(byteArrayOf(7, 8, 9), saver.saved.single().first)
        assertEquals("report.pdf" to "application/pdf", saver.saved.single().second to saver.saved.single().third)
        assertEquals("Saved “report.pdf”.", model.chat.lastNotice.value)

        val lost = report.copy(path = "/srv/out/lost.pdf", name = "lost.pdf")
        files.launchSave(target, lost).join()
        assertTrue(files.key(ref, lost.path) in files.gone.value)
        files.launchSave(target, lost).join()
        assertEquals(1, saver.saved.size)
        assertEquals(1, fake.calls("fsReadFile").count { it.endsWith("lost.pdf") })

        // Over the gateway's 16 MB read: no longer refused, it comes through a download instead.
        val downloads = directory.newFolder("downloads")
        model.chat.downloadFolder = downloads
        val huge = "/srv/out/huge.bin"
        fake.textFiles[huge] = ""
        fake.binaryFiles += huge
        fake.textByteSizes[huge] = 30L * 1024 * 1024
        fake.downloads[huge] = byteArrayOf(1, 2, 3, 4)
        files.launchSave(target, MessageFile(huge, "huge.bin", MessageFileKind.DOCUMENT)).join()
        assertEquals(2, saver.saved.size)
        assertArrayEquals(byteArrayOf(1, 2, 3, 4), saver.saved.last().first)
        assertEquals("Saved “huge.bin”.", model.chat.lastNotice.value)
        assertEquals(listOf("fsDownload g1 / $huge"), fake.calls("fsDownload"))
        assertTrue("the download's copy is gone once saved", filesUnder(downloads).isEmpty())
    }

    @Test
    fun aFileKnownToBeOver16MbIsDownloadedNotRead() = railWithModel(directory) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1")
        val target = SessionTarget(ref, "default", "S1")
        val files = model.chat.messageFiles
        val saver = Saver()
        model.chat.fileSaver = saver
        val downloads = directory.newFolder("downloads")
        model.chat.downloadFolder = downloads
        val iso = MessageFile("/srv/out/disk.iso", "disk.iso", MessageFileKind.DOCUMENT)
        fake.textFiles[iso.path] = ""
        fake.binaryFiles += iso.path
        fake.textByteSizes[iso.path] = 40L * 1024 * 1024
        fake.downloads[iso.path] = byteArrayOf(9, 9, 9)

        // The card's one text read tells the size.
        assertFalse(files.isGone(target, iso))
        files.launchSave(target, iso).join()
        assertTrue(fake.calls("fsReadFile").isEmpty())
        assertEquals(listOf("fsDownload g1 / ${iso.path}"), fake.calls("fsDownload"))
        assertEquals(1, saver.askedForLargeFiles)
        assertArrayEquals(byteArrayOf(9, 9, 9), saver.saved.single().first)
        assertEquals("disk.iso" to "application/octet-stream", saver.saved.single().second to saver.saved.single().third)
        assertTrue(files.transfers.value.isEmpty())

        // The viewer knows the size of what it shows, too.
        val log = "/srv/app/big.log"
        fake.textFiles[log] = "first lines"
        fake.textByteSizes[log] = 20L * 1024 * 1024
        fake.downloads[log] = "all of it".toByteArray()
        model.chat.rail.openFile(target, log, root = "/")
        val open = model.chat.rail.state.first { it.openFile?.content is LoadState.Loaded }.openFile!!
        files.launchSave(open).join()
        assertTrue(fake.calls("fsReadFile").isEmpty())
        assertEquals("all of it", String(saver.saved.last().first))
        assertTrue(filesUnder(downloads).isEmpty())
    }

    @Test
    fun aDownloadShowsItsProgressAndCancelDeletesWhatWasWritten() = railWithModel(directory) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1")
        val target = SessionTarget(ref, "default", "S1")
        val files = model.chat.messageFiles
        val saver = Saver()
        model.chat.fileSaver = saver
        val downloads = directory.newFolder("downloads")
        model.chat.downloadFolder = downloads
        val video = MessageFile("/srv/out/talk.mp4", "talk.mp4", MessageFileKind.VIDEO)
        fake.textFiles[video.path] = ""
        fake.textByteSizes[video.path] = 32L * 1024 * 1024
        fake.downloads[video.path] = ByteArray(64 * 1024) { 7 }
        val gate = CompletableDeferred<Unit>()
        fake.downloadGate = gate

        val job = files.launchSave(target, video)
        val key = files.key(ref, video.path)
        val transfer = files.transfers.first { (it[key]?.written ?: 0L) > 0L }.getValue(key)
        assertEquals("talk.mp4", transfer.name)
        assertEquals(32L * 1024 * 1024, transfer.expected)
        assertTrue("the half written is on disk", filesUnder(downloads).any { it.name == ".talk.mp4.download" && it.length() == 32L * 1024 })
        // Saving it again while it is on its way does nothing.
        files.launchSave(target, video).join()
        assertEquals(1, fake.calls("fsDownload").size)

        files.cancelTransfer(key)
        job.join()
        assertTrue("cancel deletes the partial file", filesUnder(downloads).isEmpty())
        assertTrue(files.transfers.value.isEmpty())
        assertEquals(1, saver.cancelledDownloads)
        assertTrue(saver.saved.isEmpty())
        assertNull("a cancel is not an error", model.chat.lastError.value)
        gate.complete(Unit)
    }

    @Test
    fun aFileTooLargeOrWithoutRoomIsRefusedBeforeAnythingIsDownloaded() = railWithModel(directory) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1")
        val target = SessionTarget(ref, "default", "S1")
        val files = model.chat.messageFiles
        val saver = Saver()
        model.chat.fileSaver = saver
        model.chat.downloadFolder = directory.newFolder("downloads")
        val dump = MessageFile("/srv/out/dump.tar", "dump.tar", MessageFileKind.DOCUMENT)
        fake.textFiles[dump.path] = ""
        fake.textByteSizes[dump.path] = 600L * 1024 * 1024
        fake.downloads[dump.path] = byteArrayOf(1)

        files.isGone(target, dump)
        files.launchSave(target, dump).join()
        assertEquals("Could not save “dump.tar”: it is larger than 512 MB, the most this app downloads.", model.chat.lastError.value)

        fake.textByteSizes[dump.path] = 40L * 1024 * 1024
        files.forget()
        files.freeSpace = { 10L * 1024 * 1024 }
        files.isGone(target, dump)
        files.launchSave(target, dump).join()
        assertEquals("Could not save “dump.tar”: there is not enough free space on this device.", model.chat.lastError.value)
        assertTrue(fake.calls("fsDownload").isEmpty())
        assertEquals(0, saver.askedForLargeFiles)
    }

    @Test
    fun shareHandsACopyFromTheSharedFolderAndDeletesItAfterAWhile() = railWithModel(directory) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1")
        val target = SessionTarget(ref, "default", "S1")
        val files = model.chat.messageFiles
        val shared = directory.newFolder("shared")
        val downloads = directory.newFolder("downloads")
        val sharer = Sharer(shared)
        model.chat.fileSharer = sharer
        model.chat.downloadFolder = downloads
        files.shareTtlMs = 60_000
        fake.files[report.path] = byteArrayOf(4, 5, 6)

        files.launchShare(target, report).join()
        val (file, name, type) = sharer.shared.single()
        assertEquals("report.pdf" to "application/pdf", name to type)
        assertEquals("report.pdf", file.name)
        assertEquals("only the shared folder is ever offered", shared.canonicalFile, file.canonicalFile.parentFile.parentFile)
        assertArrayEquals(byteArrayOf(4, 5, 6), sharer.contents.single())

        // A large one is downloaded first, then moved into the shared folder.
        val iso = MessageFile("/srv/out/disk.iso", "disk.iso", MessageFileKind.DOCUMENT)
        fake.textFiles[iso.path] = ""
        fake.textByteSizes[iso.path] = 40L * 1024 * 1024
        fake.downloads[iso.path] = byteArrayOf(8, 8)
        files.isGone(target, iso)
        files.shareTtlMs = 50
        files.launchShare(target, iso).join()
        assertEquals("disk.iso", sharer.shared.last().first.name)
        assertArrayEquals(byteArrayOf(8, 8), sharer.contents.last())
        assertTrue(filesUnder(downloads).isEmpty())
        // Each copy goes once its time is up (and the app clears the folder at launch).
        repeat(400) { if (filesUnder(shared).size > 1) delay(5) }
        assertEquals(listOf("report.pdf"), filesUnder(shared).map { it.name })
    }

    @Test
    fun openingShowsTheViewerOrAWebAddressInThePreviewPane() = railWithModel(directory) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1")
        val target = SessionTarget(ref, "default", "S1")
        fake.images[chart.path] = byteArrayOf(1)
        model.chat.messageFiles.launchOpen(target, chart).join()
        val open = model.chat.rail.state.value.openFile
        assertEquals(chart.path to "/", open?.path to open?.root)

        model.chat.rail.closeOpenFile()
        model.chat.messageFiles.launchOpen(target, MessageFile("https://example.com/report", "report", MessageFileKind.DOCUMENT)).join()
        // A web address asks first ([TrustedLinks]), then opens in the Preview pane.
        model.chat.trustedLinks.openPending()
        assertNull(model.chat.rail.state.value.openFile)
        assertEquals(listOf("https://example.com/report"), model.chat.rail.state.value.previews[ref]?.tabs?.map { it.source })
    }

    @Test
    fun anAndroidAppOpensAsAnInstallableApp() {
        val apk = "application/vnd.android.package-archive"
        // The JVM's own table does not know .apk, and gateways often say only octet-stream.
        assertEquals(apk, MessageFiles.contentType("", "Angelos-0.1.0-build20.apk"))
        assertEquals(apk, MessageFiles.contentType("application/octet-stream", "App.APK"))
        assertEquals("image/png", MessageFiles.contentType("", "chart.png"))
        assertEquals("text/plain", MessageFiles.contentType("text/plain", "notes.apk.txt"))
        assertEquals("application/octet-stream", MessageFiles.contentType("", "blob.bin9"))
    }

    @Test
    fun adoptsCoreClassificationBlockingFileUrisAndExternalAutoFetches() = railWithModel(directory) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1")
        val target = SessionTarget(ref, "default", "S1")
        val files = model.chat.messageFiles
        val saver = Saver()
        model.chat.fileSaver = saver

        val unsafeRefs = listOf(
            MessageFile("file:///etc/passwd", "passwd", MessageFileKind.DOCUMENT),
            MessageFile("FILE:///Users/me/secret.png", "secret.png", MessageFileKind.IMAGE),
            MessageFile("javascript:alert(1)", "alert", MessageFileKind.DOCUMENT),
            MessageFile("http:///etc/passwd", "bad-url", MessageFileKind.DOCUMENT),
            MessageFile("../secret.png", "secret.png", MessageFileKind.IMAGE),
            MessageFile("~root/.ssh/id_rsa", "id_rsa", MessageFileKind.DOCUMENT),
        )
        for (bad in unsafeRefs) {
            assertEquals(bad.path, MessageFileReference.UNSAFE, bad.reference)
            assertFalse(bad.path, bad.isLink)
            assertFalse(bad.path, bad.isGatewayFile)
            assertEquals(bad.path, false, files.facts(ref, bad).viewable)
            assertNull(bad.path, files.preview(target, bad))
            assertFalse(bad.path, files.isGone(target, bad))
            assertNull(bad.path, files.findDownload(target, bad))
            files.launchOpen(target, bad).join()
            files.launchSave(target, bad).join()
        }
        assertNull("unsafe refs must never open a file", model.chat.rail.state.value.openFile)
        assertTrue("unsafe refs must never open preview", model.chat.rail.state.value.previews[ref]?.tabs.orEmpty().isEmpty())
        assertTrue("unsafe refs must never be saved", saver.saved.isEmpty())

        // External http(s) URLs (including uppercase scheme) are never auto-fetched or saved,
        // and only open in Preview on explicit user action.
        val externalImg = MessageFile("HTTPS://EXAMPLE.COM/pic.png", "pic.png", MessageFileKind.IMAGE)
        assertEquals(MessageFileReference.EXTERNAL_URL, externalImg.reference)
        assertTrue(externalImg.isLink)
        assertFalse(externalImg.isGatewayFile)
        assertNull(files.preview(target, externalImg))
        assertFalse(files.isGone(target, externalImg))
        files.launchSave(target, externalImg).join()
        assertTrue(saver.saved.isEmpty())
        assertTrue(listOf("fsReadImage", "fsReadFile", "fsReadText", "fsDownload").all { fake.calls(it).isEmpty() })

        // A tap asks first; the Preview pane opens once the user says Open.
        files.launchOpen(target, externalImg).join()
        assertTrue(model.chat.rail.state.value.previews[ref]?.tabs.orEmpty().isEmpty())
        model.chat.trustedLinks.openPending()
        assertEquals(listOf("HTTPS://EXAMPLE.COM/pic.png"), model.chat.rail.state.value.previews[ref]?.tabs?.map { it.source })
        assertTrue(listOf("fsReadImage", "fsReadFile", "fsReadText", "fsDownload").all { fake.calls(it).isEmpty() })

        // A web address with a user name never opens, and never asks.
        val withUser = MessageFile("https://user@example.com/pic.png", "user-pic.png", MessageFileKind.IMAGE)
        assertEquals(MessageFileReference.EXTERNAL_URL, withUser.reference)
        files.launchOpen(target, withUser).join()
        assertNull(model.chat.trustedLinks.pending.value)
        assertEquals(1, model.chat.rail.state.value.previews[ref]?.tabs?.size)
        assertTrue(model.chat.lastError.value?.contains("user-pic.png") == true)
    }

    @Test
    fun aLinkOnAP2pGatewayAsksFirstLikeAnyOther() = linkAsksFirstUnlessTrusted(
        railTestGateway("p2p1").copy(
            endpoint = "p2p://abcdef12",
            mode = "p2p",
            p2pServerKey = "a".repeat(64),
            p2pDeviceKeyId = "k1",
        ),
    )

    @Test
    fun aLinkOnADirectGatewayAsksFirstUnlessTrusted() = linkAsksFirstUnlessTrusted(railTestGateway("g1"))

    /** A web address a message names asks before it opens in the Preview pane, whatever the gateway, unless its site is trusted. */
    private fun linkAsksFirstUnlessTrusted(gateway: GatewayConfig) = railWithModel(directory, gateway = gateway) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1", gatewayId = gateway.id)
        val target = SessionTarget(ref, "default", "S1")
        val files = model.chat.messageFiles
        val links = model.chat.trustedLinks
        fun previews() = model.chat.rail.state.value.previews[ref]?.tabs.orEmpty().map { it.source }
        val link = MessageFile("https://docs.example.com/report", "report", MessageFileKind.DOCUMENT)

        assertEquals(true, files.facts(ref, link).viewable)
        files.launchOpen(target, link).join()
        assertEquals("https://docs.example.com/report", links.pending.value?.url)
        assertTrue("A link must not open before the user says so", previews().isEmpty())

        // "Always open links to docs.example.com": it opens, and the site's next link opens at once.
        links.trustPending()
        assertEquals(listOf(link.path), previews())
        assertEquals(listOf("docs.example.com"), links.sites.value)
        val next = MessageFile("https://docs.example.com/next", "next", MessageFileKind.DOCUMENT)
        files.launchOpen(target, next).join()
        assertNull(links.pending.value)
        assertEquals(listOf(link.path, next.path), previews())

        // Removed from the list, its links ask again.
        links.remove("docs.example.com")
        val again = MessageFile("https://docs.example.com/again", "again", MessageFileKind.DOCUMENT)
        files.launchOpen(target, again).join()
        assertEquals(again.path, links.pending.value?.url)
        assertEquals(listOf(link.path, next.path), previews())
        assertTrue(listOf("fsReadImage", "fsReadFile", "fsReadText", "fsDownload").all { fake.calls(it).isEmpty() })
    }

}
