package tech.route.angelos.android.platform

import androidx.test.ext.junit.runners.AndroidJUnit4
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.MultiGatewayManager
import java.io.File
import java.security.KeyPairGenerator
import java.util.UUID
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

/**
 * The built-in SSH client's key generation and import (ANDROID-PLAN §7.2 A5), run against the
 * real Android Keystore secret store rather than a fake.
 */
@RunWith(AndroidJUnit4::class)
class SshKeyImportAndGenerateTest {
    private fun newClient(dir: File): Pair<MultiGatewayManager, HermesClient> {
        val store = KeystoreSecretStore(File(dir, "secrets"))
        val manager = MultiGatewayManager.withSecretStore(dir.path, store)
        return manager to HermesClient(manager)
    }

    @Test
    fun generateSshKeyReturnsAFreshEd25519KeyPairEachTime() = runBlocking {
        val dir = File(androidx.test.platform.app.InstrumentationRegistry.getInstrumentation().targetContext.noBackupFilesDir, "ssh-gen-${UUID.randomUUID()}")
        val (manager, client) = newClient(dir)
        try {
            val first = client.generateSshKey()
            val second = client.generateSshKey()

            assertTrue(first.publicKey.startsWith("ssh-ed25519 "))
            assertTrue(second.publicKey.startsWith("ssh-ed25519 "))
            assertNotEquals("each generated key gets a fresh id", first.keyId, second.keyId)
            assertNotEquals("each generated key is distinct", first.publicKey, second.publicKey)
        } finally {
            client.close()
            manager.close()
            dir.deleteRecursively()
        }
    }

    @Test
    fun importSshKeyAcceptsAnUnencryptedPkcs8RsaPrivateKey() = runBlocking {
        val dir = File(androidx.test.platform.app.InstrumentationRegistry.getInstrumentation().targetContext.noBackupFilesDir, "ssh-import-${UUID.randomUUID()}")
        val (manager, client) = newClient(dir)
        try {
            // Android's `KeyPairGenerator` already returns PKCS#8 DER for `getEncoded()`, which the
            // built-in client's `decode()` accepts directly (it starts the DER-vs-text check on the
            // leading `0x30` SEQUENCE tag).
            val keyPair = KeyPairGenerator.getInstance("RSA").apply { initialize(2048) }.generateKeyPair()
            val pkcs8Der = keyPair.private.encoded

            val imported = client.importSshKey(pkcs8Der, passphrase = null)

            assertTrue(imported.publicKey.startsWith("ssh-rsa "))
            assertTrue(imported.keyId.isNotBlank())

            client.deleteSshKey(imported.keyId)
        } finally {
            client.close()
            manager.close()
            dir.deleteRecursively()
        }
    }

    @Test
    fun importSshKeyRefusesGarbageData() = runBlocking {
        val dir = File(androidx.test.platform.app.InstrumentationRegistry.getInstrumentation().targetContext.noBackupFilesDir, "ssh-import-bad-${UUID.randomUUID()}")
        val (manager, client) = newClient(dir)
        try {
            try {
                client.importSshKey("not a key".toByteArray(), passphrase = null)
                throw AssertionError("expected importSshKey to refuse non-key data")
            } catch (_: tech.route.angelos.android.core.HermesException) {
                // Expected.
            }
        } finally {
            client.close()
            manager.close()
            dir.deleteRecursively()
        }
    }
}
