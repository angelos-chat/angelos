package tech.route.angelos.android.platform

import android.content.ClipData
import android.content.ComponentName
import android.content.ContentProvider
import android.content.ContentValues
import android.content.Intent
import android.content.pm.ActivityInfo
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.content.pm.ProviderInfo
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.os.Process
import android.provider.OpenableColumns
import androidx.test.core.app.ApplicationProvider
import tech.route.angelos.android.HermesApplication
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.ShareTargetActivity
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.asCoroutineDispatcher
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class ShareTargetActivityTest {
    @get:Rule
    val externalTemp = TemporaryFolder()

    private val app: HermesApplication
        get() = ApplicationProvider.getApplicationContext()

    @Before
    fun setUp() {
        app.shareInbox.discard()
        ShareTargetActivity.ioDispatcher = Dispatchers.Unconfined
        ShareTargetActivity.mainDispatcher = Dispatchers.Unconfined
        val info = ProviderInfo().apply {
            authority = TestShareProvider.AUTHORITY
            packageName = "com.example.external"
            applicationInfo = ApplicationInfo().apply {
                packageName = "com.example.external"
                uid = Process.myUid() + 100
            }
            exported = false
        }
        Robolectric.buildContentProvider(TestShareProvider::class.java).create(info)
        TestShareProvider.reset()
    }

    @After
    fun tearDown() {
        ShareTargetActivity.ioDispatcher = Dispatchers.IO
        ShareTargetActivity.mainDispatcher = Dispatchers.Main.immediate
    }

    @Test
    fun manifestDeclaresExportedEphemeralShareTargetWithoutShortcuts() {
        val pm = app.packageManager
        val info = pm.getActivityInfo(
            ComponentName(app, ShareTargetActivity::class.java),
            PackageManager.GET_META_DATA,
        )
        assertTrue("ShareTargetActivity must be exported", info.exported)
        assertEquals("", info.taskAffinity.orEmpty())
        assertTrue((info.flags and ActivityInfo.FLAG_NO_HISTORY) != 0)
        assertTrue((info.flags and ActivityInfo.FLAG_EXCLUDE_FROM_RECENTS) != 0)
        assertNull(
            "No Direct Share ChooserTargetService meta-data allowed",
            info.metaData?.getString("android.service.chooser.chooser_target_service"),
        )
    }

    @Test
    fun sendTextAndSubjectPopulatesInboxLaunchesMainActivityWithoutUrisAndFinishes() {
        val sendIntent = Intent(Intent.ACTION_SEND).apply {
            type = "text/plain"
            putExtra(Intent.EXTRA_SUBJECT, "Euribor desce")
            putExtra(Intent.EXTRA_TEXT, "https://www.publico.pt/economia/euribor")
        }

        val controller = Robolectric.buildActivity(ShareTargetActivity::class.java, sendIntent).create()
        val activity = controller.get()
        assertTrue("Trampoline must finish after staging", activity.isFinishing)

        val pending = app.shareInbox.pending.value
        assertNotNull(pending)
        assertEquals("Link", pending!!.payload.summaryTitle)
        assertEquals(
            "Euribor desce\nhttps://www.publico.pt/economia/euribor",
            pending.payload.composerText,
        )

        val launched = shadowOf(app).nextStartedActivity
        assertNotNull(launched)
        assertEquals(MainActivity::class.java.name, launched.component?.className)
        assertEquals(ShareTargetActivity.ACTION_OPEN_SHARE_INBOX, launched.action)
        assertNull("MainActivity intent must carry no URI", launched.data)
        assertNull("MainActivity intent must carry no clipData", launched.clipData)
    }

    @Test
    fun sendMultipleCopiesValidFilesAndFlagsOversizedWithoutCopying() {
        val smallFile = externalTemp.newFile("small.txt").apply { writeText("hello world") }
        val smallUri = TestShareProvider.register("small", smallFile, "notes.txt", "text/plain", 11L)
        val bigUri = TestShareProvider.register(
            "big",
            smallFile,
            "Gravacao_catalogue.mov",
            "video/quicktime",
            148L * 1024L * 1024L,
        )

        val intent = Intent(Intent.ACTION_SEND_MULTIPLE).apply {
            type = "*/*"
            putParcelableArrayListExtra(Intent.EXTRA_STREAM, arrayListOf(smallUri, bigUri))
        }

        val pending = ShareTargetActivity.extractPendingShare(app, intent)
        assertNotNull(pending)
        val payload = pending!!.payload
        assertTrue(payload.hasSendableContent)
        assertEquals(1u, payload.rejectedCount)
        assertEquals(1, payload.attachments.size)
        assertEquals("notes.txt", payload.attachments[0].filename)
        assertEquals(1, pending.stagedFiles.size)
        assertTrue(pending.stagedFiles.values.first().file.exists())

        val rejected = payload.previewItems.first { it.tooLarge }
        assertEquals("Gravacao_catalogue.mov", rejected.displayName)
        assertEquals("Too large · not added", rejected.rejectedReason)

        pending.discardFiles()
        assertFalse(pending.stagedFiles.values.first().file.exists())
    }

    @Test
    fun refusesFileSchemeUrisInExtraStreamAndClipData() {
        val secretFile = externalTemp.newFile("secret.txt").apply { writeText("top secret") }
        val fileUri = Uri.fromFile(secretFile)

        assertFalse(ShareTargetActivity.isAllowedShareUri(app, fileUri))

        val extraIntent = Intent(Intent.ACTION_SEND).apply {
            type = "text/plain"
            putExtra(Intent.EXTRA_STREAM, fileUri)
        }
        assertNull(ShareTargetActivity.extractPendingShare(app, extraIntent))

        val clipIntent = Intent(Intent.ACTION_SEND).apply {
            type = "text/plain"
            clipData = ClipData.newRawUri("file", fileUri)
        }
        assertNull(ShareTargetActivity.extractPendingShare(app, clipIntent))
    }

    @Test
    fun refusesOwnFileProviderAndUserIdPrefixedContentUris() {
        val ownDirect = Uri.parse("content://${app.packageName}.files/downloads/secret.pdf")
        val ownUserPrefixed = Uri.parse("content://0@${app.packageName}.files/downloads/secret.pdf")
        val ownUpperCase = Uri.parse("CONTENT://10@${app.packageName}.FILES/shared/secret.pdf")

        assertFalse(ShareTargetActivity.isAllowedShareUri(app, ownDirect))
        assertFalse(ShareTargetActivity.isAllowedShareUri(app, ownUserPrefixed))
        assertFalse(ShareTargetActivity.isAllowedShareUri(app, ownUpperCase))

        val intent = Intent(Intent.ACTION_SEND_MULTIPLE).apply {
            type = "*/*"
            putParcelableArrayListExtra(
                Intent.EXTRA_STREAM,
                arrayListOf(ownDirect, ownUserPrefixed, ownUpperCase),
            )
        }
        assertNull(ShareTargetActivity.extractPendingShare(app, intent))
    }

    @Test
    fun refusesAnyContentProviderResolvedToOwnPackage() {
        val ownAuthority = "com.example.custom.ownprovider"
        val ownInfo = ProviderInfo().apply {
            name = "com.example.CustomOwnProvider"
            authority = ownAuthority
            packageName = app.packageName
            applicationInfo = ApplicationInfo().apply {
                packageName = app.packageName
                uid = Process.myUid()
            }
            exported = false
        }
        shadowOf(app.packageManager).addOrUpdateProvider(ownInfo)

        val uri = Uri.parse("content://$ownAuthority/private/item")
        val prefixed = Uri.parse("content://0@$ownAuthority/private/item")
        assertFalse(ShareTargetActivity.isAllowedShareUri(app, uri))
        assertFalse(ShareTargetActivity.isAllowedShareUri(app, prefixed))
    }

    @Test
    fun refusesStreamResolvingIntoOwnPrivateDirs() {
        val privateFile = File(app.filesDir, "private-secret.txt").apply { writeText("private") }
        val privateUri = TestShareProvider.register("priv", privateFile, "private-secret.txt", "text/plain", 7L)

        val intent = Intent(Intent.ACTION_SEND).apply {
            type = "text/plain"
            putExtra(Intent.EXTRA_STREAM, privateUri)
        }
        assertNull(
            "A stream whose FD resolves into app private dirs must be refused",
            ShareTargetActivity.extractPendingShare(app, intent),
        )
        privateFile.delete()
    }

    @Test
    fun sanitizesUntrustedDisplayNames() {
        assertEquals("passwd", ShareTargetActivity.sanitizeDisplayName("../../etc/passwd", "text/plain", "item-0"))
        assertEquals("baz.pdf", ShareTargetActivity.sanitizeDisplayName("foo\\bar\\baz.pdf", "application/pdf", "item-0"))
        assertEquals("a_b.txt", ShareTargetActivity.sanitizeDisplayName("a..b.txt", "text/plain", "item-0"))
        assertEquals("Note.txt", ShareTargetActivity.sanitizeDisplayName("..", "text/plain", "item-0"))
        assertEquals("Note.txt", ShareTargetActivity.sanitizeDisplayName("../..", "text/plain", "item-0"))
        assertEquals("clean.txt", ShareTargetActivity.sanitizeDisplayName("cl\u0000ea\nn.txt", "text/plain", "item-0"))
    }

    @Test
    fun enforcesStreamingSizeLimitWhenProviderReportsZeroOrSmallerSize() {
        val oversizedFile = externalTemp.newFile("lying-size.bin").apply {
            writeBytes(ByteArray(256) { 0x42 })
        }
        // Provider lies and reports OpenableColumns.SIZE = 0 while streaming 256 bytes (> 100 limit).
        val lyingUri = TestShareProvider.register("lying", oversizedFile, "lying.bin", "application/octet-stream", 0L)
        val intent = Intent(Intent.ACTION_SEND).apply {
            type = "application/octet-stream"
            putExtra(Intent.EXTRA_STREAM, lyingUri)
        }

        val pending = ShareTargetActivity.extractPendingShare(app, intent, maxBytes = 100L)
        assertNotNull(pending)
        val payload = pending!!.payload
        assertFalse("Oversized stream must not be sendable", payload.hasSendableContent)
        assertEquals(1u, payload.rejectedCount)
        assertTrue("Oversized stream must not appear in attachments", payload.attachments.isEmpty())
        assertTrue("Oversized stream must not remain staged on disk", pending.stagedFiles.isEmpty())
        val preview = payload.previewItems.single()
        assertTrue(preview.tooLarge)
        assertEquals("Too large · not added", preview.rejectedReason)
        pending.discardFiles()
    }

    @Test
    fun copiesFileExactlyAtSizeLimit() {
        val file = externalTemp.newFile("large.zip")
        java.io.RandomAccessFile(file, "rw").use { it.setLength(1024L) }
        val uri = TestShareProvider.register("large", file, "large.zip", "application/zip", file.length())
        val intent = Intent(Intent.ACTION_SEND).apply {
            type = "application/zip"
            putExtra(Intent.EXTRA_STREAM, uri)
        }
        val pending = requireNotNull(ShareTargetActivity.extractPendingShare(app, intent, maxBytes = file.length()))
        assertEquals(file.length(), pending.stagedFiles.values.single().file.length())
        pending.discardFiles()
    }

    @Test
    fun copiesStreamsOffMainThreadBeforeFinishing() {
        val mainThread = Thread.currentThread()
        val ioThreadRef = AtomicReference<Thread>()
        val finishedLatch = CountDownLatch(1)
        val bgExecutor = Executors.newSingleThreadExecutor { runnable ->
            Thread {
                ioThreadRef.set(Thread.currentThread())
                runnable.run()
            }.apply { name = "share-test-io" }
        }
        try {
            ShareTargetActivity.ioDispatcher = bgExecutor.asCoroutineDispatcher()
            ShareTargetActivity.mainDispatcher = Dispatchers.Unconfined

            val file = externalTemp.newFile("bg.txt").apply { writeText("background") }
            val uri = TestShareProvider.register("bg", file, "bg.txt", "text/plain", 10L)
            val intent = Intent(Intent.ACTION_SEND).apply {
                type = "text/plain"
                putExtra(Intent.EXTRA_STREAM, uri)
            }

            val controller = Robolectric.buildActivity(ShareTargetActivity::class.java, intent).create()
            val activity = controller.get()
            val content = activity.findViewById<android.view.ViewGroup>(android.R.id.content)
            assertEquals("Preparing…", (content.getChildAt(0) as android.widget.TextView).text)
            // Wait briefly for the IO coroutine to submit and finish.
            val deadline = System.currentTimeMillis() + 5_000L
            while (!activity.isFinishing && System.currentTimeMillis() < deadline) {
                Thread.sleep(10)
            }
            if (activity.isFinishing) finishedLatch.countDown()

            assertTrue("Activity should finish after IO copy", finishedLatch.await(1, TimeUnit.SECONDS))
            assertNotNull("IO thread should have executed extraction", ioThreadRef.get())
            assertNotEquals("Extraction must not run on the main thread", mainThread, ioThreadRef.get())
            assertNotNull("Pending share should be populated", app.shareInbox.pending.value)
            app.shareInbox.discard()
        } finally {
            bgExecutor.shutdownNow()
        }
    }
}

class TestShareProvider : ContentProvider() {
    data class Entry(
        val file: File,
        val displayName: String,
        val mime: String,
        val size: Long,
    )

    override fun onCreate(): Boolean = true

    override fun query(
        uri: Uri,
        projection: Array<out String>?,
        selection: String?,
        selectionArgs: Array<out String>?,
        sortOrder: String?,
    ): Cursor? {
        val entry = entries[uri.lastPathSegment] ?: return null
        val cursor = MatrixCursor(arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE))
        cursor.addRow(arrayOf<Any>(entry.displayName, entry.size))
        return cursor
    }

    override fun getType(uri: Uri): String? = entries[uri.lastPathSegment]?.mime

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor? {
        val entry = entries[uri.lastPathSegment] ?: return null
        return ParcelFileDescriptor.open(entry.file, ParcelFileDescriptor.MODE_READ_ONLY)
    }

    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int = 0
    override fun update(uri: Uri, values: ContentValues?, selection: String?, selectionArgs: Array<out String>?): Int = 0

    companion object {
        const val AUTHORITY = "com.example.external.shareprovider"
        private val entries = mutableMapOf<String, Entry>()

        fun reset() {
            entries.clear()
        }

        fun register(key: String, file: File, name: String, mime: String, size: Long): Uri {
            entries[key] = Entry(file, name, mime, size)
            return Uri.parse("content://$AUTHORITY/$key")
        }
    }
}
