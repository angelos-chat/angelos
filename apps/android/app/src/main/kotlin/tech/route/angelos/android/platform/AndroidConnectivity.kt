package tech.route.angelos.android.platform

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import tech.route.angelos.android.model.Connectivity
import tech.route.angelos.android.model.ConnectivityEvent
import tech.route.angelos.android.model.ConnectivityTracker
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.flow.map

/** Observes default network availability/changes via [ConnectivityManager]. */
class AndroidConnectivity(context: Context) : Connectivity {
    private val manager = context.getSystemService(ConnectivityManager::class.java)

    override val events: Flow<ConnectivityEvent> = callbackFlow {
        val cm = manager
        if (cm == null) {
            close()
            return@callbackFlow
        }
        val initial = cm.activeNetwork
        val tracker = ConnectivityTracker(initialOnline = initial != null, initialNetworkKey = initial)
        trySend(tracker.initialEvent())
        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                tracker.onAvailable(network)?.let(::trySend)
            }

            override fun onLost(network: Network) {
                tracker.onLost(network)?.let(::trySend)
            }
        }
        cm.registerDefaultNetworkCallback(callback)
        awaitClose { cm.unregisterNetworkCallback(callback) }
    }

    override val networkChanges: Flow<Unit> = events.map { }
}
