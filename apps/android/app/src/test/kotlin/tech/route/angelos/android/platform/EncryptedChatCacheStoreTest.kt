package tech.route.angelos.android.platform

import java.io.File
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.SecretKeySpec
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * The chat cache's sealing on disk. Robolectric has no AndroidKeyStore, so a software AES key
 * stands in through [CacheKeys]; the GCM code, the file format and every failure path are the app's.
 */
@RunWith(RobolectricTestRunner::class)
class EncryptedChatCacheStoreTest {
    @get:Rule
    val directory = TemporaryFolder()

    private val keys = SoftwareKeys()
    private val dir: File get() = File(directory.root, "chat-cache")
    private val store by lazy { EncryptedChatCacheStore(dir, keys) }
    private val transcript = """{"entries":[{"text":"The launch code is in the release notes"}]}""".toByteArray()

    @Test
    fun aSlotRoundTripsAndNoPlaintextOrSlotNameReachesDisk() {
        val slot = "chat\u001Fhome-gateway\u001Fwork\u001Fsession-42"
        assertTrue(store.write(slot, transcript))
        assertArrayEquals(transcript, store.read(slot))
        val files = dir.listFiles().orEmpty()
        assertEquals(1, files.size)
        assertTrue("files are named by a digest", files.single().name.matches(Regex("[0-9a-f]{64}\\.enc")))
        for (file in files) {
            val bytes = String(file.readBytes(), Charsets.ISO_8859_1)
            assertFalse("plaintext on disk", "launch code" in bytes)
            assertFalse("a slot name on disk", "home-gateway" in bytes || "session-42" in bytes)
        }
        assertNull(store.read("chat\u001Fhome-gateway\u001Fwork\u001Fother"))
    }

    @Test
    fun everyWriteTakesAFreshIv() {
        store.write("list\u001Fg1", transcript)
        val first = store.fileFor("list\u001Fg1").readBytes()
        store.write("list\u001Fg1", transcript)
        val second = store.fileFor("list\u001Fg1").readBytes()
        assertFalse(first.contentEquals(second))
        assertArrayEquals(transcript, store.read("list\u001Fg1"))
        assertTrue("no temporary file is left", dir.listFiles().orEmpty().none { it.name.endsWith(".tmp") })
    }

    @Test
    fun aFileMovedIntoAnotherSlotFailsToOpenAndIsDeleted() {
        store.write("chat\u001Fg1\u001Fwork\u001Fa", transcript)
        store.write("chat\u001Fg1\u001Fwork\u001Fb", "other".toByteArray())
        val a = store.fileFor("chat\u001Fg1\u001Fwork\u001Fa")
        val b = store.fileFor("chat\u001Fg1\u001Fwork\u001Fb")
        a.copyTo(b, overwrite = true)
        assertNull(store.read("chat\u001Fg1\u001Fwork\u001Fb"))
        assertFalse(b.exists())
        assertArrayEquals("the original still opens", transcript, store.read("chat\u001Fg1\u001Fwork\u001Fa"))
    }

    @Test
    fun tamperedTruncatedOrForeignBytesAreAMissAndTheFileGoes() {
        val cases = mapOf<String, (ByteArray) -> ByteArray>(
            "flipped" to { it.copyOf().also { bytes -> bytes[bytes.size - 3] = (bytes[bytes.size - 3].toInt() xor 1).toByte() } },
            "truncated" to { it.copyOf(it.size - 8) },
            "another version" to { it.copyOf().also { bytes -> bytes[0] = 2 } },
            "a wild IV length" to { it.copyOf().also { bytes -> bytes[4] = 99 } },
            "empty" to { ByteArray(0) },
        )
        for ((case, tamper) in cases) {
            val slot = "chat\u001Fg1\u001Fwork\u001F$case"
            store.write(slot, transcript)
            val file = store.fileFor(slot)
            file.writeBytes(tamper(file.readBytes()))
            assertNull(case, store.read(slot))
            assertFalse("$case was kept", file.exists())
        }
    }

    @Test
    fun aMissingOrReplacedKeyIsAMissAndALostKeyWipesEverySlot() {
        store.write("list\u001Fg1", transcript)
        store.write("chat\u001Fg1\u001Fwork\u001Fa", transcript)
        // Another key: this file's tag fails and it goes.
        keys.key = KeyGenerator.getInstance("AES").apply { init(256) }.generateKey()
        assertNull(store.read("list\u001Fg1"))
        assertFalse(store.fileFor("list\u001Fg1").exists())
        // No key at all: nothing it sealed can open again, so everything goes.
        store.write("list\u001Fg2", transcript)
        keys.key = null
        assertNull(store.read("list\u001Fg2"))
        assertTrue(dir.listFiles().orEmpty().isEmpty())
        // The next write makes a new key and works.
        assertTrue(store.write("list\u001Fg1", transcript))
        assertArrayEquals(transcript, store.read("list\u001Fg1"))
    }

    @Test
    fun anUnusableKeyIsReplacedOnWrite() {
        store.write("list\u001Fg1", transcript)
        // No AES key has 7 bytes: every provider refuses it, as a device refuses an invalidated key.
        keys.key = SecretKeySpec(ByteArray(7) { 7 }, "AES")
        assertTrue(store.write("list\u001Fg2", transcript))
        assertArrayEquals(transcript, store.read("list\u001Fg2"))
        assertFalse("sealed with the unusable key's predecessor", store.fileFor("list\u001Fg1").exists())
        assertEquals(1, keys.deletes)
    }

    @Test
    fun clearFreesTheBytesAndDropsTheKey() {
        store.write("list\u001Fg1", transcript)
        store.write("chat\u001Fg1\u001Fwork\u001Fa", ByteArray(4_096) { it.toByte() })
        val size = store.sizeBytes()
        assertTrue(size > 4_096)
        assertEquals(size, store.clear())
        assertEquals(0L, store.sizeBytes())
        assertNull(keys.key)
        assertNull(store.read("list\u001Fg1"))
    }

    @Test
    fun aNewStoreSweepsSealedLeftoversOfAnInterruptedWrite() {
        dir.mkdirs()
        val leftover = File(dir, "abc.enc.123.tmp").apply { writeBytes(ByteArray(16)) }
        val kept = File(dir, "${"0".repeat(64)}.enc").apply { writeBytes(ByteArray(16)) }
        EncryptedChatCacheStore(dir, keys)
        assertFalse(leftover.exists())
        assertTrue(kept.exists())
    }

    /** A software AES-256 key in memory: what AndroidKeyStore holds on a device. */
    private class SoftwareKeys : CacheKeys {
        var key: SecretKey? = null
        var deletes = 0

        override fun existing(): SecretKey? = key

        override fun getOrCreate(): SecretKey =
            key ?: KeyGenerator.getInstance("AES").apply { init(256) }.generateKey().also { key = it }

        override fun delete() {
            key = null
            deletes++
        }
    }
}
