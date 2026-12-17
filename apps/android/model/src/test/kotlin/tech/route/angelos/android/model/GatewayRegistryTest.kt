package tech.route.angelos.android.model

import tech.route.angelos.android.core.GatewayConfig
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/** The host-built core, loaded through the generated bindings, keeps the registry on disk. */
class GatewayRegistryTest {
    @get:Rule
    val temp = TemporaryFolder()

    @Test
    fun aGatewayRoundTripsThroughTheRegistryInADirectory() {
        val directory = temp.newFolder("no_backup")
        val gateway = remoteGateway("g1", "wss://gateway.example/api/ws")

        GatewayRegistry.open(directory).use { it.addGateway(gateway) }
        assertTrue("the registry is written into the directory", File(directory, "gateways.json").isFile)

        GatewayRegistry.open(directory).use { reopened ->
            // The only gateway is the focused one.
            assertEquals(listOf(gateway.copy(isActive = true, hasAuthToken = true)), reopened.listGateways())
            assertEquals(File(directory, "gateways.json").path, reopened.configPath())
            reopened.removeGateway("g1")
        }

        GatewayRegistry.open(directory).use { assertEquals(emptyList<GatewayConfig>(), it.listGateways()) }
    }
}
