package tech.route.angelos.android.platform

import android.content.pm.ApplicationInfo
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.SecretStoreException
import java.io.File
import java.security.KeyStore
import java.util.UUID
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.xmlpull.v1.XmlPullParser

@RunWith(AndroidJUnit4::class)
class KeystoreSecretStoreTest {
    private lateinit var testRoot: File
    private lateinit var secretsDir: File
    private lateinit var keyAlias: String
    private lateinit var store: KeystoreSecretStore

    @Before
    fun setUp() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        testRoot = File(context.noBackupFilesDir, "test-${UUID.randomUUID()}")
        secretsDir = File(testRoot, "secrets")
        keyAlias = "angelos.test.${UUID.randomUUID()}"
        store = KeystoreSecretStore(secretsDir, keyAlias)
    }

    @After
    fun tearDown() {
        runCatching {
            val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
            if (ks.containsAlias(keyAlias)) ks.deleteEntry(keyAlias)
        }
        testRoot.deleteRecursively()
    }

    @Test
    fun keystoreRoundTripAndFreshIv() {
        val name = "gateway-token/gw-roundtrip"
        assertNull(store.read(name))

        val secret1 = "token-alpha-123".toByteArray()
        store.write(name, secret1)
        assertArrayEquals(secret1, store.read(name))
        val blob1 = store.secretFile(name).readBytes()

        val secret2 = "token-beta-456".toByteArray()
        store.write(name, secret2)
        assertArrayEquals(secret2, store.read(name))
        val blob2 = store.secretFile(name).readBytes()
        assertFalse("each write uses a fresh IV", blob1.contentEquals(blob2))

        store.delete(name)
        assertNull(store.read(name))
    }

    @Test
    fun blobMovedToAnotherNameFails() {
        val srcName = "gateway-token/gw-a"
        val dstName = "gateway-token/gw-b"
        store.write(srcName, "secret-a".toByteArray())
        store.secretFile(srcName).copyTo(store.secretFile(dstName), overwrite = true)

        try {
            store.read(dstName)
            fail("expected SecretStoreException.Unreadable when AAD name does not match")
        } catch (_: SecretStoreException.Unreadable) {
            // Expected: GCM tag fails because secret name is bound as AAD.
        }
    }

    @Test
    fun deletedKeystoreKeyReadsAsMissingAndUserCanReenter() {
        val configDir = File(testRoot, "config").apply { mkdirs() }
        val gw = GatewayConfig(
            id = "gw-1",
            name = "Test",
            endpoint = "wss://gateway.example/api/ws",
            authToken = "initial-secret",
            operatorName = "Ana",
            isActive = true,
            mode = "remote",
            sshHost = null,
            sshUser = null,
            sshPort = null,
            sshKeyPath = null,
            sshRemotePort = null,
            credentialKind = "session_token",
            runsOnThisMac = false,
        )

        MultiGatewayManager.withSecretStore(configDir.path, store).use { manager ->
            manager.addGateway(gw)
            val saved = manager.getGateway("gw-1")!!
            assertTrue(saved.hasAuthToken)
            assertNull(saved.tokenUnreadableReason)

            // Simulate key invalidation / deletion in AndroidKeyStore.
            val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
            ks.deleteEntry(keyAlias)

            val unreadable = manager.getGateway("gw-1")!!
            assertFalse(unreadable.hasAuthToken)
            assertNotNull(unreadable.tokenUnreadableReason)

            // User enters the token again.
            manager.updateGateway(gw.copy(authToken = "reentered-secret"))
            val recovered = manager.getGateway("gw-1")!!
            assertTrue(recovered.hasAuthToken)
            assertNull(recovered.tokenUnreadableReason)
            assertEquals("reentered-secret", store.read("gateway-token/gw-1")?.toString(Charsets.UTF_8))
        }
    }

    @Test
    fun configDirectoryIsExcludedFromBackupAndTransfer() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        assertEquals(
            "allowBackup must be false in AndroidManifest",
            0,
            context.applicationInfo.flags and ApplicationInfo.FLAG_ALLOW_BACKUP,
        )
        // The registry and the secrets live in noBackupFilesDir, which the system never backs up
        // or transfers; the extraction rules additionally exclude every other domain.
        assertTrue(context.noBackupFilesDir.path.endsWith("no_backup"))

        val excluded = mutableMapOf<String, MutableSet<String>>()
        var section = ""
        val xml = context.resources.getXml(tech.route.angelos.android.R.xml.data_extraction_rules)
        while (xml.next() != XmlPullParser.END_DOCUMENT) {
            if (xml.eventType != XmlPullParser.START_TAG) continue
            when (xml.name) {
                "cloud-backup", "device-transfer" -> section = xml.name
                "include" -> fail("data_extraction_rules must not include anything (in $section)")
                "exclude" -> excluded.getOrPut(section) { mutableSetOf() }
                    .add(xml.getAttributeValue(null, "domain") + ":" + xml.getAttributeValue(null, "path"))
            }
        }
        for (sectionName in listOf("cloud-backup", "device-transfer")) {
            val rules = excluded[sectionName].orEmpty()
            for (domain in listOf("root", "file", "sharedpref", "database", "external")) {
                assertTrue("$sectionName excludes $domain", "$domain:." in rules)
            }
        }
    }
}
