package tech.route.angelos.android.platform

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import tech.route.angelos.android.model.ChatCacheStore
import java.io.File
import java.io.FileOutputStream
import java.nio.ByteBuffer
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.security.InvalidKeyException
import java.security.KeyStore
import java.security.MessageDigest
import java.util.HexFormat
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Where the chat cache's key comes from: [KeystoreCacheKeys] in the app, a software key in tests,
 * so the sealing itself is the same code in both.
 */
interface CacheKeys {
    /** The key, or `null` when there is none. */
    fun existing(): SecretKey?

    fun getOrCreate(): SecretKey

    fun delete()
}

/**
 * An AES-256-GCM key in AndroidKeyStore under an alias of its own, apart from the secrets key, so
 * the cache can be wiped and its key regenerated alone. As [KeystoreSecretStore]'s key: no
 * user-authentication or unlocked-device requirement, since a background reconnect refreshes the
 * cache while the phone is locked. Held by the TEE, not StrongBox: StrongBox is made for a few small
 * operations, and the cache seals whole transcripts.
 */
class KeystoreCacheKeys(private val alias: String = DEFAULT_ALIAS) : CacheKeys {
    private val lock = Any()

    override fun existing(): SecretKey? = synchronized(lock) {
        KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }.getKey(alias, null) as? SecretKey
    }

    override fun getOrCreate(): SecretKey = synchronized(lock) {
        existing() ?: KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEYSTORE).run {
            init(
                KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                    .setKeySize(256)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .setUserAuthenticationRequired(false)
                    .setUnlockedDeviceRequired(false)
                    .build(),
            )
            generateKey()
        }
    }

    override fun delete() = synchronized(lock) {
        KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }.deleteEntry(alias)
    }

    companion object {
        const val DEFAULT_ALIAS = "talarim.chat_cache.aes256gcm"
        private const val ANDROID_KEYSTORE = "AndroidKeyStore"
    }
}

/**
 * The chat cache on disk, sealed as [KeystoreSecretStore] seals secrets (ANDROID-PLAN §3.11): one
 * file per slot under `noBackupFilesDir/chat-cache/`, AES-256-GCM under [keys], a fresh IV per
 * write and the slot's name as associated data, so a file copied into another slot fails to open.
 * A file is named by the SHA-256 of its slot, so no name gives away a gateway, profile or session.
 * Plaintext never reaches disk: the temporary file of an atomic write already holds ciphertext.
 *
 * Every failure is a miss, never an error, and nothing is logged. A failed tag, another format
 * version or a corrupt file deletes that file; a missing or unusable key deletes every file and the
 * key, and the next write makes a new one. Called on the chat cache's IO lane only.
 */
class EncryptedChatCacheStore(
    private val dir: File,
    private val keys: CacheKeys = KeystoreCacheKeys(),
) : ChatCacheStore {
    init {
        // A write interrupted before its rename leaves a sealed temporary file: only space.
        runCatching { dir.listFiles { file -> file.name.endsWith(TEMP_SUFFIX) }?.forEach { it.delete() } }
    }

    override fun read(slot: String): ByteArray? {
        val file = fileFor(slot)
        if (!file.isFile) return null
        return try {
            val (iv, sealed) = parse(file.readBytes()) ?: return miss(file)
            val key = runCatching { keys.existing() }.getOrNull() ?: return lostKey()
            val cipher = Cipher.getInstance(TRANSFORMATION)
            try {
                cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(TAG_BITS, iv))
            } catch (_: InvalidKeyException) {
                // Invalidated or not a key this cache made: nothing it sealed opens again.
                return lostKey()
            }
            cipher.updateAAD(slot.toByteArray(Charsets.UTF_8))
            cipher.doFinal(sealed)
        } catch (_: Throwable) {
            miss(file)
        }
    }

    override fun write(slot: String, value: ByteArray): Boolean = try {
        if (!dir.isDirectory && !dir.mkdirs()) {
            false
        } else {
            replaceAtomically(fileFor(slot), seal(slot, value))
            true
        }
    } catch (_: Throwable) {
        false
    }

    override fun delete(slot: String) {
        runCatching { fileFor(slot).delete() }
    }

    override fun clear(): Long {
        val freed = sizeBytes()
        runCatching { dir.listFiles()?.forEach { it.delete() } }
        runCatching { keys.delete() }
        return freed
    }

    override fun sizeBytes(): Long = runCatching {
        dir.listFiles()?.sumOf { if (it.isFile) it.length() else 0L } ?: 0L
    }.getOrDefault(0L)

    internal fun fileFor(slot: String): File {
        val digest = MessageDigest.getInstance("SHA-256").digest(slot.toByteArray(Charsets.UTF_8))
        return File(dir, HexFormat.of().formatHex(digest) + FILE_SUFFIX)
    }

    private fun seal(slot: String, value: ByteArray): ByteArray {
        val cipher = try {
            Cipher.getInstance(TRANSFORMATION).apply { init(Cipher.ENCRYPT_MODE, keys.getOrCreate()) }
        } catch (_: Exception) {
            // A key that cannot seal (invalidated, or refused by every provider) is replaced, and
            // what it sealed goes with it; a second failure fails this write.
            lostKey()
            Cipher.getInstance(TRANSFORMATION).apply { init(Cipher.ENCRYPT_MODE, keys.getOrCreate()) }
        }
        cipher.updateAAD(slot.toByteArray(Charsets.UTF_8))
        val sealed = cipher.doFinal(value)
        val iv = cipher.iv
        return ByteBuffer.allocate(1 + 4 + iv.size + sealed.size)
            .put(BLOB_VERSION).putInt(iv.size).put(iv).put(sealed).array()
    }

    /** The IV and the sealed bytes, or `null` for a file this format did not write. */
    private fun parse(bytes: ByteArray): Pair<ByteArray, ByteArray>? {
        if (bytes.size < 1 + 4 + MIN_IV + TAG_BITS / 8) return null
        val buffer = ByteBuffer.wrap(bytes)
        if (buffer.get() != BLOB_VERSION) return null
        val ivLength = buffer.int
        if (ivLength < MIN_IV || ivLength > MAX_IV || buffer.remaining() < ivLength + TAG_BITS / 8) return null
        val iv = ByteArray(ivLength).also(buffer::get)
        return iv to ByteArray(buffer.remaining()).also(buffer::get)
    }

    private fun replaceAtomically(target: File, bytes: ByteArray) {
        val temp = File.createTempFile("${target.name}.", TEMP_SUFFIX, dir)
        try {
            FileOutputStream(temp).use { out ->
                out.write(bytes)
                out.fd.sync()
            }
            try {
                Files.move(temp.toPath(), target.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE)
            } catch (_: Throwable) {
                check(temp.renameTo(target)) { "rename failed" }
            }
        } finally {
            if (temp.exists()) temp.delete()
        }
    }

    private fun miss(file: File): ByteArray? {
        runCatching { file.delete() }
        return null
    }

    private fun lostKey(): ByteArray? {
        runCatching { dir.listFiles()?.forEach { it.delete() } }
        runCatching { keys.delete() }
        return null
    }

    private companion object {
        const val TRANSFORMATION = "AES/GCM/NoPadding"
        const val TAG_BITS = 128
        const val MIN_IV = 12
        const val MAX_IV = 64
        const val BLOB_VERSION: Byte = 1
        const val FILE_SUFFIX = ".enc"
        const val TEMP_SUFFIX = ".tmp"
    }
}
