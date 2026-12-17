package tech.route.angelos.android.platform

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ContentResolver
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Environment
import android.provider.MediaStore
import androidx.core.content.FileProvider
import tech.route.angelos.android.model.ChatController
import tech.route.angelos.android.model.FileOpener
import tech.route.angelos.android.model.FileSharer
import tech.route.angelos.android.model.PublicDownloads
import java.io.File
import java.io.IOException
import java.io.OutputStream
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * Files the app hands to other apps (ANDROID-PLAN threat table: "files shared through a
 * `FileProvider` with temporary grants"). Two folders are served (`res/xml/file_paths.xml`), each
 * file to the one app the user picks, read-only, for as long as that app's task holds the grant:
 * `cacheDir/shared/`, copies made to share, and `filesDir/downloads/`, message files downloaded to
 * the device to open (Telegram's way). Downloads too large for one read that are saved or shared go
 * to `cacheDir/downloads/` first and are never served. Nothing is backed up (allowBackup is off and
 * the extraction rules exclude every domain). The model deletes each shared copy after a while, and
 * [clearStale] empties the cache folders at launch.
 */
object SharedFiles {
    /** The provider's authority: the application id and `.files` (the manifest's `${applicationId}.files`). */
    fun authority(context: Context): String = "${context.packageName}.files"

    fun sharedFolder(context: Context) = File(context.cacheDir, "shared")

    fun downloadFolder(context: Context) = File(context.cacheDir, "downloads")

    /**
     * Message files downloaded to the device ([ChatController.downloadsRoot]). Not
     * `noBackupFilesDir`: a `FileProvider` cannot serve it without serving the whole data folder.
     */
    fun downloadsRoot(context: Context) = File(context.filesDir, "downloads")

    /**
     * What an earlier run shared or left half downloaded, including half-written downloads (a
     * `.name.download` the process died writing). Call off the main thread, before the model starts.
     */
    fun clearStale(context: Context) {
        sharedFolder(context).deleteRecursively()
        downloadFolder(context).deleteRecursively()
        downloadsRoot(context).walkBottomUp()
            .filter { it.isFile && it.name.startsWith(".") && it.name.endsWith(".download") }
            .forEach { partial ->
                partial.delete()
                partial.parentFile?.takeIf { it.list()?.isEmpty() == true }?.delete()
            }
    }

    /** The device's folders for a chat's downloads, unless the app (or a test) set its own. */
    fun bindStorage(chat: ChatController, context: Context) {
        if (chat.downloadFolder == null) chat.downloadFolder = downloadFolder(context)
        if (chat.downloadsRoot == null) chat.downloadsRoot = downloadsRoot(context)
        if (chat.publicDownloads == null) {
            chat.publicDownloads = MediaStoreDownloads(ResolverDownloadsStore(context.applicationContext.contentResolver))
        }
    }

    /**
     * The system's share sheet for [file] (inside [sharedFolder] or [downloadsRoot]): `ACTION_SEND`
     * with the file as `EXTRA_STREAM` and as the clip, so the read grant reaches the app picked in
     * the chooser. No write grant, no persistable grant.
     */
    fun shareIntent(context: Context, file: File, displayName: String, contentType: String): Intent {
        val uri = FileProvider.getUriForFile(context, authority(context), file, displayName)
        val send = Intent(Intent.ACTION_SEND).apply {
            type = contentType
            putExtra(Intent.EXTRA_STREAM, uri)
            clipData = ClipData.newUri(context.contentResolver, displayName, uri)
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        // The chooser takes the clip and the grant flag from the intent it wraps.
        return Intent.createChooser(send, null)
    }

    /**
     * Opening [file] (inside [downloadsRoot]) in another app: `ACTION_VIEW` of its content URI as
     * [contentType], the URI also as the clip, read-only. No write grant, no persistable grant.
     */
    fun viewIntent(context: Context, file: File, displayName: String, contentType: String): Intent {
        val uri = FileProvider.getUriForFile(context, authority(context), file, displayName)
        return Intent(Intent.ACTION_VIEW).apply {
            setDataAndType(uri, contentType)
            clipData = ClipData.newUri(context.contentResolver, displayName, uri)
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
    }

    /** The system's "Open with" chooser for [view], titled [title]; it carries the clip and the grant. */
    fun openWithChooser(view: Intent, title: String): Intent = Intent.createChooser(view, title)

    /** An Android app package, as the model types an `.apk` (`MessageFiles.APK`). */
    const val APK_TYPE = "application/vnd.android.package-archive"

    /**
     * Whether the system installer takes an APK this app opens: only when the manifest asks for
     * `REQUEST_INSTALL_PACKAGES`. Without it the installer refuses the file without a word, so
     * [AndroidFileOpener] says that no app opens it and the chat offers Share instead.
     */
    fun mayInstallPackages(context: Context): Boolean =
        context.packageManager
            .getPackageInfo(context.packageName, PackageManager.PackageInfoFlags.of(PackageManager.GET_PERMISSIONS.toLong()))
            .requestedPermissions.orEmpty()
            .contains(android.Manifest.permission.REQUEST_INSTALL_PACKAGES)
}

/** [FileSharer] through [SharedFiles]: copies in `cacheDir/shared/` or a download, offered with the system's share sheet. */
class AndroidFileSharer(private val context: Context) : FileSharer {
    override val folder: File get() = SharedFiles.sharedFolder(context)

    override fun share(file: File, displayName: String, contentType: String) {
        val chooser = SharedFiles.shareIntent(context, file, displayName, contentType)
        if (context.findActivity() == null) chooser.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        context.startActivity(chooser)
    }
}

/**
 * [FileOpener] through [SharedFiles]: the system's "Open with" chooser ([title]) when an app this
 * one can see opens the file. Package visibility hides other apps without a `<queries>` entry, so
 * when none shows, the plain `ACTION_VIEW` goes to the system, which opens it in the app that does
 * or answers that none does (`false`).
 */
class AndroidFileOpener(private val context: Context, private val title: String) : FileOpener {
    override fun open(file: File, displayName: String, contentType: String): Boolean {
        // The installer would refuse it without a word: say that no app opens it (the chat offers Share).
        if (contentType.equals(SharedFiles.APK_TYPE, ignoreCase = true) && !SharedFiles.mayInstallPackages(context)) return false
        val view = SharedFiles.viewIntent(context, file, displayName, contentType)
        val visible = context.packageManager.queryIntentActivities(view, PackageManager.MATCH_DEFAULT_ONLY).isNotEmpty()
        val intent = if (visible) SharedFiles.openWithChooser(view, title) else view
        if (context.findActivity() == null) intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return try {
            context.startActivity(intent)
            true
        } catch (_: ActivityNotFoundException) {
            false
        }
    }
}

/** What [MediaStoreDownloads] needs of the `MediaStore.Downloads` collection; a fake in tests. */
interface DownloadsStore {
    fun insert(values: ContentValues): Uri?
    fun openOutputStream(uri: Uri): OutputStream?
    fun update(uri: Uri, values: ContentValues)
    fun delete(uri: Uri)
}

/** The device's `MediaStore.Downloads` on its primary storage, through [resolver]. */
class ResolverDownloadsStore(private val resolver: ContentResolver) : DownloadsStore {
    override fun insert(values: ContentValues): Uri? = resolver.insert(COLLECTION, values)
    override fun openOutputStream(uri: Uri): OutputStream? = resolver.openOutputStream(uri)
    override fun update(uri: Uri, values: ContentValues) {
        resolver.update(uri, values, null, null)
    }
    override fun delete(uri: Uri) {
        resolver.delete(uri, null, null)
    }

    companion object {
        val COLLECTION: Uri = MediaStore.Downloads.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
    }
}

/**
 * [PublicDownloads] through `MediaStore.Downloads`: a copy in Downloads/Angelos/, with no storage
 * permission (API 29+; minSdk is 35) and no picker. The entry stays pending while it is written,
 * so no other app sees half a file, and is deleted when the copy fails.
 */
class MediaStoreDownloads(private val store: DownloadsStore) : PublicDownloads {
    override suspend fun save(file: File, displayName: String, contentType: String): String = withContext(Dispatchers.IO) {
        val values = ContentValues().apply {
            put(MediaStore.MediaColumns.DISPLAY_NAME, displayName)
            put(MediaStore.MediaColumns.MIME_TYPE, contentType)
            put(MediaStore.MediaColumns.RELATIVE_PATH, RELATIVE_PATH)
            put(MediaStore.MediaColumns.IS_PENDING, 1)
        }
        val uri = store.insert(values) ?: throw IOException("the Downloads folder did not take it.")
        try {
            val out = store.openOutputStream(uri) ?: throw IOException("the Downloads folder could not be written.")
            out.use { sink -> file.inputStream().use { it.copyTo(sink) } }
            store.update(uri, ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) })
        } catch (e: Throwable) {
            runCatching { store.delete(uri) }
            throw e
        }
        SHOWN_AS
    }

    companion object {
        /** Where the copies go on the device's storage: `Download/Angelos`. */
        val RELATIVE_PATH: String = "${Environment.DIRECTORY_DOWNLOADS}/Angelos"

        /** That folder as the Files app names it, for the notice. */
        const val SHOWN_AS = "Downloads/Angelos"
    }
}

private fun Context.findActivity(): Activity? {
    var current: Context? = this
    while (current is android.content.ContextWrapper) {
        if (current is Activity) return current
        current = current.baseContext
    }
    return null
}
