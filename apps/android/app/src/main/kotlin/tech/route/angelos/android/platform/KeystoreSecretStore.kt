package tech.route.angelos.android.platform

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import android.security.keystore.StrongBoxUnavailableException
import tech.route.angelos.android.core.SecretStore
import tech.route.angelos.android.core.SecretStoreException
import java.io.File
import java.io.FileOutputStream
import java.nio.ByteBuffer
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.security.GeneralSecurityException
import java.security.KeyStore
import java.security.ProviderException
import java.util.Base64
import javax.crypto.AEADBadTagException
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Android Keystore-backed [SecretStore] (ANDROID-PLAN §3.11):
 * - AES-256-GCM key in `AndroidKeyStore` (StrongBox where present, else TEE), with no
 *   user-authentication or unlocked-device requirement so background reconnects work while locked.
 * - One atomic file per secret under `noBackupFilesDir/secrets/`, fresh IV per write, and the
 *   secret's name bound as AAD so a blob moved to another slot fails authentication.
 */
class KeystoreSecretStore(
    private val secretsDir: File,
    private val keyAlias: String = DEFAULT_KEY_ALIAS,
) : SecretStore {
    private val keyLock = Any()

    override fun read(name: String): ByteArray? {
        val file = secretFile(name)
        if (!file.exists()) return null
        val payload = try {
            file.readBytes()
        } catch (e: Throwable) {
            throw SecretStoreException.Unreadable(e.message ?: "failed to read secret file")
        }
        val (iv, ciphertext) = parseBlob(payload)
        val key = existingKey()
            ?: throw SecretStoreException.Unreadable("Keystore key is missing")
        return try {
            val cipher = Cipher.getInstance(TRANSFORMATION)
            cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(GCM_TAG_BITS, iv))
            cipher.updateAAD(name.toByteArray(Charsets.UTF_8))
            cipher.doFinal(ciphertext)
        } catch (e: AEADBadTagException) {
            throw SecretStoreException.Unreadable("secret authentication failed")
        } catch (e: KeyPermanentlyInvalidatedException) {
            throw SecretStoreException.Unreadable("Keystore key invalidated")
        } catch (e: GeneralSecurityException) {
            throw SecretStoreException.Unreadable(e.message ?: "decryption failed")
        }
    }

    override fun write(name: String, value: ByteArray) {
        try {
            if (!secretsDir.exists() && !secretsDir.mkdirs() && !secretsDir.isDirectory) {
                throw SecretStoreException.Failed("could not create secrets directory")
            }
            val key = getOrCreateKey()
            val cipher = Cipher.getInstance(TRANSFORMATION)
            cipher.init(Cipher.ENCRYPT_MODE, key)
            cipher.updateAAD(name.toByteArray(Charsets.UTF_8))
            val iv = cipher.iv
            val ciphertext = cipher.doFinal(value)
            val blob = encodeBlob(iv, ciphertext)
            val target = secretFile(name)
            val tmp = File.createTempFile("${target.name}.", ".tmp", secretsDir)
            try {
                FileOutputStream(tmp).use { out ->
                    out.write(blob)
                    out.fd.sync()
                }
                try {
                    Files.move(
                        tmp.toPath(),
                        target.toPath(),
                        StandardCopyOption.REPLACE_EXISTING,
                        StandardCopyOption.ATOMIC_MOVE,
                    )
                } catch (_: Throwable) {
                    if (!tmp.renameTo(target)) {
                        throw SecretStoreException.Failed("atomic rename failed")
                    }
                }
            } finally {
                if (tmp.exists()) tmp.delete()
            }
        } catch (e: SecretStoreException) {
            throw e
        } catch (e: Throwable) {
            throw SecretStoreException.Failed(e.message ?: "failed to write secret")
        }
    }

    override fun delete(name: String) {
        try {
            val file = secretFile(name)
            if (file.exists() && !file.delete()) {
                throw SecretStoreException.Failed("failed to delete secret")
            }
        } catch (e: SecretStoreException) {
            throw e
        } catch (e: Throwable) {
            throw SecretStoreException.Failed(e.message ?: "failed to delete secret")
        }
    }

    internal fun secretFile(name: String): File {
        val encoded = Base64.getUrlEncoder().withoutPadding()
            .encodeToString(name.toByteArray(Charsets.UTF_8))
        return File(secretsDir, "$encoded.enc")
    }

    private fun existingKey(): SecretKey? = synchronized(keyLock) {
        val ks = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
        if (!ks.containsAlias(keyAlias)) return null
        (ks.getKey(keyAlias, null) as? SecretKey)
    }

    private fun getOrCreateKey(): SecretKey = synchronized(keyLock) {
        val ks = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
        (ks.getKey(keyAlias, null) as? SecretKey)?.let { return it }
        try {
            generateKey(strongBox = true)
        } catch (_: StrongBoxUnavailableException) {
            generateKey(strongBox = false)
        } catch (_: ProviderException) {
            generateKey(strongBox = false)
        }
    }

    private fun generateKey(strongBox: Boolean): SecretKey {
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEYSTORE)
        val spec = KeyGenParameterSpec.Builder(
            keyAlias,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
        )
            .setKeySize(256)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setUserAuthenticationRequired(false)
            .setUnlockedDeviceRequired(false)
            .setIsStrongBoxBacked(strongBox)
            .build()
        generator.init(spec)
        return generator.generateKey()
    }

    private fun encodeBlob(iv: ByteArray, ciphertext: ByteArray): ByteArray {
        val buffer = ByteBuffer.allocate(1 + 4 + iv.size + ciphertext.size)
        buffer.put(BLOB_VERSION)
        buffer.putInt(iv.size)
        buffer.put(iv)
        buffer.put(ciphertext)
        return buffer.array()
    }

    private fun parseBlob(bytes: ByteArray): Pair<ByteArray, ByteArray> {
        if (bytes.size < 1 + 4 + 12 + 16) {
            throw SecretStoreException.Unreadable("corrupt secret blob")
        }
        val buffer = ByteBuffer.wrap(bytes)
        val version = buffer.get()
        if (version != BLOB_VERSION) {
            throw SecretStoreException.Unreadable("unsupported secret format version $version")
        }
        val ivLen = buffer.int
        if (ivLen <= 0 || ivLen > 64 || bytes.size < 1 + 4 + ivLen + 16) {
            throw SecretStoreException.Unreadable("invalid IV length")
        }
        val iv = ByteArray(ivLen)
        buffer.get(iv)
        val ciphertext = ByteArray(buffer.remaining())
        buffer.get(ciphertext)
        return iv to ciphertext
    }

    companion object {
        const val DEFAULT_KEY_ALIAS = "talarim.secret_store.aes256gcm"
        private const val ANDROID_KEYSTORE = "AndroidKeyStore"
        private const val TRANSFORMATION = "AES/GCM/NoPadding"
        private const val GCM_TAG_BITS = 128
        private const val BLOB_VERSION: Byte = 1
    }
}
