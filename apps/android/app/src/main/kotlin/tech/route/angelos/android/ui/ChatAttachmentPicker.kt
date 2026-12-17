package tech.route.angelos.android.ui

import android.content.ContentResolver
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.pdf.PdfRenderer
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import tech.route.angelos.android.model.ChatAttachmentInputException
import tech.route.angelos.android.model.LocalChatAttachment
import tech.route.angelos.android.model.chatAttachmentMime
import tech.route.angelos.android.model.checkChatAttachmentSize
import tech.route.angelos.android.model.copyChatAttachment
import java.io.File
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.runInterruptible

/** Called on IO. The provider's temporary read grant is needed only for this copy. */
internal suspend fun readChatAttachment(context: Context, uri: Uri): LocalChatAttachment {
    if (uri.scheme != ContentResolver.SCHEME_CONTENT) throw ChatAttachmentInputException("Choose a file from the system picker.")
    val coroutine = currentCoroutineContext()
    var temp: File? = null
    try {
        val local = runInterruptible {
            val resolver = context.contentResolver
            val (name, expectedSize) = resolver.query(
                uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null,
            )?.use { cursor ->
                val nameColumn = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                val sizeColumn = cursor.getColumnIndex(OpenableColumns.SIZE)
                if (cursor.moveToFirst()) {
                    val displayName = if (nameColumn >= 0 && !cursor.isNull(nameColumn)) cursor.getString(nameColumn) else null
                    val length = if (sizeColumn >= 0 && !cursor.isNull(sizeColumn)) cursor.getLong(sizeColumn) else null
                    displayName to length?.takeIf { it >= 0 }
                } else null
            } ?: (null to null)
            val providerType = resolver.getType(uri)
            val filename = name ?: when (providerType) {
                "image/png" -> "Photo.png"
                "image/jpeg" -> "Photo.jpg"
                "image/gif" -> "Photo.gif"
                "image/webp" -> "Photo.webp"
                else -> throw ChatAttachmentInputException("The provider did not supply a filename.")
            }
            val mime = chatAttachmentMime(filename, providerType)
            checkChatAttachmentSize(expectedSize)
            coroutine.ensureActive()
            val file = File.createTempFile("chat-pick-", ".tmp", chatAttachmentCache(context)).also { temp = it }
            resolver.openInputStream(uri)?.use { input ->
                file.outputStream().use { output ->
                    copyChatAttachment(input, output, expectedSize = expectedSize) { coroutine.ensureActive() }
                }
            } ?: throw ChatAttachmentInputException("The provider could not open the attachment.")
            coroutine.ensureActive()
            when {
                mime == "application/pdf" -> openPdfAttachment(filename, file)
                mime.startsWith("image/") -> {
                    val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
                    BitmapFactory.decodeFile(file.absolutePath, options)
                    if (options.outMimeType != mime || options.outWidth <= 0 || options.outHeight <= 0) {
                        throw ChatAttachmentInputException("The image is unreadable or does not match its file type.")
                    }
                    LocalChatAttachment(filename, mime, file)
                }
                else -> LocalChatAttachment(filename, mime, file)
            }
        }
        temp = null
        return local
    } finally {
        temp?.delete()
    }
}

private var attachmentCache: File? = null

@Synchronized
private fun chatAttachmentCache(context: Context): File {
    attachmentCache?.takeIf { it.isDirectory }?.let { return it }
    return context.cacheDir.resolve("chat-attachments").also { directory ->
        if (!directory.isDirectory && !directory.mkdirs()) throw ChatAttachmentInputException("Could not open the attachment cache.")
        attachmentCache = directory
    }
}

internal fun openPdfAttachment(name: String, file: File): LocalChatAttachment {
    val pages = try {
        pdfRenderer(file).use { it.pageCount }
    } catch (_: Exception) {
        // Gateway chats send PDFs whole without rendering; defer the PdfRenderer error so only
        // messaging chats (which must render pages as images) reject unreadable/encrypted PDFs.
        return LocalChatAttachment(
            name = name,
            mime = "application/pdf",
            file = file,
            pdfError = "Could not open the PDF. It may be damaged or password-protected.",
        )
    }
    if (pages <= 0) {
        return LocalChatAttachment(
            name = name,
            mime = "application/pdf",
            file = file,
            pdfError = "The PDF has no readable pages.",
        )
    }
    // The page count only limits a messaging chat, where the pages go as pictures; the model checks it.
    return LocalChatAttachment(name, "application/pdf", file, pages) { index, output ->
        try {
            pdfRenderer(file).use { renderer ->
                renderer.openPage(index).use { page ->
                    // Match the desktop's 1.5x target on ordinary pages. Fit larger pages into a
                    // 2048-square envelope so a malicious media box cannot allocate a huge bitmap.
                    require(page.width > 0 && page.height > 0)
                    val scale = minOf(1.5, 2048.0 / maxOf(page.width, page.height))
                    val width = (page.width * scale).toInt().coerceAtLeast(1)
                    val height = (page.height * scale).toInt().coerceAtLeast(1)
                    val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
                    try {
                        Canvas(bitmap).drawColor(Color.WHITE)
                        page.render(bitmap, null, null, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
                        output.outputStream().use { check(bitmap.compress(Bitmap.CompressFormat.PNG, 100, it)) }
                    } finally {
                        bitmap.recycle()
                    }
                }
            }
        } catch (_: Exception) {
            throw ChatAttachmentInputException("Could not render PDF page " + (index + 1) + ".")
        }
    }
}

private fun pdfRenderer(file: File): PdfRenderer {
    val descriptor = ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY)
    try {
        return PdfRenderer(descriptor)
    } catch (e: Exception) {
        descriptor.close()
        throw e
    }
}
