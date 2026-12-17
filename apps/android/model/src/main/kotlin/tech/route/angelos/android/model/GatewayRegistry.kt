package tech.route.angelos.android.model

import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.SecretStore
import java.io.File

/** The core's gateway registry (`gateways.json`). */
object GatewayRegistry {
    /**
     * Opens (or starts) the registry kept in [directory]. On Android that is
     * `Context.noBackupFilesDir`, which the system never backs up or transfers to another device.
     * When [secretStore] is supplied, gateway tokens are stored there rather than `gateways.json`.
     * Reads the disk: call it off the main thread.
     */
    fun open(directory: File, secretStore: SecretStore? = null): MultiGatewayManager =
        if (secretStore != null) {
            MultiGatewayManager.withSecretStore(directory.path, secretStore)
        } else {
            MultiGatewayManager(directory.path)
        }
}
