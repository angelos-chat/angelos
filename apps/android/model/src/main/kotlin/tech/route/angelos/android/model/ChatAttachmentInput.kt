package tech.route.angelos.android.model

import java.io.File
import java.io.InputStream
import java.io.OutputStream
import java.util.Base64
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive

const val CHAT_ATTACHMENT_MAX_BYTES = 25 * 1024 * 1024L
/** The pictures one message may carry: the gateway refuses more (`session_ingress_media.py` `_ATTACHMENT_LIMIT`). */
const val CHAT_ATTACHMENT_MAX_PAGES = 10

class ChatAttachmentInputException(message: String) : IllegalArgumentException(message)

private val extensions = mapOf(
    "png" to "image/png", "jpg" to "image/jpeg", "jpeg" to "image/jpeg", "gif" to "image/gif", "webp" to "image/webp",
    "pdf" to "application/pdf",
    "txt" to "text/plain", "md" to "text/plain", "log" to "text/plain",
    "json" to "application/json", "csv" to "text/csv", "heic" to "image/heic",
)

/** What a file of any other type goes as; the gateway stages it as it is (the core's `attachment_mime`). */
private const val OTHER_FILE = "application/octet-stream"

fun chatAttachmentMime(name: String, providerMime: String?): String {
    if (name.isBlank() || name != name.trim() || name.toByteArray().size > 240 ||
        name.any { it == '/' || it == '\\' || it.isISOControl() || Character.getType(it) == Character.FORMAT.toInt() } ||
        name.startsWith('.')
    ) throw ChatAttachmentInputException("The attachment has an invalid filename.")

    // Any file type can be attached, as on the Mac; the known ones keep their type (and their
    // check against what the provider says), the rest go as octet-stream. Messaging chats still
    // take only images and PDFs (ChatAttachments).
    val extension = name.substringAfterLast('.', "").lowercase()
    val mime = extensions[extension] ?: return OTHER_FILE
    val declared = providerMime?.substringBefore(';')?.trim()?.lowercase()
    val matches = when (extension) {
        "md" -> declared == "text/markdown" || declared == "text/x-markdown"
        "csv", "json" -> declared == "text/plain"
        else -> false
    }
    if (!declared.isNullOrEmpty() && declared != "application/octet-stream" && declared != mime && !matches) {
        throw ChatAttachmentInputException("The attachment’s file type does not match its filename.")
    }
    return mime
}

fun checkChatAttachmentSize(size: Long?) {
    if (size != null && size > CHAT_ATTACHMENT_MAX_BYTES) {
        throw ChatAttachmentInputException("Each attachment must be 25 MiB or smaller.")
    }
    if (size == 0L) throw ChatAttachmentInputException("The attachment is empty.")
}

/** Reads at most one byte past the limit, and never writes that byte. The caller owns both streams. */
fun copyChatAttachment(
    input: InputStream,
    output: OutputStream,
    limit: Long = CHAT_ATTACHMENT_MAX_BYTES,
    expectedSize: Long? = null,
    checkActive: () -> Unit = {},
): Long {
    checkChatAttachmentSize(expectedSize)
    val knownSize = expectedSize?.takeIf { it >= 0 }
    val maxRead = minOf(limit, knownSize ?: limit)
    val buffer = ByteArray(64 * 1024)
    var copied = 0L
    while (copied < maxRead) {
        checkActive()
        val count = input.read(buffer, 0, minOf(maxRead - copied, buffer.size.toLong()).toInt())
        if (count == -1) break
        if (count == 0) throw ChatAttachmentInputException("The attachment could not be read.")
        output.write(buffer, 0, count)
        copied += count
    }
    checkActive()
    if (copied == maxRead && input.read() != -1) {
        if (maxRead == limit) throw ChatAttachmentInputException("Each attachment must be 25 MiB or smaller.")
        throw ChatAttachmentInputException("The attachment exceeded the size reported by its provider.")
    }
    if (knownSize != null && copied != knownSize) {
        throw ChatAttachmentInputException("The attachment changed or could not be read completely.")
    }
    checkChatAttachmentSize(copied)
    return copied
}

internal fun chatAttachmentEncodedSize(bytes: Int): Int = ((bytes + 2) / 3) * 4

// Stream from disk into one exactly sized ASCII buffer. UniFFI still requires a String and copies it.
internal suspend fun encodeChatAttachment(file: File, prefix: String): String {
    val length = file.length()
    checkChatAttachmentSize(length)
    val header = prefix.toByteArray(Charsets.US_ASCII)
    val data = ByteArray(header.size + chatAttachmentEncodedSize(length.toInt()))
    header.copyInto(data)
    var position = header.size
    val sink = object : OutputStream() {
        override fun write(b: Int) { data[position++] = b.toByte() }
        override fun write(b: ByteArray, off: Int, len: Int) {
            b.copyInto(data, position, off, off + len)
            position += len
        }
    }
    val context = currentCoroutineContext()
    file.inputStream().use { input ->
        Base64.getEncoder().wrap(sink).use { encoded ->
            copyChatAttachment(input, encoded, limit = length, expectedSize = length) { context.ensureActive() }
        }
    }
    return String(data, Charsets.US_ASCII)
}
