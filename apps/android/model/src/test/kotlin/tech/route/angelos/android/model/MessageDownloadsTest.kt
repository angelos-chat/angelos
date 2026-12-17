package tech.route.angelos.android.model

import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MessageFile
import tech.route.angelos.android.core.MessageFileKind
import java.io.File
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * Downloads that work like Telegram's (the owner: "a download is made and it shows the opening
 * thing"): a tap downloads a file to the device with a ring and Cancel, then opens it with an app;
 * once downloaded it opens at once, and Save to Downloads puts a copy in the device's Downloads.
 */
class MessageDownloadsTest {
    @get:Rule
    val directory = TemporaryFolder()

    private val archive = MessageFile("/srv/out/archive.zip", "archive.zip", MessageFileKind.DOCUMENT)
    private val report = MessageFile("/srv/out/report.pdf", "report.pdf", MessageFileKind.DOCUMENT)
    private val talk = MessageFile("/srv/out/talk.mp4", "talk.mp4", MessageFileKind.VIDEO)

    private class Opener(var answer: Boolean = true) : FileOpener {
        val opened = mutableListOf<Triple<File, String, String>>()
        override fun open(file: File, displayName: String, contentType: String): Boolean {
            opened += Triple(file, displayName, contentType)
            return answer
        }
    }

    private class Sharer(override val folder: File) : FileSharer {
        val shared = mutableListOf<Triple<File, String, String>>()
        override fun share(file: File, displayName: String, contentType: String) {
            shared += Triple(file, displayName, contentType)
        }
    }

    private class Saver : FileSaver {
        val saved = mutableListOf<Triple<ByteArray, String, String>>()
        override suspend fun save(data: ByteArray, suggestedName: String, contentType: String): FileSaveOutcome {
            saved += Triple(data, suggestedName, contentType)
            return FileSaveOutcome.Saved("content://saved/$suggestedName")
        }
    }

    private class Downloads : PublicDownloads {
        val saved = mutableListOf<Triple<ByteArray, String, String>>()
        override suspend fun save(file: File, displayName: String, contentType: String): String {
            saved += Triple(file.readBytes(), displayName, contentType)
            return "Downloads/Angelos"
        }
    }

    private fun filesUnder(folder: File) = folder.walkTopDown().filter { it.isFile }.toList()

    /** Where [path] of gateway g1 lands: `<root>/<gateway hash>/<path hash>/<name>`. */
    private fun downloadFolder(root: File, path: String) =
        File(File(root, MessageFiles.digest("g1")), MessageFiles.digest(path))

    @Test
    fun aTapDownloadsTheFileThenOpensItAndATapAgainOpensItAtOnce() = railWithModel(directory) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1")
        val target = SessionTarget(ref, "default", "S1")
        val files = model.chat.messageFiles
        val root = directory.newFolder("downloaded")
        val opener = Opener()
        model.chat.downloadsRoot = root
        model.chat.fileOpener = opener
        fake.textFiles[archive.path] = ""
        fake.binaryFiles += archive.path
        fake.textByteSizes[archive.path] = 4
        fake.files[archive.path] = byteArrayOf(1, 2, 3, 4)
        val key = files.key(ref, archive.path)

        // The card's one read tells it is not text the viewer shows, and its size.
        assertFalse(files.isGone(target, archive))
        assertEquals(FileFacts(viewable = false, size = 4), files.facts(ref, archive))
        assertNull("idle: not downloaded", files.findDownload(target, archive))

        files.launchTap(target, archive).join()
        val local = File(downloadFolder(root, archive.path), "archive.zip")
        assertArrayEquals(byteArrayOf(1, 2, 3, 4), local.readBytes())
        assertEquals("done", local, files.downloaded.value.getValue(key).file)
        assertTrue(files.transfers.value.isEmpty())
        assertTrue(files.failed.value.isEmpty())
        assertEquals("only the file itself is on disk, no partial", listOf(local), filesUnder(root))
        // Downloaded on a tap, it opens with an app the user picks.
        assertEquals(Triple(local, "archive.zip", "application/zip"), opener.opened.single())

        files.launchTap(target, archive).join()
        assertEquals(2, opener.opened.size)
        assertEquals("opened from the device, not read again", 1, fake.calls.count { it.startsWith("fsReadFile") })
    }

    @Test
    fun aVideoPlaysInTheChatsPlayerAndOpenWithHandsItToAnotherApp() = railWithModel(directory) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1")
        val target = SessionTarget(ref, "default", "S1")
        val files = model.chat.messageFiles
        val root = directory.newFolder("downloaded")
        val opener = Opener()
        model.chat.downloadsRoot = root
        model.chat.fileOpener = opener
        fake.textFiles[talk.path] = ""
        fake.binaryFiles += talk.path
        fake.files[talk.path] = ByteArray(20) { 3 }

        // Downloaded on a tap, it plays here rather than in another app.
        files.launchTap(target, talk).join()
        val local = File(downloadFolder(root, talk.path), "talk.mp4")
        assertEquals(local, files.playing.value?.file)
        assertTrue(opener.opened.isEmpty())

        // Open with: the player closes and an app the user picks gets it.
        files.launchOpenPlayingElsewhere().join()
        assertNull(files.playing.value)
        assertEquals(Triple(local, "talk.mp4", "video/mp4"), opener.opened.single())

        // Tapped again, it plays from the device; deleting the download closes the player.
        files.launchTap(target, talk).join()
        assertEquals(local, files.playing.value?.file)
        files.launchDeleteDownload(target, talk).join()
        assertNull(files.playing.value)
        assertFalse(local.exists())
    }

    @Test
    fun theRingShowsFromTheTapATapAgainCancelsAndAFailureSaysSo() = railWithModel(directory) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1")
        val target = SessionTarget(ref, "default", "S1")
        val files = model.chat.messageFiles
        val root = directory.newFolder("downloaded")
        model.chat.downloadsRoot = root
        model.chat.fileOpener = Opener()
        fake.textFiles[talk.path] = ""
        fake.textByteSizes[talk.path] = 32L * 1024 * 1024
        fake.downloads[talk.path] = ByteArray(64 * 1024) { 7 }
        fake.downloadGate = CompletableDeferred()
        val key = files.key(ref, talk.path)
        files.isGone(target, talk)

        // Downloading: the ring follows what is written, beside the file's own folder.
        val job = files.launchTap(target, talk)
        val transfer = files.transfers.first { (it[key]?.written ?: 0L) > 0L }.getValue(key)
        assertEquals(32L * 1024 * 1024, transfer.expected)
        val partial = File(downloadFolder(root, talk.path), ".talk.mp4.download")
        assertTrue("the half written is on disk", partial.isFile)
        assertNull("a partial file is not a download", files.downloaded.value[key])

        // Cancelled: a second tap stops it and deletes what was written.
        files.launchTap(target, talk).join()
        job.join()
        assertTrue(filesUnder(root).isEmpty())
        assertTrue(files.transfers.value.isEmpty())
        assertTrue("a cancel is not a failure", files.failed.value.isEmpty())
        assertNull(model.chat.lastError.value)
        assertNull(files.downloaded.value[key])
        fake.downloadGate!!.complete(Unit)

        // Failed: said plainly, nothing left behind, and the card offers it again.
        fake.fail["fsDownload"] = HermesException.Connection("WebSocket protocol error: Connection reset without closing handshake")
        files.launchTap(target, talk).join()
        assertEquals(setOf(key), files.failed.value)
        assertEquals("Could not download “talk.mp4”: the connection to the gateway dropped.", model.chat.lastError.value)
        assertTrue(filesUnder(root).isEmpty())
        assertTrue(files.transfers.value.isEmpty())

        // Tapped again, it downloads.
        fake.fail.remove("fsDownload")
        files.launchTap(target, talk).join()
        assertTrue(files.failed.value.isEmpty())
        assertEquals(64L * 1024, files.downloaded.value.getValue(key).size)
    }

    @Test
    fun aFileTooLargeOrWithoutRoomIsRefusedBeforeAnythingIsWritten() = railWithModel(directory) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1")
        val target = SessionTarget(ref, "default", "S1")
        val files = model.chat.messageFiles
        val root = directory.newFolder("downloaded")
        model.chat.downloadsRoot = root
        val dump = MessageFile("/srv/out/dump.tar", "dump.tar", MessageFileKind.DOCUMENT)
        fake.textFiles[dump.path] = ""
        fake.binaryFiles += dump.path
        fake.textByteSizes[dump.path] = 600L * 1024 * 1024
        files.isGone(target, dump)
        files.launchTap(target, dump).join()
        assertEquals("Could not download “dump.tar”: it is larger than 512 MB, the most this app downloads.", model.chat.lastError.value)

        fake.textByteSizes[dump.path] = 40L * 1024 * 1024
        files.forget()
        files.freeSpace = { 10L * 1024 * 1024 }
        files.isGone(target, dump)
        files.launchTap(target, dump).join()
        assertEquals("Could not download “dump.tar”: there is not enough free space on this device.", model.chat.lastError.value)
        assertTrue(fake.calls.none { it.startsWith("fsDownload") })
        assertTrue(filesUnder(root).isEmpty())
        assertTrue(files.key(ref, dump.path) in files.failed.value)
    }

    @Test
    fun imagesPdfsAndTextStillOpenInTheViewer() = railWithModel(directory) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1")
        val target = SessionTarget(ref, "default", "S1")
        val files = model.chat.messageFiles
        val root = directory.newFolder("downloaded")
        model.chat.downloadsRoot = root
        val opener = Opener()
        model.chat.fileOpener = opener
        val chart = MessageFile("/srv/out/chart.png", "chart.png", MessageFileKind.IMAGE)
        val notes = MessageFile("/srv/out/notes.txt", "notes.txt", MessageFileKind.DOCUMENT)
        fake.images[chart.path] = byteArrayOf(1)
        fake.files[report.path] = byteArrayOf(2)
        fake.textFiles[notes.path] = "# Notes"

        for (file in listOf(chart, report, notes)) {
            files.launchTap(target, file).join()
            assertEquals(file.path, model.chat.rail.state.value.openFile?.path)
            model.chat.rail.closeOpenFile()
        }
        assertTrue(opener.opened.isEmpty())
        assertTrue("nothing was downloaded", filesUnder(root).isEmpty())
    }

    @Test
    fun aRememberedDownloadShowsAsDownloadedWhenTheChatIsOpenedAgain() = railWithModel(directory) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1")
        val target = SessionTarget(ref, "default", "S1")
        val root = directory.newFolder("downloaded")
        model.chat.downloadsRoot = root
        model.chat.fileOpener = Opener()
        fake.textFiles[archive.path] = ""
        fake.binaryFiles += archive.path
        fake.textByteSizes[archive.path] = 4
        fake.files[archive.path] = byteArrayOf(1, 2, 3, 4)
        model.chat.messageFiles.launchTap(target, archive).join()

        // The next run of the app knows nothing in memory: the device's copy is found again.
        val again = MessageFiles(model.chat)
        assertTrue(again.downloaded.value.isEmpty())
        val found = again.findDownload(target, archive)
        assertNotNull(found)
        assertEquals(4L, found!!.size)
        assertEquals(found, again.downloaded.value[again.key(ref, archive.path)])
        // It opens without downloading it again.
        again.launchTap(target, archive).join()
        assertEquals(1, fake.calls.count { it.startsWith("fsReadFile") || it.startsWith("fsDownload") })

        // A half-written file alone is not a download.
        val big = MessageFile("/srv/out/big.bin", "big.bin", MessageFileKind.DOCUMENT)
        File(downloadFolder(root, big.path), ".big.bin.download").apply { parentFile!!.mkdirs(); writeText("half") }
        assertNull(again.findDownload(target, big))

        // The gateway's file changed size since: the old copy goes.
        val third = MessageFiles(model.chat)
        fake.textByteSizes[archive.path] = 9
        third.isGone(target, archive)
        assertNull(third.findDownload(target, archive))
        assertFalse(File(downloadFolder(root, archive.path), "archive.zip").exists())
    }

    @Test
    fun withNoAppToOpenItTheChatSaysSoAndOffersShare() = railWithModel(directory) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1")
        val target = SessionTarget(ref, "default", "S1")
        val files = model.chat.messageFiles
        val root = directory.newFolder("downloaded")
        val sharer = Sharer(directory.newFolder("shared"))
        model.chat.downloadsRoot = root
        model.chat.fileOpener = Opener(answer = false)
        model.chat.fileSharer = sharer
        val odd = MessageFile("/srv/out/data.angelosq", "data.angelosq", MessageFileKind.DOCUMENT)
        fake.textFiles[odd.path] = ""
        fake.binaryFiles += odd.path
        fake.files[odd.path] = byteArrayOf(5, 5)

        files.launchTap(target, odd).join()
        val unopenable = files.unopenable.value
        assertNotNull("no app opens it: the chat says so", unopenable)
        assertEquals("data.angelosq", unopenable!!.name)
        assertEquals("application/octet-stream", unopenable.contentType)

        files.launchShareUnopenable().join()
        assertNull(files.unopenable.value)
        val (shared, name, _) = sharer.shared.single()
        assertEquals("the download itself is offered, not another copy", unopenable.file, shared)
        assertEquals("data.angelosq", name)
        assertTrue(shared.canonicalPath.startsWith(root.canonicalPath))
    }

    @Test
    fun anApkTheInstallerWillNotTakeIsSavedToDownloadsToInstallFromFiles() = railWithModel(directory) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1")
        val target = SessionTarget(ref, "default", "S1")
        val files = model.chat.messageFiles
        val root = directory.newFolder("downloaded")
        val downloads = Downloads()
        model.chat.downloadsRoot = root
        model.chat.publicDownloads = downloads
        // The platform opener says no app opens an APK when the manifest leaves out REQUEST_INSTALL_PACKAGES.
        model.chat.fileOpener = Opener(answer = false)
        val apk = MessageFile("/srv/out/app-release.apk", "app-release.apk", MessageFileKind.DOCUMENT)
        fake.textFiles[apk.path] = ""
        fake.binaryFiles += apk.path
        fake.files[apk.path] = byteArrayOf(0x50, 0x4b, 3, 4)

        files.launchTap(target, apk).join()
        val unopenable = files.unopenable.value
        assertNotNull(unopenable)
        assertTrue("the chat offers Save to Downloads, not Share", unopenable!!.isApk)

        files.launchSaveUnopenableToDownloads().join()
        assertNull(files.unopenable.value)
        val (bytes, name, type) = downloads.saved.single()
        assertArrayEquals(byteArrayOf(0x50, 0x4b, 3, 4), bytes)
        assertEquals("app-release.apk" to MessageFiles.APK, name to type)
        assertEquals("Saved “app-release.apk” to Downloads/Angelos.", model.chat.lastNotice.value)
        assertNull(model.chat.lastError.value)
        assertFalse("a document is not an APK", DownloadedFile(unopenable.file, "notes.txt", 1).isApk)
    }

    @Test
    fun saveToDownloadsWritesThroughTheDevicesDownloadsWithItsNameAndType() = railWithModel(directory) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1")
        val target = SessionTarget(ref, "default", "S1")
        val files = model.chat.messageFiles
        val root = directory.newFolder("downloaded")
        val downloads = Downloads()
        model.chat.downloadsRoot = root
        model.chat.publicDownloads = downloads
        fake.files[report.path] = byteArrayOf(7, 8, 9)

        files.launchSaveToDownloads(target, report).join()
        val (bytes, name, type) = downloads.saved.single()
        assertArrayEquals(byteArrayOf(7, 8, 9), bytes)
        assertEquals("report.pdf" to "application/pdf", name to type)
        assertEquals("Saved “report.pdf” to Downloads/Angelos.", model.chat.lastNotice.value)
        // It is downloaded to the device too, and a second save reads nothing.
        assertNotNull(files.downloaded.value[files.key(ref, report.path)])
        files.launchSaveToDownloads(target, report).join()
        assertEquals(2, downloads.saved.size)
        assertEquals(1, fake.calls.count { it.startsWith("fsReadFile") })
        assertNull(model.chat.lastError.value)
    }

    @Test
    fun saveAsAndShareUseTheDownloadedCopy() = railWithModel(directory) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1")
        val target = SessionTarget(ref, "default", "S1")
        val files = model.chat.messageFiles
        val root = directory.newFolder("downloaded")
        val saver = Saver()
        val sharer = Sharer(directory.newFolder("shared"))
        model.chat.downloadsRoot = root
        model.chat.fileOpener = Opener()
        model.chat.fileSaver = saver
        model.chat.fileSharer = sharer
        fake.textFiles[archive.path] = ""
        fake.binaryFiles += archive.path
        fake.files[archive.path] = byteArrayOf(3, 3, 3)
        files.launchTap(target, archive).join()
        val reads = fake.calls.count { it.startsWith("fsReadFile") }

        files.launchSave(target, archive).join()
        assertArrayEquals(byteArrayOf(3, 3, 3), saver.saved.single().first)
        assertEquals("archive.zip", saver.saved.single().second)
        files.launchShare(target, archive).join()
        assertEquals(files.downloaded.value.getValue(files.key(ref, archive.path)).file, sharer.shared.single().first)
        assertEquals(reads, fake.calls.count { it.startsWith("fsReadFile") })
        assertTrue("the download stays", filesUnder(root).isNotEmpty())
    }

    @Test
    fun aGroupChatsAttachmentDownloadsOnceOpensAndIsFoundAgain() = railWithModel(directory) { _, _, model ->
        val files = model.chat.messageFiles
        val root = directory.newFolder("downloaded")
        val opener = Opener()
        model.chat.downloadsRoot = root
        model.chat.fileOpener = opener
        var reads = 0
        val id = "group:r1/e1/a1"
        val read: suspend () -> ByteArray = {
            reads += 1
            byteArrayOf(4, 2)
        }

        files.launchTapAttachment("g1", id, "minutes.docx", 2, read = read).join()
        val local = File(downloadFolder(root, id), "minutes.docx")
        assertArrayEquals(byteArrayOf(4, 2), local.readBytes())
        assertEquals(local, opener.opened.single().first)
        files.launchTapAttachment("g1", id, "minutes.docx", 2, read = read).join()
        assertEquals("opened from the device the second time", 1, reads)
        assertEquals(2, opener.opened.size)
        assertEquals(local, MessageFiles(model.chat).findAttachment("g1", id, "minutes.docx")?.file)

        // A failed read says so in plain words and leaves nothing.
        val other = "group:r1/e2/a2"
        files.launchTapAttachment("g1", other, "notes.bin", null) { throw HermesException.NotConnected() }.join()
        assertEquals("Could not download “notes.bin”: the connection to the gateway dropped.", model.chat.lastError.value)
        assertTrue(files.attachmentKey("g1", other) in files.failed.value)
        assertFalse(downloadFolder(root, other).exists())
    }

    @Test
    fun deleteClearAndRemovingTheGatewayDeleteTheFiles() = railWithModel(directory) { _, fake, model ->
        val ref = railOpenSession(model, fake, "s1")
        val target = SessionTarget(ref, "default", "S1")
        val files = model.chat.messageFiles
        val root = directory.newFolder("downloaded")
        model.chat.downloadsRoot = root
        model.chat.fileOpener = Opener()
        for (file in listOf(archive, talk)) {
            fake.textFiles[file.path] = ""
            fake.binaryFiles += file.path
        }
        fake.files[archive.path] = ByteArray(10)
        fake.files[talk.path] = ByteArray(20)
        files.launchTap(target, archive).join()
        files.launchTap(target, talk).join()

        // Delete download: that file only.
        files.launchDeleteDownload(target, talk).join()
        assertNull(files.downloaded.value[files.key(ref, talk.path)])
        assertEquals(listOf("archive.zip"), filesUnder(root).map { it.name })

        // Settings ▸ Clear: everything, and it says how much.
        files.launchTap(target, talk).join()
        assertEquals(30L, model.downloadedFilesSize())
        assertEquals(30L, model.clearDownloadedFiles())
        assertTrue(filesUnder(root).isEmpty())
        assertTrue(files.downloaded.value.isEmpty())
        assertEquals(0L, model.downloadedFilesSize())

        // Removing the gateway deletes its folder.
        files.launchTap(target, archive).join()
        val gatewayFolder = File(root, MessageFiles.digest("g1"))
        assertTrue(gatewayFolder.exists())
        model.removeGateway("g1")
        repeat(400) { if (gatewayFolder.exists()) delay(5) }
        assertFalse(gatewayFolder.exists())
        assertTrue(files.downloaded.value.isEmpty())
    }
}
