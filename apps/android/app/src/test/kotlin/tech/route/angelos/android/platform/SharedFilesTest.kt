package tech.route.angelos.android.platform

import android.app.Application
import android.content.ComponentName
import android.content.ContentValues
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.MediaStore
import androidx.core.content.FileProvider
import androidx.test.core.app.ApplicationProvider
import tech.route.angelos.android.R
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.io.OutputStream
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.xmlpull.v1.XmlPullParser

/** What the app shares through its `FileProvider`, and with whom. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class SharedFilesTest {
    private val context: Application
        get() = ApplicationProvider.getApplicationContext()

    /**
     * `FileProvider` keeps an authority's roots for the life of the process, and each Robolectric
     * test has folders of its own: each test resolves them afresh.
     */
    @Before
    fun forgetProviderRoots() {
        FileProvider::class.java.declaredFields
            .filter { java.lang.reflect.Modifier.isStatic(it.modifiers) && Map::class.java.isAssignableFrom(it.type) }
            .forEach { field ->
                field.isAccessible = true
                (field.get(null) as? MutableMap<*, *>)?.clear()
            }
    }

    @Test
    fun theProviderIsPrivateServesOnlyTheSharedAndDownloadsFoldersAndTheShareSheetGrantsReadOnTheOneFile() {
        val info = context.packageManager.getProviderInfo(ComponentName(context, FileProvider::class.java), PackageManager.GET_META_DATA)
        assertEquals("${context.packageName}.files", info.authority)
        assertEquals(SharedFiles.authority(context), info.authority)
        assertFalse("not exported", info.exported)
        assertTrue("temporary grants only", info.grantUriPermissions)

        // file_paths.xml names two roots: cacheDir/shared/ and filesDir/downloads/.
        val roots = mutableListOf<Triple<String, String?, String?>>()
        context.resources.getXml(R.xml.file_paths).use { parser ->
            while (parser.next() != XmlPullParser.END_DOCUMENT) {
                if (parser.eventType == XmlPullParser.START_TAG && parser.name != "paths") {
                    roots += Triple(parser.name, parser.getAttributeValue(null, "name"), parser.getAttributeValue(null, "path"))
                }
            }
        }
        assertEquals(listOf(Triple("cache-path", "shared", "shared/"), Triple("files-path", "downloads", "downloads/")), roots)

        val shared = File(SharedFiles.sharedFolder(context), "a1/report.pdf").apply { parentFile!!.mkdirs(); writeText("x") }
        val uri = FileProvider.getUriForFile(context, SharedFiles.authority(context), shared)
        assertEquals("content", uri.scheme)
        assertEquals("/shared/a1/report.pdf", uri.path)
        val downloaded = File(SharedFiles.downloadsRoot(context), "ab12/cd34/report.pdf").apply { parentFile!!.mkdirs(); writeText("x") }
        assertEquals("/downloads/ab12/cd34/report.pdf", FileProvider.getUriForFile(context, SharedFiles.authority(context), downloaded).path)
        // Nothing else the app keeps: downloads in progress, the chat cache, secrets, files, preferences.
        val outside = listOf(
            File(SharedFiles.downloadFolder(context), "b2/disk.iso"),
            File(context.cacheDir, "chat-attachments/notes.txt"),
            File(context.cacheDir, "shared-not/x"),
            File(context.noBackupFilesDir, "chat-cache/index"),
            File(context.noBackupFilesDir, "secrets/token"),
            File(context.noBackupFilesDir, "downloads/x"),
            File(context.filesDir, "notes.txt"),
            File(context.filesDir, "downloads-not/x"),
            File(context.dataDir, "shared_prefs/talarim.xml"),
        )
        for (file in outside) {
            file.parentFile!!.mkdirs()
            file.writeText("x")
            assertThrows(file.path, IllegalArgumentException::class.java) {
                FileProvider.getUriForFile(context, SharedFiles.authority(context), file)
            }
        }

        // The share sheet: read on that one file, nothing more.
        val file = File(SharedFiles.sharedFolder(context), "c3/chart.png").apply { parentFile!!.mkdirs(); writeBytes(byteArrayOf(1)) }
        val chooser = SharedFiles.shareIntent(context, file, "chart.png", "image/png")
        assertEquals(Intent.ACTION_CHOOSER, chooser.action)
        @Suppress("DEPRECATION")
        val send = chooser.getParcelableExtra<Intent>(Intent.EXTRA_INTENT)!!
        assertEquals(Intent.ACTION_SEND, send.action)
        assertEquals("image/png", send.type)
        @Suppress("DEPRECATION")
        val stream = send.getParcelableExtra<Uri>(Intent.EXTRA_STREAM)!!
        assertEquals(SharedFiles.authority(context), stream.authority)
        assertEquals(stream, send.clipData!!.getItemAt(0).uri)
        for (intent in listOf(send, chooser)) assertReadOnly(intent)
        // The chooser carries the clip, so the grant reaches the app picked in it.
        assertEquals(stream, chooser.clipData!!.getItemAt(0).uri)
    }

    @Test
    fun openingADownloadIsAViewOfItsContentUriReadOnlyThroughTheOpenWithChooser() {
        val file = downloaded("report.pdf")
        val viewer = ComponentName("com.example.viewer", "com.example.viewer.View")
        shadowOf(context.packageManager).addActivityIfNotPresent(viewer)
        shadowOf(context.packageManager).addIntentFilterForActivity(
            viewer,
            IntentFilter(Intent.ACTION_VIEW).apply {
                addCategory(Intent.CATEGORY_DEFAULT)
                addDataType("application/pdf")
            },
        )

        assertTrue(AndroidFileOpener(context, "Open with").open(file, "report.pdf", "application/pdf"))
        val chooser = shadowOf(context).nextStartedActivity
        assertEquals(Intent.ACTION_CHOOSER, chooser.action)
        assertEquals("Open with", chooser.getCharSequenceExtra(Intent.EXTRA_TITLE))
        @Suppress("DEPRECATION")
        val view = chooser.getParcelableExtra<Intent>(Intent.EXTRA_INTENT)!!
        assertEquals(Intent.ACTION_VIEW, view.action)
        assertEquals("application/pdf", view.type)
        val uri = view.data!!
        assertEquals("content", uri.scheme)
        assertEquals(SharedFiles.authority(context), uri.authority)
        assertTrue(uri.path!!.startsWith("/downloads/"))
        assertEquals(uri, view.clipData!!.getItemAt(0).uri)
        assertEquals(uri, chooser.clipData!!.getItemAt(0).uri)
        for (intent in listOf(view, chooser)) assertReadOnly(intent)
        assertTrue("started from the app, not an activity: a task of its own", chooser.flags and Intent.FLAG_ACTIVITY_NEW_TASK != 0)
        assertEquals("the system's chooser, not this app", null, chooser.component)
    }

    @Test
    fun anApkIsNotHandedToAnInstallerThatWouldRefuseIt() {
        val file = downloaded("app.apk")
        val installer = ComponentName("com.android.packageinstaller", "com.android.packageinstaller.InstallStart")
        shadowOf(context.packageManager).addActivityIfNotPresent(installer)
        shadowOf(context.packageManager).addIntentFilterForActivity(
            installer,
            IntentFilter(Intent.ACTION_VIEW).apply {
                addCategory(Intent.CATEGORY_DEFAULT)
                addDataType(SharedFiles.APK_TYPE)
            },
        )

        // The manifest leaves out REQUEST_INSTALL_PACKAGES, so the installer would refuse the file:
        // no app is said to open it, for the chat to offer Share, whatever case the type comes in.
        assertFalse(SharedFiles.mayInstallPackages(context))
        assertFalse(AndroidFileOpener(context, "Open with").open(file, "app.apk", SharedFiles.APK_TYPE))
        assertFalse(AndroidFileOpener(context, "Open with").open(file, "app.apk", "Application/Vnd.Android.Package-Archive"))
        assertNull(shadowOf(context).nextStartedActivity)
    }

    @Test
    fun anAppThisOneCannotSeeStillGetsThePlainViewAndNoAppAtAllIsSaid() {
        val file = downloaded("data.bin")
        // Package visibility hides it: the system resolves the plain intent itself.
        assertTrue(AndroidFileOpener(context, "Open with").open(file, "data.bin", "application/x-angelos-test"))
        val plain = shadowOf(context).nextStartedActivity
        assertEquals(Intent.ACTION_VIEW, plain.action)
        assertEquals("application/x-angelos-test", plain.type)
        assertReadOnly(plain)

        // No app at all opens it: said, for the chat to offer Share.
        shadowOf(context).checkActivities(true)
        assertFalse(AndroidFileOpener(context, "Open with").open(file, "data.bin", "application/x-angelos-test"))
        assertNull(shadowOf(context).nextStartedActivity)
    }

    @Test
    fun saveToDownloadsWritesAPendingEntryInDownloadsAngelosThenPublishesIt() = runBlocking {
        val store = FakeDownloadsStore()
        val file = File(context.cacheDir, "report.pdf").apply { writeBytes(byteArrayOf(1, 2, 3)) }

        assertEquals("Downloads/Angelos", MediaStoreDownloads(store).save(file, "report.pdf", "application/pdf"))
        val inserted = store.inserted.single()
        assertEquals("report.pdf", inserted.getAsString(MediaStore.MediaColumns.DISPLAY_NAME))
        assertEquals("application/pdf", inserted.getAsString(MediaStore.MediaColumns.MIME_TYPE))
        assertEquals("Download/Angelos", inserted.getAsString(MediaStore.MediaColumns.RELATIVE_PATH))
        assertEquals("hidden from other apps while it is written", 1, inserted.getAsInteger(MediaStore.MediaColumns.IS_PENDING))
        assertArrayEquals(byteArrayOf(1, 2, 3), store.written.toByteArray())
        assertEquals(0, store.updated.single().getAsInteger(MediaStore.MediaColumns.IS_PENDING))
        assertTrue(store.deleted.isEmpty())
        // The real store is the device's Downloads collection on its primary storage.
        assertEquals(MediaStore.Downloads.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY), ResolverDownloadsStore.COLLECTION)

        // A copy that fails leaves no half entry behind.
        val failing = FakeDownloadsStore(failWrites = true)
        assertThrows(IOException::class.java) { runBlocking { MediaStoreDownloads(failing).save(file, "report.pdf", "application/pdf") } }
        assertEquals(listOf(FakeDownloadsStore.ENTRY), failing.deleted)
        assertTrue(failing.updated.isEmpty())
    }

    @Test
    fun launchEmptiesTheSharedAndDownloadFoldersKeepsDownloadsAndDropsTheirHalfWrittenFiles() {
        val shared = File(SharedFiles.sharedFolder(context), "d4/old.pdf").apply { parentFile!!.mkdirs(); writeText("old") }
        val partial = File(SharedFiles.downloadFolder(context), "e5/.big.bin.download").apply { parentFile!!.mkdirs(); writeText("half") }
        val attachment = File(context.cacheDir, "chat-attachments/keep.txt").apply { parentFile!!.mkdirs(); writeText("keep") }
        val kept = File(context.filesDir, "keep.txt").apply { writeText("keep") }
        val download = downloaded("report.pdf")
        val halfDownload = File(SharedFiles.downloadsRoot(context), "ab12/ff00/.disk.iso.download")
            .apply { parentFile!!.mkdirs(); writeText("half") }

        SharedFiles.clearStale(context)

        assertFalse(shared.exists())
        assertFalse(partial.exists())
        assertFalse(SharedFiles.sharedFolder(context).exists())
        assertFalse(SharedFiles.downloadFolder(context).exists())
        assertTrue(attachment.exists())
        assertTrue(kept.exists())
        assertTrue("a download stays", download.exists())
        assertFalse("what the last run left half written goes", halfDownload.exists())
        assertFalse(halfDownload.parentFile!!.exists())
        // The cache folders are never part of a backup, and nothing is backed up (allowBackup is off).
        assertTrue(SharedFiles.sharedFolder(context).canonicalPath.startsWith(context.cacheDir.canonicalPath))
        assertTrue(SharedFiles.downloadFolder(context).canonicalPath.startsWith(context.cacheDir.canonicalPath))
        assertTrue(SharedFiles.downloadsRoot(context).canonicalPath.startsWith(context.filesDir.canonicalPath))
    }

    /** A download as the model lays it out: `<gateway hash>/<path hash>/<name>`. */
    private fun downloaded(name: String): File =
        File(SharedFiles.downloadsRoot(context), "ab12/cd34/$name").apply { parentFile!!.mkdirs(); writeBytes(byteArrayOf(9)) }

    private fun assertReadOnly(intent: Intent) {
        assertTrue("read granted", intent.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION != 0)
        assertEquals("no write", 0, intent.flags and Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
        assertEquals("not persistable", 0, intent.flags and Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
        assertEquals("no prefix grant", 0, intent.flags and Intent.FLAG_GRANT_PREFIX_URI_PERMISSION)
    }

    /** `MediaStore.Downloads` as [MediaStoreDownloads] uses it, recorded. */
    private class FakeDownloadsStore(private val failWrites: Boolean = false) : DownloadsStore {
        val inserted = mutableListOf<ContentValues>()
        val updated = mutableListOf<ContentValues>()
        val deleted = mutableListOf<Uri>()
        val written = ByteArrayOutputStream()

        override fun insert(values: ContentValues): Uri {
            inserted += ContentValues(values)
            return ENTRY
        }

        override fun openOutputStream(uri: Uri): OutputStream =
            if (failWrites) throw IOException("No space left on device") else written

        override fun update(uri: Uri, values: ContentValues) {
            updated += ContentValues(values)
        }

        override fun delete(uri: Uri) {
            deleted += uri
        }

        companion object {
            val ENTRY: Uri = Uri.parse("content://media/external_primary/downloads/7")
        }
    }
}
