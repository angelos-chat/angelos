package tech.route.angelos.android.model

import tech.route.angelos.android.core.FilePreviewKind
import tech.route.angelos.android.core.FsImage
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MessageFile
import tech.route.angelos.android.core.MessageFileKind
import tech.route.angelos.android.core.MessageFileReference
import tech.route.angelos.android.core.classifyFilePreview
import tech.route.angelos.android.core.classifyMessageFilePath
import tech.route.angelos.android.core.workspaceContains
import java.io.File
import java.io.IOException
import java.net.URLConnection
import java.security.MessageDigest
import java.util.UUID
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** Core's classification of where a message's file reference points. */
val MessageFile.reference: MessageFileReference
    get() = classifyMessageFilePath(path)

/** Whether a message's file is an external `http(s)` web address rather than a file on the gateway host. */
val MessageFile.isLink: Boolean
    get() = reference == MessageFileReference.EXTERNAL_URL

/** Whether a message's file is an absolute path on the gateway host readable through the gateway API. */
val MessageFile.isGatewayFile: Boolean
    get() = reference == MessageFileReference.GATEWAY_ABSOLUTE && workspaceContains("/", path)

/** Whether a message's file is a PDF, which shows its first page. */
val MessageFile.isPdf: Boolean
    get() = kind == MessageFileKind.DOCUMENT && name.lowercase().endsWith(".pdf")

/** Whether a message's file is an HTML/SVG document whose default tap opens in Preview (D7). */
val MessageFile.isWebDocument: Boolean
    get() = classifyFilePreview(path) == FilePreviewKind.WEB_DOCUMENT

/** Whether a message's file is a gateway file that can be opened in Preview (HTML/SVG, image, or PDF). */
val MessageFile.isPreviewable: Boolean
    get() = (reference == MessageFileReference.GATEWAY_ABSOLUTE || reference == MessageFileReference.GATEWAY_RELATIVE) &&
        classifyFilePreview(path) != FilePreviewKind.SOURCE_ONLY

/** A file on its way to this device through a download ([MessageFiles.transfers]). */
data class FileTransfer(val name: String, val written: Long, val expected: Long?) {
    /** How far it is, from 0 to 1, when its size is known. */
    val fraction: Float?
        get() = expected?.takeIf { it > 0 }?.let { (written.toDouble() / it).toFloat().coerceIn(0f, 1f) }
}

/** A message's file downloaded to this device ([MessageFiles.downloaded]): it opens from here, offline too. */
data class DownloadedFile(val file: File, val name: String, val size: Long) {
    val contentType: String get() = MessageFiles.contentType("", name)

    /** An Android app package: when the app may not hand it to the installer, it installs from Downloads. */
    val isApk: Boolean get() = contentType == MessageFiles.APK
}

/**
 * What a card can tell of a file before it is downloaded: whether a tap shows it in the app's
 * viewer (`null` until its one read says), and its size on the gateway host when known.
 */
data class FileFacts(val viewable: Boolean?, val size: Long?)

/**
 * Files a chat message names (`HermesAppModel+MessageFiles.swift`). A card shows an image or a PDF
 * by its bytes, read through the gateway once per gateway and path and kept while there is room;
 * any other file is asked about once, and a file the gateway answers "not found" for is gone.
 *
 * As in Telegram, a tap on any other file downloads it to the device ([downloaded], under
 * [ChatController.downloadsRoot]) with a ring and Cancel ([transfers]), then plays it in the chat's
 * player ([playing]) when it is a video, or opens it with an app the user picks ([FileOpener]);
 * once downloaded it opens at once, offline too. An image, a PDF and
 * a text file still open in the file viewer, a web address in the Preview pane (after asking,
 * unless its site is trusted: [TrustedLinks]). Save to Downloads
 * copies the file into the device's Downloads/Angelos ([PublicDownloads]); Save as… copies it where
 * the user picks and Share offers it to another app. Previews hold at most
 * [CHAT_ATTACHMENT_MAX_BYTES]; a file the gateway cannot read whole (over 16 MB) is downloaded
 * instead, up to 512 MB, with progress and Cancel.
 */
class MessageFiles internal constructor(private val chat: ChatController, private val cacheLimit: Long = 48L * 1024 * 1024) {
    private val checked = mutableSetOf<String>()
    private val previews = LinkedHashMap<String, FsImage>(16, 0.75f, true)
    private var cachedBytes = 0L

    /** Each file's size as a text read told it, by [key]: a large one is downloaded, not read. */
    private val sizes = mutableMapOf<String, Long>()

    /** Whether each file's text read found text (the viewer shows it) rather than binary, by [key]. */
    private val textual = mutableMapOf<String, Boolean>()

    /** The save or share of each file on its way, by [key]; on the model dispatcher only. */
    private val transferJobs = mutableMapOf<String, Job>()

    /** The [transfers] that download to the device ([obtain]), which Clear stops first. */
    private val deviceDownloads = mutableSetOf<String>()

    private val _gone = MutableStateFlow<Set<String>>(emptySet())

    /** The files the gateway no longer has, by [key]. */
    val gone: StateFlow<Set<String>> = _gone.asStateFlow()

    private val _transfers = MutableStateFlow<Map<String, FileTransfer>>(emptyMap())

    /** Downloads on their way, by [key], for the card's or the viewer's progress and Cancel. */
    val transfers: StateFlow<Map<String, FileTransfer>> = _transfers.asStateFlow()

    private val _downloaded = MutableStateFlow<Map<String, DownloadedFile>>(emptyMap())

    /** The files downloaded to this device that a card has found or fetched, by [key]. */
    val downloaded: StateFlow<Map<String, DownloadedFile>> = _downloaded.asStateFlow()

    private val _failed = MutableStateFlow<Set<String>>(emptySet())

    /** Downloads that failed, by [key], until the file is tapped again. */
    val failed: StateFlow<Set<String>> = _failed.asStateFlow()

    private val _unopenable = MutableStateFlow<DownloadedFile?>(null)

    /** A downloaded file no app on the device opens: the chat says so and offers Share. */
    val unopenable: StateFlow<DownloadedFile?> = _unopenable.asStateFlow()

    private val _playing = MutableStateFlow<DownloadedFile?>(null)

    /** A video on the device that the chat plays in its own player, over the chat. */
    val playing: StateFlow<DownloadedFile?> = _playing.asStateFlow()

    /** The free space where downloads are written; tests set their own. */
    internal var freeSpace: (File) -> Long = { it.usableSpace }

    /** How long a shared copy is kept (the app also empties the shared folder at launch). */
    internal var shareTtlMs: Long = SHARE_TTL_MS

    fun key(ref: SessionRef, path: String) = "${ref.gatewayId}\u001F$path"

    fun key(ref: SessionRef, file: MessageFile): String =
        key(ref, resolvedGatewayPath(ref, file) ?: file.path)

    /**
     * Resolve a gateway file reference to an absolute POSIX path on the gateway host, using the
     * session's `cwd` for relative references (matching Desktop and iOS). Returns `null` for
     * external `http(s)` URLs, unsafe references (`file://`, traversal, control chars, etc.), or
     * relative paths without a valid absolute session `cwd`.
     */
    fun resolvedGatewayPath(ref: SessionRef, file: MessageFile): String? {
        val trimmed = file.path.trim()
        return when (classifyMessageFilePath(trimmed)) {
            MessageFileReference.GATEWAY_ABSOLUTE -> trimmed.takeIf { workspaceContains("/", it) }
            MessageFileReference.GATEWAY_RELATIVE -> {
                val rawCwd = chat.sessions.value[ref]?.marks?.value?.info?.cwd?.trim().orEmpty()
                if (rawCwd.isEmpty()) return null
                if (rawCwd != "/" && classifyMessageFilePath(rawCwd) != MessageFileReference.GATEWAY_ABSOLUTE) return null
                val base = rawCwd.trimEnd('/')
                val joined = "$base/$trimmed"
                joined.takeIf {
                    classifyMessageFilePath(it) == MessageFileReference.GATEWAY_ABSOLUTE &&
                        workspaceContains("/", it)
                }
            }
            MessageFileReference.EXTERNAL_URL, MessageFileReference.UNSAFE -> null
        }
    }

    /** Whether [file] can be read from the gateway host in [ref] (absolute, or relative with session `cwd`). */
    fun isReadable(ref: SessionRef, file: MessageFile): Boolean = resolvedGatewayPath(ref, file) != null

    private fun noteGone(key: String, error: Exception): Boolean {
        if ((error as? HermesException.Rpc)?.code != 404L) return false
        _gone.value += key
        return true
    }

    /**
     * An image's or a PDF's bytes for its card, or `null` when it has none to show (another kind, a
     * web address, too large, gone or unreadable). Runs on the model dispatcher.
     */
    suspend fun preview(target: SessionTarget, file: MessageFile): ByteArray? {
        if (file.kind != MessageFileKind.IMAGE && !file.isPdf) return null
        val path = resolvedGatewayPath(target.ref, file) ?: return null
        val key = key(target.ref, path)
        previews[key]?.let { return it.data }
        if (key in _gone.value) return null
        val read = try {
            if (file.kind == MessageFileKind.IMAGE) {
                chat.client.fsReadImage(target.ref.gatewayId, target.profile, target.ref.sessionId, "/", path)
            } else {
                chat.client.fsReadFile(target.ref.gatewayId, target.profile, target.ref.sessionId, "/", path)
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            noteGone(key, e)
            return null
        }
        if (read.data.size > CHAT_ATTACHMENT_MAX_BYTES) return null
        remember(key, read)
        return read.data
    }

    private fun remember(key: String, read: FsImage) {
        previews.remove(key)?.let { cachedBytes -= it.data.size }
        previews[key] = read
        cachedBytes += read.data.size
        val eldest = previews.entries.iterator()
        while (cachedBytes > cacheLimit && previews.size > 1 && eldest.hasNext()) {
            cachedBytes -= eldest.next().value.data.size
            eldest.remove()
        }
    }

    /**
     * Whether the gateway said a file is no longer there. Asked once per gateway and path with a
     * text read (at most its 512 KB preview), which also tells its size and whether it is text; an
     * image or a PDF is told by its preview read, and a web address or a path the app cannot read
     * is never called gone. A downloaded copy of another size is the gateway's older file: dropped.
     */
    suspend fun isGone(target: SessionTarget, file: MessageFile): Boolean {
        val path = resolvedGatewayPath(target.ref, file) ?: return false
        val key = key(target.ref, path)
        if (key in _gone.value) return true
        if (file.kind == MessageFileKind.IMAGE || file.isPdf || !checked.add(key)) return false
        return try {
            val text = chat.client.fsReadText(target.ref.gatewayId, target.profile, target.ref.sessionId, "/", path)
            sizes[key] = text.byteSize.toLong()
            textual[key] = !text.binary
            _downloaded.value[key]?.let { if (text.byteSize.toLong() > 0 && it.size != text.byteSize.toLong()) dropDownload(key, it) }
            false
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            noteGone(key, e)
        }
    }

    /** What a card shows before the file is downloaded ([FileFacts]); on the model dispatcher. */
    fun facts(ref: SessionRef, file: MessageFile): FileFacts {
        val resolved = resolvedGatewayPath(ref, file)
        val key = key(ref, resolved ?: file.path)
        val viewable = when (file.reference) {
            MessageFileReference.EXTERNAL_URL -> true
            MessageFileReference.GATEWAY_ABSOLUTE, MessageFileReference.GATEWAY_RELATIVE -> {
                if (resolved == null) {
                    false
                } else {
                    when {
                        file.kind == MessageFileKind.IMAGE || file.isPdf || file.isWebDocument ||
                            classifyFilePreview(resolved) == FilePreviewKind.MARKDOWN -> true
                        file.kind == MessageFileKind.AUDIO || file.kind == MessageFileKind.VIDEO -> false
                        else -> textual[key]
                    }
                }
            }
            MessageFileReference.UNSAFE -> false
        }
        return FileFacts(viewable, sizes[key]?.takeIf { it > 0 } ?: previews[key]?.data?.size?.toLong())
    }

    /**
     * Open a message's file: in the file viewer (an image, a PDF, text), a web address in the Preview
     * pane once the user says so, or at once when its site is trusted ([TrustedLinks]).
     */
    fun launchOpen(target: SessionTarget, file: MessageFile): Job = chat.onModel { openInApp(target, file) }

    private suspend fun openInApp(target: SessionTarget, file: MessageFile) {
        when (file.reference) {
            MessageFileReference.EXTERNAL_URL -> {
                val url = file.path.trim()
                val opens = chat.trustedLinks.request(url) {
                    chat.rail.openPreview(target.ref, url, file.name, reveal = true)
                }
                // A user name or password in the link: it never opens.
                if (!opens) chat._lastError.value = "“${file.name}” cannot be opened from a chat message."
                return
            }
            MessageFileReference.UNSAFE -> {
                chat._lastError.value = "“${file.name}” cannot be opened from a chat message."
                return
            }
            MessageFileReference.GATEWAY_RELATIVE, MessageFileReference.GATEWAY_ABSOLUTE -> {
                val resolved = resolvedGatewayPath(target.ref, file)
                if (resolved == null) {
                    chat._lastError.value = "“${file.name}” is not an absolute path on the gateway host."
                    return
                }
                if (key(target.ref, resolved) in _gone.value) return
                if (classifyFilePreview(resolved) in listOf(FilePreviewKind.WEB_DOCUMENT, FilePreviewKind.MARKDOWN)) {
                    chat.rail.openPreview(
                        ref = target.ref,
                        source = resolved,
                        label = file.name,
                        reveal = true,
                        provenance = PreviewProvenance.File,
                    )
                } else {
                    chat.rail.openFile(target, resolved, root = "/")
                }
            }
        }
    }

    /** Open any gateway image, PDF, or HTML/SVG file card explicitly inside the Preview pane (D7). */
    fun launchOpenInPreview(target: SessionTarget, file: MessageFile): Job = chat.onModel {
        val resolved = resolvedGatewayPath(target.ref, file)
        if (resolved == null) {
            chat._lastError.value = "“${file.name}” is not an absolute path on the gateway host."
            return@onModel
        }
        if (key(target.ref, resolved) in _gone.value) return@onModel
        chat.rail.openPreview(
            ref = target.ref,
            source = resolved,
            label = file.name,
            reveal = true,
            provenance = PreviewProvenance.File,
        )
    }

    /**
     * A tap on a message's file card. A web address, an image, a PDF or text opens in the app
     * ([launchOpen]). Any other file opens with an app the user picks when it is on the device
     * (even once the gateway lost it); otherwise it is downloaded first, with the card's ring, and
     * opens when done if [openWhenDone] still holds. A tap while it downloads cancels the download.
     */
    fun launchTap(
        target: SessionTarget,
        file: MessageFile,
        openWhenDone: () -> Boolean = { chat.isAppActive && chat.selected.value?.ref == target.ref },
    ): Job = chat.onModel {
        val path = resolvedGatewayPath(target.ref, file) ?: return@onModel openInApp(target, file)
        val key = key(target.ref, path)
        if (key in _transfers.value) return@onModel cancelTransfer(key)
        // A save or share of it is on its way.
        if (key in transferJobs) return@onModel
        val gone = key in _gone.value
        val connected = chat.isConnected(target.ref.gatewayId)
        // The viewer reads through the gateway; offline, a download on the device still opens.
        if (!gone && connected && opensInViewer(target, file, key)) return@onModel openInApp(target, file)
        localCopy(target.ref.gatewayId, path, file.name)?.let { return@onModel show(file, it) }
        if (gone || !connected) return@onModel
        val done = obtain(target, path, file.name) ?: return@onModel
        if (openWhenDone()) show(file, done)
    }

    /** A video plays in the chat's player; any other file opens with an app the user picks. */
    private fun show(file: MessageFile, download: DownloadedFile) {
        if (file.kind == MessageFileKind.VIDEO) _playing.value = download else openDownloaded(download)
    }

    fun closePlayer() {
        _playing.value = null
    }

    /** The playing video, opened with an app the user picks instead. */
    fun launchOpenPlayingElsewhere(): Job = chat.onModel {
        val download = _playing.value ?: return@onModel
        _playing.value = null
        openDownloaded(download)
    }

    private suspend fun opensInViewer(target: SessionTarget, file: MessageFile, key: String): Boolean {
        facts(target.ref, file).viewable?.let { return it }
        if (chat.isConnected(target.ref.gatewayId)) isGone(target, file)
        return textual[key] ?: false
    }

    /**
     * Looks for [file]'s download on this device, off the main thread, so a chat opened again shows
     * it as downloaded at once. A copy whose size differs from what the gateway last said is its
     * older file, and is dropped.
     */
    suspend fun findDownload(target: SessionTarget, file: MessageFile): DownloadedFile? {
        val path = resolvedGatewayPath(target.ref, file) ?: return null
        return localCopy(target.ref.gatewayId, path, file.name)
    }

    /** The folder [path]'s download of [ref]'s gateway is kept in, whether or not it is there. */
    fun downloadFolder(ref: SessionRef, path: String): File? = folderFor(ref.gatewayId, path)

    /** The download of [path] on the device now, or `null`; keeps [downloaded] in step. */
    private suspend fun localCopy(gatewayId: String, path: String, name: String): DownloadedFile? {
        val key = "$gatewayId\u001F$path"
        val folder = folderFor(gatewayId, path) ?: return null
        // A download on its way owns the folder.
        if (key in deviceDownloads) return null
        val known = sizes[key]?.takeIf { it > 0 }
        val found = withContext(chat.ioDispatcher) {
            val local = folder.listFiles()?.firstOrNull { it.isFile && !it.name.startsWith(".") }
            when {
                local == null -> null
                known != null && local.length() != known -> {
                    local.delete()
                    null
                }
                else -> DownloadedFile(local, name, local.length())
            }
        }
        if (key in deviceDownloads) return null
        _downloaded.update { if (found == null) it - key else it + (key to found) }
        return found
    }

    private suspend fun dropDownload(key: String, download: DownloadedFile) {
        _downloaded.update { it - key }
        withContext(NonCancellable + chat.ioDispatcher) { download.file.delete() }
    }

    /**
     * Save a copy of a file on the gateway host where the user picks. [root] is the folder the read
     * is confined to: `/` for a path the gateway itself named. [loaded] is what the viewer already
     * holds, [knownSize] the size it was told. A file downloaded to the device is copied from there.
     */
    suspend fun save(
        target: SessionTarget,
        path: String,
        name: String,
        root: String = "/",
        loaded: FsImage? = null,
        knownSize: Long? = null,
    ) {
        val key = admit(target, path, name, root, "saved") ?: return
        val saver = chat.fileSaver ?: run {
            chat._lastError.value = "Could not save “$name”: saving files is not available here."
            return
        }
        val outcome = transfer(key) {
            localCopy(target.ref.gatewayId, path, name)?.let { local ->
                return@transfer saver.saveFile(localName(name), local.contentType) { local.file }
            }
            when (val source = source(target, path, name, root, key, loaded, knownSize, "save")) {
                null -> null
                is Source.Read -> saver.save(source.file.data, localName(name), contentType(source.file.mimeType, name))
                is Source.Download -> {
                    val refused = refusal(source.expected)
                    if (refused != null) {
                        chat._lastError.value = "Could not save “$name”: $refused"
                        return@transfer null
                    }
                    var downloaded: File? = null
                    try {
                        saver.saveFile(localName(name), contentType("", name)) {
                            download(target, root, path, name, key, source.expected, tempFolder()).also { downloaded = it }
                        }
                    } catch (e: DownloadFailed) {
                        chat._lastError.value = "Could not save “$name”: ${e.message}"
                        null
                    } finally {
                        discard(downloaded?.parentFile)
                    }
                }
            }
        } ?: return
        when (outcome) {
            is FileSaveOutcome.Saved -> chat._lastNotice.value = "Saved “$name”."
            FileSaveOutcome.Cancelled -> Unit
            is FileSaveOutcome.Failed -> chat._lastError.value = "Could not save “$name”: ${outcome.message}"
        }
    }

    /**
     * Offer a copy of a file on the gateway host to another app. Only the sharer's own folder is
     * shared, or the file's download on the device; the copy is deleted after [shareTtlMs], and the
     * app empties the folder at launch.
     */
    suspend fun share(
        target: SessionTarget,
        path: String,
        name: String,
        root: String = "/",
        loaded: FsImage? = null,
        knownSize: Long? = null,
    ) {
        val key = admit(target, path, name, root, "shared") ?: return
        val sharer = chat.fileSharer ?: run {
            chat._lastError.value = "Could not share “$name”: sharing files is not available here."
            return
        }
        transfer(key) {
            localCopy(target.ref.gatewayId, path, name)?.let { return@transfer shareDownloaded(it) }
            val source = source(target, path, name, root, key, loaded, knownSize, "share") ?: return@transfer
            val folder = File(sharer.folder, UUID.randomUUID().toString())
            val copy = File(folder, localName(name))
            try {
                val type = when (source) {
                    is Source.Read -> {
                        withContext(chat.ioDispatcher) {
                            folder.mkdirs()
                            copy.writeBytes(source.file.data)
                        }
                        contentType(source.file.mimeType, name)
                    }
                    is Source.Download -> {
                        val refused = refusal(source.expected)
                        if (refused != null) {
                            chat._lastError.value = "Could not share “$name”: $refused"
                            return@transfer
                        }
                        val downloaded = download(target, root, path, name, key, source.expected, tempFolder())
                        withContext(NonCancellable + chat.ioDispatcher) {
                            folder.mkdirs()
                            // Both folders are in the app's cache: a rename, not a second copy.
                            if (!downloaded.renameTo(copy)) downloaded.copyTo(copy, overwrite = true)
                            downloaded.parentFile?.deleteRecursively()
                        }
                        contentType("", name)
                    }
                }
                sharer.share(copy, name, type)
            } catch (e: Exception) {
                discard(folder)
                if (e is CancellationException) throw e
                chat._lastError.value = "Could not share “$name”: ${(e as? DownloadFailed)?.message ?: e.message ?: e.toString()}"
                return@transfer
            }
            chat.scope.launch {
                delay(shareTtlMs)
                discard(folder)
            }
        }
    }

    /** Offers a file downloaded to the device as it is: the provider serves the downloads folder too. */
    private fun shareDownloaded(download: DownloadedFile) {
        val sharer = chat.fileSharer ?: run {
            chat._lastError.value = "Could not share “${download.name}”: sharing files is not available here."
            return
        }
        try {
            sharer.share(download.file, download.name, download.contentType)
        } catch (e: Exception) {
            chat._lastError.value = "Could not share “${download.name}”: ${e.message ?: e.toString()}"
        }
    }

    /**
     * Copies a file into the device's Downloads/Angelos, without asking where: downloaded to the
     * device first when it is not there yet, with the card's ring.
     */
    suspend fun saveToDownloads(target: SessionTarget, path: String, name: String, root: String = "/", loaded: FsImage? = null) {
        val key = admit(target, path, name, root, "saved") ?: return
        val downloads = chat.publicDownloads ?: run {
            chat._lastError.value = "Could not save “$name”: the Downloads folder is not available here."
            return
        }
        if (key in transferJobs) return
        val local = localCopy(target.ref.gatewayId, path, name) ?: obtain(target, path, name, root, loaded) ?: return
        val where = try {
            downloads.save(local.file, localName(name), local.contentType)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            chat._lastError.value = "Could not save “$name” to Downloads: ${e.message ?: e.toString()}"
            return
        }
        chat._lastNotice.value = "Saved “$name” to $where."
    }

    fun launchSave(target: SessionTarget, file: MessageFile): Job =
        chat.onModel { save(target, resolvedGatewayPath(target.ref, file) ?: file.path, file.name) }

    fun launchShare(target: SessionTarget, file: MessageFile): Job =
        chat.onModel { share(target, resolvedGatewayPath(target.ref, file) ?: file.path, file.name) }

    fun launchSaveToDownloads(target: SessionTarget, file: MessageFile): Job =
        chat.onModel { saveToDownloads(target, resolvedGatewayPath(target.ref, file) ?: file.path, file.name) }

    /** Save the file open in the viewer, under the folder it was read in; an image or a PDF as it was read. */
    fun launchSave(file: OpenFile): Job = chat.onModel {
        val (loaded, size) = viewed(file)
        save(SessionTarget(file.ref, file.profile, ""), file.path, file.name, file.root, loaded, size)
    }

    /** Share the file open in the viewer, as [launchSave] saves it. */
    fun launchShare(file: OpenFile): Job = chat.onModel {
        val (loaded, size) = viewed(file)
        share(SessionTarget(file.ref, file.profile, ""), file.path, file.name, file.root, loaded, size)
    }

    /** Deletes [file]'s download from the device; the card offers to download it again. */
    fun launchDeleteDownload(target: SessionTarget, file: MessageFile): Job = chat.onModel {
        val path = resolvedGatewayPath(target.ref, file) ?: file.path
        val key = key(target.ref, path)
        if (key in transferJobs) return@onModel
        val folder = folderFor(target.ref.gatewayId, path)
        // The player lets go of a video whose file goes.
        if (folder != null && _playing.value?.file?.startsWith(folder) == true) _playing.value = null
        discard(folder)
        _downloaded.update { it - key }
        _failed.update { it - key }
    }

    /** Share the file no app opens ([unopenable]) instead. */
    fun launchShareUnopenable(): Job = chat.onModel {
        val download = _unopenable.value ?: return@onModel
        _unopenable.value = null
        shareDownloaded(download)
    }

    /**
     * Copy the file no app opens ([unopenable]) into the device's Downloads/Angelos instead: an APK
     * that this app may not hand to the installer installs from the Files app there.
     */
    fun launchSaveUnopenableToDownloads(): Job = chat.onModel {
        val download = _unopenable.value ?: return@onModel
        _unopenable.value = null
        val downloads = chat.publicDownloads ?: run {
            chat._lastError.value = "Could not save “${download.name}”: the Downloads folder is not available here."
            return@onModel
        }
        val where = try {
            downloads.save(download.file, localName(download.name), download.contentType)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            chat._lastError.value = "Could not save “${download.name}” to Downloads: ${e.message ?: e.toString()}"
            return@onModel
        }
        chat._lastNotice.value = "Saved “${download.name}” to $where."
    }

    fun dismissUnopenable() {
        _unopenable.value = null
    }

    /** Stop [key]'s download (a [transfers] key); what it wrote is deleted. */
    fun cancelTransfer(key: String) {
        transferJobs[key]?.cancel()
    }

    /** The bytes the downloads take on this device. */
    suspend fun downloadsSize(): Long {
        val root = chat.downloadsRoot ?: return 0
        return withContext(chat.ioDispatcher) { root.walkTopDown().filter { it.isFile }.sumOf { it.length() } }
    }

    /** Settings ▸ Clear downloaded files: stops downloads on their way and deletes every download; the bytes freed. */
    suspend fun clearDownloads(): Long {
        deviceDownloads.toList().forEach { transferJobs[it]?.cancelAndJoin() }
        val freed = downloadsSize()
        chat.downloadsRoot?.let { root ->
            withContext(NonCancellable + chat.ioDispatcher) { root.listFiles()?.forEach { it.deleteRecursively() } }
        }
        _downloaded.value = emptyMap()
        _failed.value = emptySet()
        _playing.value = null
        return freed
    }

    /**
     * Forget what was read for [gatewayId] (removed, or now another server), or everything. With
     * [deleteDownloads], the gateway's downloads are deleted from the device too.
     */
    internal fun forget(gatewayId: String? = null, deleteDownloads: Boolean = false): Job? {
        val prefix = gatewayId?.let { "$it\u001F" }
        val iterator = previews.entries.iterator()
        while (iterator.hasNext()) {
            val entry = iterator.next()
            if (prefix == null || entry.key.startsWith(prefix)) {
                cachedBytes -= entry.value.data.size
                iterator.remove()
            }
        }
        checked.removeAll { prefix == null || it.startsWith(prefix) }
        sizes.keys.removeAll { prefix == null || it.startsWith(prefix) }
        textual.keys.removeAll { prefix == null || it.startsWith(prefix) }
        _gone.value = _gone.value.filterNot { prefix == null || it.startsWith(prefix) }.toSet()
        _downloaded.update { map -> map.filterKeys { prefix != null && !it.startsWith(prefix) } }
        _failed.update { keys -> keys.filterNot { prefix == null || it.startsWith(prefix) }.toSet() }
        if (!deleteDownloads || gatewayId == null) return null
        val folder = chat.downloadsRoot?.let { File(it, digest(gatewayId)) }
        if (folder != null && _playing.value?.file?.startsWith(folder) == true) _playing.value = null
        transferJobs.filterKeys { it.startsWith(prefix!!) }.values.forEach { it.cancel() }
        folder ?: return null
        return chat.scope.launch(NonCancellable + chat.ioDispatcher) { folder.deleteRecursively() }
    }

    // MARK: - Reading and downloading

    private sealed interface Source {
        /** Read whole: what the viewer or a preview holds, or one read of at most 16 MB. */
        class Read(val file: FsImage) : Source

        /** Too large for one read: downloaded, of [expected] bytes when that is known. */
        class Download(val expected: Long?) : Source
    }

    private class DownloadFailed(message: String) : Exception(message)

    /**
     * Where [path] of [gatewayId] is downloaded on the device: `<root>/<gateway hash>/<path hash>/`,
     * a folder of its own, named so neither the gateway nor the path shows on disk.
     */
    private fun folderFor(gatewayId: String, path: String): File? =
        chat.downloadsRoot?.let { File(File(it, digest(gatewayId)), digest(path)) }

    /** A folder of its own in the app's cache for a download that is saved or shared, then deleted. */
    private fun tempFolder(): File =
        File(chat.downloadFolder ?: throw DownloadFailed("downloading files is not available here."), UUID.randomUUID().toString())

    /** The file's [key] when it may be saved or shared now; `null` (said why) when not. */
    private fun admit(target: SessionTarget, path: String, name: String, root: String, verb: String): String? {
        // The system's save or share screen would hide a waiting sudo / secret prompt.
        if (chat.presentedSecureInput != null) return null
        val kind = classifyMessageFilePath(path)
        val allowed = (kind == MessageFileReference.GATEWAY_ABSOLUTE ||
            (root != "/" && kind == MessageFileReference.GATEWAY_RELATIVE)) &&
            workspaceContains(root, path)
        if (!allowed) {
            chat._lastError.value = "“$name” is not a file on the gateway host that can be $verb."
            return null
        }
        return key(target.ref, path).takeUnless { it in _gone.value }
    }

    /** Runs [work] as [key]'s one save or share, which [cancelTransfer] stops; `null` while another is on its way. */
    private suspend fun <T> transfer(key: String, work: suspend () -> T): T? {
        if (key in transferJobs) return null
        transferJobs[key] = currentCoroutineContext().job
        try {
            return work()
        } finally {
            transferJobs.remove(key)
        }
    }

    /**
     * Downloads a file to the device ([downloaded]): one read of at most 16 MB, or `fsDownload`
     * for a larger one, under Save's caps and free-space checks. The ring follows [transfers] from
     * the tap on; a cancel or a failure deletes what was written, and a failure marks it [failed].
     * `null` when it was not downloaded (said why, unless cancelled or gone).
     */
    private suspend fun obtain(
        target: SessionTarget,
        path: String,
        name: String,
        root: String = "/",
        loaded: FsImage? = null,
    ): DownloadedFile? {
        val key = key(target.ref, path)
        val folder = folderFor(target.ref.gatewayId, path) ?: run {
            chat._lastError.value = "Could not download “$name”: downloading files is not available here."
            return null
        }
        return transfer(key) {
            deviceDownloads += key
            _failed.update { it - key }
            _transfers.update { it + (key to FileTransfer(name, 0, sizes[key]?.takeIf { size -> size > 0 })) }
            try {
                fetch(target, path, name, root, key, loaded, folder).also { if (it == null && key !in _gone.value) _failed.update { keys -> keys + key } }
            } catch (e: DownloadFailed) {
                _failed.update { it + key }
                chat._lastError.value = "Could not download “$name”: ${e.message}"
                null
            } finally {
                deviceDownloads -= key
                _transfers.update { it - key }
            }
        }
    }

    private suspend fun fetch(
        target: SessionTarget,
        path: String,
        name: String,
        root: String,
        key: String,
        loaded: FsImage?,
        folder: File,
    ): DownloadedFile? {
        val destination = File(folder, localName(name))
        when (val source = source(target, path, name, root, key, loaded, null, "download")) {
            null -> return null
            is Source.Read -> write(folder, destination, source.file.data)
            is Source.Download -> {
                refusal(source.expected, chat.downloadsRoot)?.let { throw DownloadFailed(it) }
                withContext(chat.ioDispatcher) { folder.deleteRecursively() }
                download(target, root, path, name, key, source.expected, folder, keepProgress = true)
            }
        }
        val done = DownloadedFile(destination, name, withContext(chat.ioDispatcher) { destination.length() })
        _downloaded.update { it + (key to done) }
        return done
    }

    /** Writes bytes read whole as [destination], through `.name.download` so a half-written file never shows as downloaded. */
    private suspend fun write(folder: File, destination: File, data: ByteArray) {
        refusal(data.size.toLong(), chat.downloadsRoot)?.let { throw DownloadFailed(it) }
        val partial = File(folder, ".${destination.name}.download")
        try {
            withContext(chat.ioDispatcher) {
                folder.deleteRecursively()
                folder.mkdirs()
                partial.writeBytes(data)
                if (!partial.renameTo(destination)) throw IOException("it could not be written on this device.")
            }
        } catch (e: Throwable) {
            discard(folder)
            if (e is IOException) throw DownloadFailed(e.message ?: "it could not be written on this device.")
            throw e
        }
    }

    // MARK: - Group chats' attachments

    /** The [transfers], [downloaded] and [failed] key of a file a group chat's message carries, by its [id] there. */
    fun attachmentKey(gatewayId: String, id: String) = "$gatewayId\u001F$id"

    /** Looks for an attachment's download on this device, off the main thread, as [findDownload] does. */
    suspend fun findAttachment(gatewayId: String, id: String, name: String): DownloadedFile? = localCopy(gatewayId, id, name)

    /**
     * A tap on a group chat's attachment, as on a chat's file: opens its download when it is on the
     * device; else [read] downloads it (whole: the gateway answers it in one read), with the ring
     * and Cancel, into the gateway's folder beside its chats' files, and it opens when done if
     * [openWhenDone] still holds. A tap while it downloads cancels it.
     */
    fun launchTapAttachment(
        gatewayId: String,
        id: String,
        name: String,
        size: Long?,
        openWhenDone: () -> Boolean = { chat.isAppActive },
        read: suspend () -> ByteArray,
    ): Job = chat.onModel {
        val key = attachmentKey(gatewayId, id)
        if (key in _transfers.value) return@onModel cancelTransfer(key)
        if (key in transferJobs) return@onModel
        localCopy(gatewayId, id, name)?.let { return@onModel openDownloaded(it) }
        val folder = folderFor(gatewayId, id) ?: run {
            chat._lastError.value = "Could not download “$name”: downloading files is not available here."
            return@onModel
        }
        val done = transfer(key) {
            deviceDownloads += key
            _failed.update { it - key }
            _transfers.update { it + (key to FileTransfer(name, 0, size)) }
            try {
                if (size != null && size > DOWNLOAD_MAX_BYTES) throw DownloadFailed(TOO_LARGE)
                val data = try {
                    read()
                } catch (e: Exception) {
                    if (e is CancellationException) throw e
                    throw DownloadFailed(e.fileMessage())
                }
                val destination = File(folder, localName(name))
                write(folder, destination, data)
                DownloadedFile(destination, name, data.size.toLong()).also { _downloaded.update { map -> map + (key to it) } }
            } catch (e: DownloadFailed) {
                _failed.update { it + key }
                chat._lastError.value = "Could not download “$name”: ${e.message}"
                null
            } finally {
                deviceDownloads -= key
                _transfers.update { it - key }
            }
        } ?: return@onModel
        if (openWhenDone()) openDownloaded(done)
    }

    /**
     * Where a file's bytes come from: what is already held, one read of at most 16 MB, or a
     * download when the file is known (or turns out) to be larger. `null` when it is gone or could
     * not be read, said in [verb]'s words.
     */
    private suspend fun source(
        target: SessionTarget,
        path: String,
        name: String,
        root: String,
        key: String,
        loaded: FsImage?,
        knownSize: Long?,
        verb: String,
    ): Source? {
        (loaded ?: previews[key])?.let { return Source.Read(it) }
        val size = knownSize ?: sizes[key]
        if (size != null && size > FS_READ_MAX_BYTES) return Source.Download(size)
        val read = try {
            chat.client.fsReadFile(target.ref.gatewayId, target.profile, target.ref.sessionId, root, path)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (e.isTooLargeToRead()) return Source.Download(size ?: sizeOf(target, path, root, key))
            if (!noteGone(key, e)) chat._lastError.value = "Could not $verb “$name”: ${e.fileMessage()}"
            return null
        }
        return Source.Read(read)
    }

    /** The size a text read tells, or `null`. */
    private suspend fun sizeOf(target: SessionTarget, path: String, root: String, key: String): Long? = try {
        chat.client.fsReadText(target.ref.gatewayId, target.profile, target.ref.sessionId, root, path)
            .byteSize.toLong().also { sizes[key] = it }
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        null
    }

    /** Why a download of [expected] bytes into [folder] cannot start, or `null`. */
    private suspend fun refusal(expected: Long?, folder: File? = chat.downloadFolder): String? {
        if (expected != null && expected > DOWNLOAD_MAX_BYTES) return TOO_LARGE
        if (folder == null) return "downloading files is not available here."
        val free = withContext(chat.ioDispatcher) {
            folder.mkdirs()
            freeSpace(folder)
        }
        if (free < (expected ?: 0L) + MIN_FREE_BYTES) return "there is not enough free space on this device."
        return null
    }

    /**
     * Streams a file through `fsDownload` into [folder] and answers it. The core writes
     * `.name.download` there and renames it when whole; [transfers] follows its size (and keeps it
     * when [keepProgress], for the caller to drop once it has published the result). A cancel
     * ([cancelTransfer]) or a failure deletes what was written, as does a file growing past 512 MB
     * or the device running short of space while it streams.
     */
    private suspend fun download(
        target: SessionTarget,
        root: String,
        path: String,
        name: String,
        key: String,
        expected: Long?,
        folder: File,
        keepProgress: Boolean = false,
    ): File {
        val destination = File(folder, localName(name))
        val partial = File(folder, ".${destination.name}.download")
        _transfers.update { it + (key to FileTransfer(name, 0, expected)) }
        try {
            withContext(chat.ioDispatcher) { folder.mkdirs() }
            coroutineScope {
                val progress = launch(chat.ioDispatcher) {
                    while (true) {
                        delay(PROGRESS_INTERVAL_MS)
                        val written = maxOf(partial.length(), destination.length())
                        if (written > DOWNLOAD_MAX_BYTES) throw DownloadFailed(TOO_LARGE)
                        if (freeSpace(folder) < MIN_FREE_BYTES / 2) throw DownloadFailed("the device ran out of free space.")
                        _transfers.update { current -> current[key]?.let { current + (key to it.copy(written = written)) } ?: current }
                    }
                }
                try {
                    chat.client.fsDownload(target.ref.gatewayId, target.profile, target.ref.sessionId, root, path, destination.absolutePath)
                } finally {
                    progress.cancel()
                }
            }
            return destination
        } catch (e: Throwable) {
            discard(folder)
            if (e is HermesException) {
                throw DownloadFailed(if (noteGone(key, e)) "it is no longer on the server." else e.fileMessage())
            }
            throw e
        } finally {
            if (!keepProgress) _transfers.update { it - key }
        }
    }

    /** Deletes [folder] and what is in it, even while the caller is being cancelled. */
    private suspend fun discard(folder: File?) {
        if (folder == null) return
        withContext(NonCancellable + chat.ioDispatcher) { folder.deleteRecursively() }
    }

    /** Opens a downloaded file with an app the user picks; when none opens its type, [unopenable] offers Share. */
    private fun openDownloaded(download: DownloadedFile) {
        val opener = chat.fileOpener ?: run {
            chat._lastError.value = "Could not open “${download.name}”: opening files is not available here."
            return
        }
        val opened = try {
            opener.open(download.file, download.name, download.contentType)
        } catch (e: Exception) {
            chat._lastError.value = "Could not open “${download.name}”: ${e.message ?: e.toString()}"
            return
        }
        if (!opened) _unopenable.value = download
    }

    private fun viewed(file: OpenFile): Pair<FsImage?, Long?> = when (val content = file.content.value) {
        is FileContent.Image -> content.image to null
        is FileContent.Pdf -> content.file to null
        is FileContent.Text -> null to content.file.byteSize.toLong()
        null -> null to null
    }

    internal companion object {
        /** The most one read returns (the gateway's `read-data-url` cap): a larger file is downloaded. */
        const val FS_READ_MAX_BYTES = 16L * 1024 * 1024

        /** The largest file downloaded to the device. */
        const val DOWNLOAD_MAX_BYTES = 512L * 1024 * 1024

        /** Room the device keeps beyond a download. */
        const val MIN_FREE_BYTES = 64L * 1024 * 1024

        const val SHARE_TTL_MS = 10 * 60 * 1000L
        const val PROGRESS_INTERVAL_MS = 200L
        const val TOO_LARGE = "it is larger than 512 MB, the most this app downloads."

        /** A file name the device accepts for a message's file. */
        fun localName(name: String): String = name.replace('/', '_').replace(':', '_').ifBlank { "file" }

        /**
         * The type a file opens as: the gateway's, unless it says nothing useful (blank or
         * octet-stream), then one guessed from the name. The JVM's table does not know `.apk`, and an
         * APK opened as octet-stream never reaches the package installer.
         */
        fun contentType(mimeType: String, name: String): String {
            if (mimeType.isNotBlank() && mimeType != OCTET_STREAM) return mimeType
            if (name.endsWith(".apk", ignoreCase = true)) return APK
            return URLConnection.guessContentTypeFromName(name) ?: mimeType.ifBlank { OCTET_STREAM }
        }

        private const val OCTET_STREAM = "application/octet-stream"
        const val APK = "application/vnd.android.package-archive"

        /** A folder name for [text] that does not show it: the first 32 hex digits of its SHA-256. */
        fun digest(text: String): String =
            MessageDigest.getInstance("SHA-256").digest(text.toByteArray()).joinToString("") { "%02x".format(it) }.take(32)
    }
}

/** The gateway's read refused a file over 16 MB (`read-data-url` answers 413; the core says so too). */
private fun Exception.isTooLargeToRead(): Boolean =
    (this is HermesException.Rpc && code == 413L) ||
        (this is HermesException.Unavailable && message.contains("larger than 16 MB"))

/** Why a file could not be read, in the chat's words; a dropped socket is said plainly, not in the transport's. */
private fun Exception.fileMessage(): String =
    if (isDroppedConnection(changed = true)) "the connection to the gateway dropped." else chatMessage()
