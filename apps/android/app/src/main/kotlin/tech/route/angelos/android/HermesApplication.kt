package tech.route.angelos.android

import android.app.Activity
import android.app.Application
import android.os.Bundle
import android.content.pm.ApplicationInfo
import android.os.Build
import android.os.StrictMode
import android.os.SystemClock
import android.os.Trace
import android.system.Os
import android.util.Log
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.SecretStore
import tech.route.angelos.android.core.initLogging
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ChatCacheStore
import tech.route.angelos.android.model.GatewayRegistry
import tech.route.angelos.android.model.NoChatCacheStore
import tech.route.angelos.android.model.P2pPairingInbox
import tech.route.angelos.android.model.ShareInbox
import tech.route.angelos.android.model.SidebarTrace
import tech.route.angelos.android.model.draftAttachmentFiles
import tech.route.angelos.android.platform.ActiveWorkService
import tech.route.angelos.android.platform.AndroidConnectivity
import tech.route.angelos.android.platform.AndroidNotificationDeliverer
import tech.route.angelos.android.platform.AndroidPreferences
import tech.route.angelos.android.platform.BareKitP2pTransport
import tech.route.angelos.android.platform.CoreTls
import tech.route.angelos.android.platform.EncryptedChatCacheStore
import tech.route.angelos.android.platform.KeystoreSecretStore
import tech.route.angelos.android.platform.SharedFiles
import java.io.File
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.launch

class HermesApplication : Application() {
    /** Work that belongs to the process rather than to a screen (also a notification action's answer). */
    internal val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)

    /**
     * Process-scoped application model backed by the core registry in `noBackupFilesDir`,
     * [KeystoreSecretStore] in `noBackupFilesDir/secrets/` and the chat cache in
     * `noBackupFilesDir/chat-cache/`. Initialised off the main thread at start-up together with the
     * core's TLS and logging.
     */
    lateinit var appModel: Deferred<AppModel>
        private set

    lateinit var notifications: AndroidNotificationDeliverer
        private set

    /**
     * In-memory single-slot handoff from [PairLinkActivity] to [MainActivity] (D8).
     * Initialized synchronously so cold-launch deep links can enqueue before [appModel] completes,
     * using [SystemClock.elapsedRealtime] so the 10-minute TTL keeps advancing across deep sleep.
     */
    val pairingInbox: P2pPairingInbox = P2pPairingInbox(clockMs = SystemClock::elapsedRealtime)

    /** In-memory single-slot handoff from [ShareTargetActivity] to [MainActivity]. */
    val shareInbox: ShareInbox = ShareInbox(clockMs = SystemClock::elapsedRealtime)

    /** [ActiveWorkService] exists in this process: it observes the model itself, so nothing else starts it. */
    @Volatile
    internal var activeWorkServiceRunning = false

    /** Started activities across ALL tasks (`MainActivity`, `BotScreenActivity`, etc.) so opening
     *  `BotScreenActivity` in its own document task never backgrounds the app or suspends P2P (Item 8). */
    private val startedActivities = AtomicInteger(0)
    /** Last foreground state delivered to `AppModel` on the main thread, to coalesce startup/rotation transitions. */
    private var lastReportedForeground: Boolean? = null

    override fun onCreate() {
        super.onCreate()
        val isRobolectric = Build.FINGERPRINT == "robolectric"
        notifications = AndroidNotificationDeliverer(this)
        registerActivityLifecycleCallbacks(
            object : ActivityLifecycleCallbacks {
                override fun onActivityCreated(activity: Activity, savedInstanceState: Bundle?) = Unit
                override fun onActivityStarted(activity: Activity) {
                    // Ignore ephemeral trampolines so warm links/shares never jitter P2P foreground state.
                    if (activity is PairLinkActivity || activity is ShareTargetActivity) return
                    if (startedActivities.incrementAndGet() == 1) {
                        syncProcessForeground()
                    }
                }
                override fun onActivityResumed(activity: Activity) = Unit
                override fun onActivityPaused(activity: Activity) = Unit
                override fun onActivityStopped(activity: Activity) {
                    if (activity is PairLinkActivity || activity is ShareTargetActivity) return
                    val remaining = startedActivities.decrementAndGet().coerceAtLeast(0)
                    if (remaining == 0 && !activity.isChangingConfigurations) {
                        syncProcessForeground()
                    }
                }
                override fun onActivitySaveInstanceState(activity: Activity, outState: Bundle) = Unit
                override fun onActivityDestroyed(activity: Activity) = Unit
            },
        )
        if (!isRobolectric && (applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE != 0)) {
            enableStrictMode()
            // Both variants carry the core's release build, which logs `warn` and above unless
            // RUST_LOG says otherwise; a debug app asks for `info`.
            Os.setenv("RUST_LOG", "info", false)
        }
        appModel = scope.async(Dispatchers.IO) {
            try {
                if (!isRobolectric) {
                    CoreTls.initialize(this@HermesApplication)
                }
                initLogging()
                // Copies an earlier run shared or left half downloaded (downloads kept on the device
                // stay); nothing can share before the model is up.
                SharedFiles.clearStale(this@HermesApplication)
                val secretStore: SecretStore = if (isRobolectric) {
                    RobolectricSecretStore()
                } else {
                    KeystoreSecretStore(File(noBackupFilesDir, "secrets"))
                }
                val manager = GatewayRegistry.open(noBackupFilesDir, secretStore)
                val initialGateways = manager.listGateways()
                Log.i(TAG, "core ready: ${initialGateways.size} gateway(s) in the registry")
                val client = HermesClient(manager)
                if (!isRobolectric) {
                    client.setP2pTransport(BareKitP2pTransport(this@HermesApplication))
                }
                // Chat lists and recent chats, sealed under a Keystore key of their own (Build 10).
                val chatCache: ChatCacheStore = if (isRobolectric) {
                    NoChatCacheStore
                } else {
                    EncryptedChatCacheStore(File(noBackupFilesDir, "chat-cache"))
                }
                // Clean abandoned copies before the first pick, preserving drafts across restarts.
                val kept = chatCache.draftAttachmentFiles()
                File(cacheDir, "chat-attachments").listFiles()?.filter {
                    it !in kept && (it.name.startsWith("chat-pick-") || it.name.startsWith("chat-page-"))
                }?.forEach { it.delete() }
                ShareTargetActivity.clearStaleInbox(this@HermesApplication, keep = kept)
                AppModel(
                    manager = manager,
                    client = client,
                    preferences = AndroidPreferences(this@HermesApplication),
                    connectivity = AndroidConnectivity(this@HermesApplication),
                    notifications = notifications,
                    mainDispatcher = Dispatchers.Main.immediate,
                    ioDispatcher = Dispatchers.IO,
                    sidebarTrace = AndroidSidebarTrace,
                    chatCacheStore = chatCache,
                    initiallyActive = computeInitiallyActive(isRobolectric, startedActivities.get()),
                    initialGateways = initialGateways,
                    clockMs = SystemClock::elapsedRealtime,
                ).also { model ->
                    // Message files downloaded to the device, and the device's Downloads folder.
                    SharedFiles.bindStorage(model.chat, this@HermesApplication)
                    ActiveWorkService.observeModelInProcess(
                        context = this@HermesApplication,
                        model = model,
                        scope = scope,
                        dispatcher = Dispatchers.Main.immediate,
                    )
                    if (startedActivities.get() > 0) {
                        syncProcessForeground()
                    }
                }
            } catch (e: Throwable) {
                Log.e(TAG, "core start-up failed", e)
                throw e
            }
        }
    }

    private fun syncProcessForeground() {
        if (!::appModel.isInitialized) return
        scope.launch(Dispatchers.Main.immediate) {
            val model = runCatching { appModel.await() }.getOrNull() ?: return@launch
            val isForeground = startedActivities.get() > 0
            if (lastReportedForeground == isForeground) return@launch
            lastReportedForeground = isForeground
            if (isForeground) {
                model.onForeground()
            } else {
                model.onBackground()
            }
        }
    }

    /** Debug builds report every StrictMode violation to logcat (tag `StrictMode`). */
    private fun enableStrictMode() {
        StrictMode.setThreadPolicy(StrictMode.ThreadPolicy.Builder().detectAll().penaltyLog().build())
        StrictMode.setVmPolicy(StrictMode.VmPolicy.Builder().detectAll().penaltyLog().build())
        Log.d(TAG, "StrictMode on: thread and VM policies detect all, violations are logged")
    }

    private class RobolectricSecretStore : SecretStore {
        private val secrets = ConcurrentHashMap<String, ByteArray>()
        override fun read(name: String): ByteArray? = secrets[name]
        override fun write(name: String, value: ByteArray) {
            secrets[name] = value
        }
        override fun delete(name: String) {
            secrets.remove(name)
        }
    }

    internal companion object {
        private const val TAG = "Angelos"

        /**
         * Cold headless Android launches (e.g. a BroadcastReceiver or background service with zero
         * started activities) start with `initiallyActive = false` so P2P suspends before any
         * automatic connections run (Item 9). Robolectric service tests that construct the
         * Application directly without launching an Activity keep `true` unless testing cold start.
         */
        internal fun computeInitiallyActive(isRobolectric: Boolean, startedCount: Int): Boolean =
            isRobolectric || startedCount > 0
    }
}

/**
 * Perfetto slices for the Chats list: `sidebar.request` and `sidebar.section` are async (they
 * suspend across threads), `sidebar.rebuild` is the grouping on the projection thread. Names
 * are static; no titles, paths or other content reach the trace.
 */
private object AndroidSidebarTrace : SidebarTrace {
    private val cookies = AtomicInteger()

    override suspend fun <T> request(block: suspend () -> T): T = async("sidebar.request", block)

    override suspend fun <T> section(block: suspend () -> T): T = async("sidebar.section", block)

    override fun <T> project(block: () -> T): T {
        Trace.beginSection("sidebar.rebuild")
        try {
            return block()
        } finally {
            Trace.endSection()
        }
    }

    private suspend fun <T> async(name: String, block: suspend () -> T): T {
        val cookie = cookies.incrementAndGet()
        Trace.beginAsyncSection(name, cookie)
        try {
            return block()
        } finally {
            Trace.endAsyncSection(name, cookie)
        }
    }
}
