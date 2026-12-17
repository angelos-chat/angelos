package tech.route.angelos.android.model

import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.RandomAccessFile
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class ChatAttachmentInputTest {
    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun maximumPayloadEncodesExactlyWithPaddingAndDataUrlHeader() = runBlocking {
        val file = directory.newFile()
        RandomAccessFile(file, "rw").use { it.setLength(CHAT_ATTACHMENT_MAX_BYTES) }
        val prefix = "data:text/plain;base64,"
        val encoded = encodeChatAttachment(file, prefix)
        assertEquals(prefix.length + 34_952_536, encoded.length)
        assertTrue(encoded.startsWith(prefix + "AAAA"))
        assertTrue(encoded.endsWith("AA=="))
    }

    @Test
    fun boundedCopyHandlesUnknownLengthAndRejectsOversizeWithoutWritingPastLimit() {
        val output = ByteArrayOutputStream()
        val bytes = byteArrayOf(1, 2, 3, 4)
        assertEquals(4L, copyChatAttachment(ByteArrayInputStream(bytes), output, 4))
        assertArrayEquals(bytes, output.toByteArray())
        output.reset()
        assertThrows(ChatAttachmentInputException::class.java) {
            copyChatAttachment(ByteArrayInputStream(bytes), output, 3)
        }
        assertEquals(3, output.size())
        assertEquals(34_952_536, chatAttachmentEncodedSize(25 * 1024 * 1024))
    }

    @Test
    fun fileMetadataRecognizesSupportedTypesAndRejectsUnsafeNamesAndConflicts() {
        for ((name, type) in listOf("report.pdf" to "application/pdf", "photo.JPEG" to "image/jpeg",
            "sample.webp" to "image/webp", "photo.gif" to "image/gif", "notes.MD" to "text/plain", "data.csv" to "text/csv")) {
            assertEquals(type, chatAttachmentMime(name, "application/octet-stream"))
        }
        assertThrows(ChatAttachmentInputException::class.java) { chatAttachmentMime("../photo.png", "image/png") }
        assertThrows(ChatAttachmentInputException::class.java) { chatAttachmentMime("photo.png", "application/pdf") }
        // Any other file goes as it is, as on the Mac (the gateway stages it): a zip, a binary, a Makefile.
        assertEquals("application/octet-stream", chatAttachmentMime("site.zip", "application/zip"))
        assertEquals("application/octet-stream", chatAttachmentMime("tool.exe", null))
        assertEquals("application/octet-stream", chatAttachmentMime("Makefile", null))
        assertEquals("image/heic", chatAttachmentMime("IMG_0001.HEIC", "image/heic"))
        // Names stay checked: a right-to-left override still hides the real extension.
        assertThrows(ChatAttachmentInputException::class.java) { chatAttachmentMime("photo\u202Engp.exe", null) }
        assertThrows(ChatAttachmentInputException::class.java) { chatAttachmentMime(".env", null) }
    }

    @Test
    fun knownOversizeIsRejectedBeforeOpeningProviderAndShortStreamsAreRejected() {
        assertThrows(ChatAttachmentInputException::class.java) { checkChatAttachmentSize(26_214_401) }
        assertThrows(ChatAttachmentInputException::class.java) {
            copyChatAttachment(ByteArrayInputStream(byteArrayOf(1)), ByteArrayOutputStream(), 4, expectedSize = 2)
        }
    }

    @Test
    fun messagingChatsRefuseTheFirstFileThatIsNotAnImageOrPdf() {
        fun item(name: String, mime: String) = LocalChatAttachment(name, mime, directory.newFile(), bytes = 1)
        val ok = listOf(item("a.png", "image/png"), item("b.pdf", "application/pdf"), item("c.webp", "image/webp"))
        assertEquals(null, messagingAttachmentRefusal("Telegram", ok))
        assertEquals(null, messagingAttachmentRefusal("Telegram", emptyList()))
        assertEquals(
            "Slack chats take only images and PDFs, so data.csv cannot be sent here.",
            messagingAttachmentRefusal("Slack", ok + item("data.csv", "text/csv") + item("notes.txt", "text/plain")),
        )
    }
}
