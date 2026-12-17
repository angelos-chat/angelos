package tech.route.angelos.android

import android.app.Activity
import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Process
import android.provider.OpenableColumns
import android.view.Gravity
import android.widget.TextView
import tech.route.angelos.android.core.RawShareItem
import tech.route.angelos.android.core.composerMaxAttachmentBytes
import tech.route.angelos.android.core.prepareSharePayload
import tech.route.angelos.android.model.LocalChatAttachment
import tech.route.angelos.android.model.PendingShare
import tech.route.angelos.android.model.chatAttachmentMime
import tech.route.angelos.android.ui.openPdfAttachment
import java.io.File
import java.util.UUID
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Exported ephemeral trampoline for Android `ACTION_SEND` and `ACTION_SEND_MULTIPLE` shares.
 *
 * Privacy invariants:
 * - No Direct Share shortcuts (`ShortcutManagerCompat`, `ChooserTargetService`, `shortcuts.xml`).
 * - Manifest attributes (`noHistory`, `excludeFromRecents`, `autoRemoveFromRecents`, empty
 *   `taskAffinity`, `Theme.Translucent.NoTitleBar`) keep incoming URIs out of [MainActivity]'s task record.
 * - Immediately copies any `content://` `EXTRA_STREAM` URIs into app-private cache
 *   (`cacheDir/share-inbox/<id>/`) while the temporary read grant is active, then drops the URIs
 *   and launches [MainActivity] with an explicit, URI-free intent.
 * - Never sends or uploads anything; content lands in the picker, then in the chosen chat composer.
 */
class ShareTargetActivity : Activity() {
    private var activityScope: CoroutineScope? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val incoming = intent
        if (incoming == null || (incoming.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0) {
            finish()
            return
        }
        val app = application as? HermesApplication
        if (app == null) {
            finish()
            return
        }
        setContentView(TextView(this).apply {
            setText(R.string.share_preparing)
            gravity = Gravity.CENTER
            setTextColor(android.graphics.Color.WHITE)
            setBackgroundColor(0x99000000.toInt())
        })
        val scope = CoroutineScope(SupervisorJob() + mainDispatcher)
        activityScope = scope
        scope.launch {
            try {
                val pending = withContext(ioDispatcher) {
                    extractPendingShare(applicationContext, incoming)
                }
                if (pending != null) {
                    app.shareInbox.submit(pending)
                    startActivity(mainActivityIntent(this@ShareTargetActivity))
                }
            } finally {
                finish()
            }
        }
    }

    override fun onDestroy() {
        activityScope?.cancel()
        activityScope = null
        super.onDestroy()
    }

    companion object {
        /** Explicit, URI-free action sent to [MainActivity] after populating [HermesApplication.shareInbox]. */
        const val ACTION_OPEN_SHARE_INBOX = "tech.route.angelos.android.action.OPEN_SHARE_INBOX"

        @Volatile
        internal var ioDispatcher: CoroutineDispatcher = Dispatchers.IO

        @Volatile
        internal var mainDispatcher: CoroutineDispatcher = Dispatchers.Main.immediate

        fun mainActivityIntent(context: Context): Intent =
            Intent(context, MainActivity::class.java).apply {
                action = ACTION_OPEN_SHARE_INBOX
                addFlags(
                    Intent.FLAG_ACTIVITY_NEW_TASK or
                        Intent.FLAG_ACTIVITY_CLEAR_TOP or
                        Intent.FLAG_ACTIVITY_SINGLE_TOP,
                )
            }

        /**
         * Parses an incoming `ACTION_SEND` or `ACTION_SEND_MULTIPLE` intent into a [PendingShare],
         * copying accepted `content://` stream items into `cacheDir/share-inbox/<id>/`.
         */
        internal fun extractPendingShare(
            context: Context,
            intent: Intent,
            maxBytes: Long = composerMaxAttachmentBytes().toLong(),
        ): PendingShare? {
            val action = intent.action
            if (action != Intent.ACTION_SEND && action != Intent.ACTION_SEND_MULTIPLE) {
                return null
            }
            val shareId = UUID.randomUUID().toString()
            val stagingRoot = File(context.cacheDir, "share-inbox")
            val stagingDir = File(stagingRoot, shareId)
            val rawItems = mutableListOf<RawShareItem>()
            val stagedFiles = mutableMapOf<String, LocalChatAttachment>()
            var itemIndex = 0

            val uris = collectStreamUris(intent)
            for (uri in uris) {
                if (!isAllowedShareUri(context, uri)) continue
                val id = "item-${itemIndex++}"
                val copied = copyStreamItem(
                    context = context,
                    uri = uri,
                    id = id,
                    fallbackMime = intent.type,
                    stagingDir = stagingDir,
                    maxBytes = maxBytes,
                ) ?: continue
                rawItems += copied.raw
                copied.attachment?.let { stagedFiles[id] = it }
            }

            val text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()?.trim()?.takeIf { it.isNotEmpty() }
            val subject = intent.getCharSequenceExtra(Intent.EXTRA_SUBJECT)?.toString()?.trim()?.takeIf { it.isNotEmpty() }
            if (text != null || (subject != null && rawItems.isEmpty())) {
                rawItems += RawShareItem(
                    id = "item-${itemIndex++}",
                    filename = null,
                    mimeType = "text/plain",
                    sizeBytes = null,
                    text = text,
                    url = null,
                    title = subject,
                )
            }

            if (rawItems.isEmpty()) {
                stagingDir.deleteRecursively()
                return null
            }

            val payload = prepareSharePayload(rawItems, maxBytes.toULong())
            if (payload.previewItems.isEmpty()) {
                stagedFiles.values.forEach { runCatching { it.file.delete() } }
                stagingDir.deleteRecursively()
                return null
            }

            return PendingShare(
                id = shareId,
                payload = payload,
                stagedFiles = stagedFiles,
                stagingDir = stagingDir.takeIf { it.exists() },
            )
        }

        /** Removes share-inbox staging folders older than 24 hours. */
        internal fun clearStaleInbox(
            context: Context,
            maxAgeMs: Long = 24L * 60L * 60L * 1000L,
            keep: Set<File> = emptySet(),
        ) {
            val root = File(context.cacheDir, "share-inbox")
            if (!root.isDirectory) return
            val cutoff = System.currentTimeMillis() - maxAgeMs
            root.listFiles()?.forEach { child ->
                if (child.lastModified() < cutoff && keep.none { it.parentFile == child }) {
                    runCatching { child.deleteRecursively() }
                }
            }
        }

        private fun collectStreamUris(intent: Intent): List<Uri> {
            val result = mutableListOf<Uri>()
            when (intent.action) {
                Intent.ACTION_SEND -> {
                    getParcelableExtraCompat(intent, Intent.EXTRA_STREAM, Uri::class.java)?.let { result += it }
                }
                Intent.ACTION_SEND_MULTIPLE -> {
                    getParcelableArrayListExtraCompat(intent, Intent.EXTRA_STREAM, Uri::class.java)?.let { result += it }
                }
            }
            if (result.isEmpty()) {
                val clip = intent.clipData
                if (clip != null) {
                    for (i in 0 until clip.itemCount) {
                        clip.getItemAt(i)?.uri?.let { result += it }
                    }
                }
            }
            return result.distinct()
        }

        private data class CopiedStreamItem(
            val raw: RawShareItem,
            val attachment: LocalChatAttachment?,
        )

        private fun copyStreamItem(
            context: Context,
            uri: Uri,
            id: String,
            fallbackMime: String?,
            stagingDir: File,
            maxBytes: Long,
        ): CopiedStreamItem? {
            val resolver = context.contentResolver
            val (displayName, expectedSize) = try {
                resolver.query(
                    uri,
                    arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE),
                    null,
                    null,
                    null,
                )?.use { cursor ->
                    val nameIdx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    val sizeIdx = cursor.getColumnIndex(OpenableColumns.SIZE)
                    if (cursor.moveToFirst()) {
                        val n = if (nameIdx >= 0 && !cursor.isNull(nameIdx)) cursor.getString(nameIdx) else null
                        val s = if (sizeIdx >= 0 && !cursor.isNull(sizeIdx)) cursor.getLong(sizeIdx) else null
                        n to s?.takeIf { it >= 0L }
                    } else {
                        null
                    }
                } ?: (null to null)
            } catch (_: Exception) {
                null to null
            }

            val providerMime = runCatching { resolver.getType(uri) }.getOrNull()
                ?.takeIf { it.isNotBlank() && it != "*/*" }
                ?: fallbackMime?.takeIf { it.isNotBlank() && it != "*/*" }
            val filename = sanitizeDisplayName(displayName, providerMime, id)
            val mime = chatAttachmentMime(filename, providerMime)

            // If the provider already reports a size over the limit, flag it without copying.
            if (expectedSize != null && expectedSize > maxBytes) {
                return CopiedStreamItem(
                    raw = RawShareItem(
                        id = id,
                        filename = filename,
                        mimeType = mime,
                        sizeBytes = expectedSize.toULong(),
                        text = null,
                        url = null,
                        title = null,
                    ),
                    attachment = null,
                )
            }

            if (!stagingDir.isDirectory && !stagingDir.mkdirs()) return null
            val target = File(stagingDir, "$id.tmp")
            var total = 0L
            var exceeded = false
            try {
                val afd = resolver.openAssetFileDescriptor(uri, "r") ?: return null
                afd.use { descriptor ->
                    val fd = descriptor.parcelFileDescriptor?.fd
                    if (fd != null && fd >= 0) {
                        val resolved = runCatching { File("/proc/self/fd/$fd").canonicalPath }.getOrNull()
                        if (resolved != null && isPathInPrivateDirs(context, resolved)) {
                            return null
                        }
                    }
                    descriptor.createInputStream().use { stream ->
                        target.outputStream().use { out ->
                            val buffer = ByteArray(16 * 1024)
                            while (true) {
                                val read = stream.read(buffer)
                                if (read < 0) break
                                total += read
                                if (total > maxBytes) {
                                    exceeded = true
                                    break
                                }
                                out.write(buffer, 0, read)
                            }
                        }
                    }
                }
            } catch (_: Exception) {
                runCatching { target.delete() }
                return null
            }

            if (exceeded) {
                runCatching { target.delete() }
                return CopiedStreamItem(
                    raw = RawShareItem(
                        id = id,
                        filename = filename,
                        mimeType = mime,
                        sizeBytes = maxOf(expectedSize ?: 0L, total).toULong(),
                        text = null,
                        url = null,
                        title = null,
                    ),
                    attachment = null,
                )
            }

            val attachment = if (mime == "application/pdf") {
                openPdfAttachment(filename, target)
            } else {
                LocalChatAttachment(filename, mime, target)
            }
            return CopiedStreamItem(
                raw = RawShareItem(
                    id = id,
                    filename = filename,
                    mimeType = mime,
                    sizeBytes = total.toULong(),
                    text = null,
                    url = null,
                    title = null,
                ),
                attachment = attachment,
            )
        }

        /**
         * Refuses `file://` (and any non-`content://`) URIs, as well as any `content://` URI whose
         * authority belongs to Angelos's own package or UID (including `${packageName}.files` and
         * `<userId>@<authority>` forms).
         */
        internal fun isAllowedShareUri(context: Context, uri: Uri): Boolean {
            if (!ContentResolver.SCHEME_CONTENT.equals(uri.scheme, ignoreCase = true)) {
                return false
            }
            val rawAuthority = uri.authority ?: return false
            val authority = rawAuthority.substringAfterLast('@').takeIf { it.isNotEmpty() } ?: return false
            val pkg = context.packageName
            if (authority.equals("$pkg.files", ignoreCase = true)) {
                return false
            }
            val providerInfo = runCatching {
                context.packageManager.resolveContentProvider(authority, 0)
            }.getOrNull()
            if (providerInfo != null) {
                if (providerInfo.packageName == pkg) return false
                val uid = providerInfo.applicationInfo?.uid
                if (uid != null && uid == Process.myUid()) return false
            }
            return true
        }

        internal fun isPathInPrivateDirs(context: Context, canonicalPath: String): Boolean {
            val privateRoots = buildList {
                runCatching { context.dataDir?.canonicalPath }.getOrNull()?.let(::add)
                runCatching { context.filesDir.canonicalPath }.getOrNull()?.let(::add)
                runCatching { context.cacheDir.canonicalPath }.getOrNull()?.let(::add)
                runCatching { context.noBackupFilesDir.canonicalPath }.getOrNull()?.let(::add)
            }
            return privateRoots.any { root ->
                canonicalPath == root || canonicalPath.startsWith("$root/")
            }
        }

        /** Strips control characters, path separators, and `..` from untrusted provider display names. */
        internal fun sanitizeDisplayName(raw: String?, fallbackMime: String?, id: String): String {
            val cleaned = raw
                ?.filter { it.code >= 0x20 && it.code != 0x7f }
                ?.substringAfterLast('/')
                ?.substringAfterLast('\\')
                ?.trim()
                ?.takeUnless { it == "." || it == ".." }
                ?.replace("..", "_")
                ?.trimStart('.')
                ?.takeIf { it.isNotEmpty() }
            return cleaned ?: defaultFilenameForMime(fallbackMime, id)
        }

        private fun defaultFilenameForMime(mime: String?, id: String): String = when (mime?.lowercase()) {
            "image/png" -> "Photo.png"
            "image/jpeg" -> "Photo.jpg"
            "image/gif" -> "Photo.gif"
            "image/webp" -> "Photo.webp"
            "image/heic" -> "Photo.heic"
            "application/pdf" -> "Document.pdf"
            "text/plain" -> "Note.txt"
            else -> "Shared-$id"
        }

        @Suppress("DEPRECATION")
        private fun <T : android.os.Parcelable> getParcelableExtraCompat(intent: Intent, name: String, clazz: Class<T>): T? =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                intent.getParcelableExtra(name, clazz)
            } else {
                intent.getParcelableExtra(name)
            }

        @Suppress("DEPRECATION")
        private fun <T : android.os.Parcelable> getParcelableArrayListExtraCompat(
            intent: Intent,
            name: String,
            clazz: Class<T>,
        ): ArrayList<T>? =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                intent.getParcelableArrayListExtra(name, clazz)
            } else {
                intent.getParcelableArrayListExtra(name)
            }
    }
}
