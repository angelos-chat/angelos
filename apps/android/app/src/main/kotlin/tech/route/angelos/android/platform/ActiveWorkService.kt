package tech.route.angelos.android.platform

import android.annotation.SuppressLint
import android.app.Notification
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Binder
import android.os.IBinder
import android.os.PowerManager
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.app.ServiceCompat
import tech.route.angelos.android.platform.AndroidNotificationDeliverer.Companion.withAngelosBrandIcon
import tech.route.angelos.android.HermesApplication
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.BackgroundWorkSummary
import tech.route.angelos.android.model.SessionRef
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * Clock seam for deterministic testing of [ActiveWorkCoordinator]'s grace period and hold timeouts.
 */
fun interface WorkClock {
    fun nowMs(): Long
}

/**
 * Pure coordinator driving [ActiveWorkService]'s per-turn and waiting-request holds, grace period,
 * wake-lock lifecycle, and timeout notices, and the relay
 * switch's hold (A9): while the relay is on the service stays in the foreground, as `specialUse`,
 * whether or not the app is on screen, with no time limit; turns and requests add `dataSync`.
 *
 * Uses [scope]'s virtual delay clock + [clock] so tests can advance virtual time without sleeping
 * wall-clock time.
 */
class ActiveWorkCoordinator(
    private val scope: CoroutineScope,
    private val clock: WorkClock = WorkClock { System.currentTimeMillis() },
    private val turnGraceMs: Long = TURN_GRACE_MS,
    private val waitingHoldLimitMs: Long = WAITING_HOLD_LIMIT_MS,
    private val turnHoldLimitMs: Long = TURN_HOLD_LIMIT_MS,
    private val relayWakeMs: Long = RELAY_WAKE_MS,
    private val activityWakeMs: Long = ACTIVITY_WAKE_MS,
    private val onStartOrUpdateForeground: (BackgroundWorkSummary) -> Unit,
    private val onStopForegroundService: () -> Unit,
    private val onAcquireWakeLock: (Long) -> Unit,
    private val onReleaseWakeLock: () -> Unit,
    private val onInterruptRunning: () -> Unit,
    private val onPostNotice: (String) -> Unit,
    private val onPostTimeoutSystemNotification: (String) -> Unit = {},
    /** Android refused the foreground: the system notification that says so, when notifications allow it. */
    private val onPostRefusedSystemNotification: (BackgroundWorkSummary) -> Unit = {},
) {
    private var latestSummary = BackgroundWorkSummary()
    private var latestAppActive = true

    /** The work this coordinator holds now: what the user stopped, and was not started again, is left out. */
    val summary: BackgroundWorkSummary get() = latestSummary

    /** Work the user stopped: not held again while it stays in the summary; a new run of it is new work. */
    private val stoppedRefs = LinkedHashSet<SessionRef>()

    /** Android refused the foreground: no attempt is made again until the app is on screen or nothing is active. */
    private var refused = false

    /** The work was carried into the background: its wake lock and limits run until it ends. */
    private var carriedAway = false

    /** Active per-turn holds keyed by session ref (acquired when a turn runs while backgrounded). */
    val activeTurnHolds = LinkedHashSet<SessionRef>()

    /** Active waiting-request holds keyed by session ref. */
    val activeWaitingHolds = LinkedHashSet<SessionRef>()

    var isForegroundActive: Boolean = false
        private set

    /**
     * In the foreground for turns or waiting requests (the `dataSync` part), grace included. Taken
     * as the work starts, on screen too, while Android allows the promotion: it may not once the app
     * has left.
     */
    var holdsWork: Boolean = false
        private set

    private var turnWake = false
    private var relayWake = false

    /** A turn's wake lock, or the relay's while the app is off screen. */
    val isWakeLockHeld: Boolean get() = turnWake || relayWake

    /** The relay's drain runs on a 30 s timer, which stops while the CPU sleeps. */
    val isRelayWakeLockHeld: Boolean get() = relayWake

    private var graceJob: Job? = null
    private var relayWakeJob: Job? = null
    private var waitingTimeoutJob: Job? = null
    private var turnTimeoutJob: Job? = null

    fun onStateChanged(summary: BackgroundWorkSummary, appActive: Boolean) {
        if (appActive && !latestAppActive) {
            // On screen again: Android allows a start once more, and the user has seen what was stopped.
            refused = false
            stoppedRefs.clear()
        }
        latestAppActive = appActive
        stoppedRefs.retainAll((summary.runningRefs + summary.waitingRefs).toSet())
        latestSummary = if (stoppedRefs.isEmpty()) summary else summary.without(stoppedRefs)
        reconcile()
    }

    /**
     * Explicit Stop action from the persistent notification or system running-apps UI. It stops
     * the turns; the relay keeps the service while it is switched on (Turn Relay Off ends it). What
     * was stopped is not held again while it still reads as running.
     */
    fun stopFromUser() {
        stoppedRefs += latestSummary.runningRefs + latestSummary.waitingRefs
        latestSummary = latestSummary.without(stoppedRefs)
        dropWorkHolds()
        onInterruptRunning()
        onPostNotice(STOPPED_NOTICE)
        stopUnlessRelaying()
    }

    /**
     * A gateway sent something while the app is closed and the service only stays connected: hold
     * the CPU awake for [activityWakeMs] so the read it starts and its notification finish. Staying
     * connected holds no wake lock otherwise: the socket's packets wake the device.
     */
    fun onGatewayActivity() {
        if (latestAppActive || !latestSummary.stayConnected || !isForegroundActive) return
        if (turnWake || relayWake) return
        onAcquireWakeLock(activityWakeMs)
    }

    /** Android 15 `Service.onTimeout` (the `dataSync` cap) or hold deadline reached. */
    fun onTimeout() {
        dropWorkHolds()
        onPostNotice(STILL_WAITING_NOTICE)
        onPostTimeoutSystemNotification(STILL_WAITING_NOTICE)
        stopUnlessRelaying()
    }

    /**
     * Android refused the service its foreground (a start the background does not allow, a type's
     * time limit used up). The user hears of it once, nothing is held that is not running, and no
     * attempt is made again until the app is on screen. With [workOnly] only the work's type was
     * refused and staying connected still holds the service (`specialUse`); otherwise it ends.
     * [summary] is what the refused promotion was for.
     */
    fun onForegroundRefused(summary: BackgroundWorkSummary = latestSummary, workOnly: Boolean = false) {
        dropWorkHolds()
        onPostNotice(REFUSED_NOTICE)
        onPostRefusedSystemNotification(summary)
        if (workOnly) {
            stoppedRefs += summary.runningRefs + summary.waitingRefs
            latestSummary = latestSummary.without(stoppedRefs)
            return
        }
        refused = true
        isForegroundActive = false
        reconcileRelayWake(false)
        onStopForegroundService()
    }

    private fun dropWorkHolds() {
        graceJob?.cancel()
        graceJob = null
        waitingTimeoutJob?.cancel()
        waitingTimeoutJob = null
        turnTimeoutJob?.cancel()
        turnTimeoutJob = null
        activeTurnHolds.clear()
        activeWaitingHolds.clear()
        releaseWakeLockIfHeld()
        holdsWork = false
        carriedAway = false
    }

    private fun stopUnlessRelaying() {
        if (latestSummary.keepsService) {
            reconcileForeground()
        } else {
            reconcileRelayWake(false)
            stopServiceIfActive()
        }
    }

    private fun reconcile() {
        if (refused) {
            if (latestSummary.isActive) return
            refused = false
        }
        val summary = latestSummary
        val backgrounded = !latestAppActive
        reconcileRelayWake(summary.relayOn && backgrounded)

        if (!summary.hasWork) {
            // All turns and waiting requests finished: release wake lock and stop after short grace.
            carriedAway = false
            activeTurnHolds.clear()
            activeWaitingHolds.clear()
            waitingTimeoutJob?.cancel()
            waitingTimeoutJob = null
            turnTimeoutJob?.cancel()
            turnTimeoutJob = null
            releaseWakeLockIfHeld()
            if (holdsWork) {
                if (graceJob == null) {
                    graceJob = scope.launch {
                        delay(turnGraceMs)
                        graceJob = null
                        if (!latestSummary.hasWork) {
                            holdsWork = false
                            reconcileForeground()
                        }
                    }
                }
                // The relay switched on or off during the grace: the notification says so.
                if (isForegroundActive) onStartOrUpdateForeground(summary)
            } else {
                // Only the relay can hold the service now: on, it is promoted at once; off, it stops.
                reconcileForeground()
            }
            return
        }

        // Work is active: cancel any pending post-turn grace stop.
        graceJob?.cancel()
        graceJob = null

        // The wake lock and the limits are for the background: from the moment the work is carried
        // there, and on until it ends (also if the app comes back).
        if (backgrounded) carriedAway = true

        // Track per-turn holds while backgrounded (or keep existing holds until turn completes).
        if (summary.runningRefs.isNotEmpty()) {
            if (carriedAway) {
                activeTurnHolds.addAll(summary.runningRefs)
                activeTurnHolds.retainAll(summary.runningRefs.toSet())
                acquireWakeLockIfNeeded()
                scheduleTurnTimeoutIfNeeded()
            }
        } else {
            activeTurnHolds.clear()
            turnTimeoutJob?.cancel()
            turnTimeoutJob = null
            releaseWakeLockIfHeld()
        }

        // Track waiting-request holds (30-minute limit in background).
        if (summary.waitingRefs.isNotEmpty()) {
            if (carriedAway) {
                activeWaitingHolds.addAll(summary.waitingRefs)
                activeWaitingHolds.retainAll(summary.waitingRefs.toSet())
                scheduleWaitingTimeoutIfNeeded()
            }
        } else {
            activeWaitingHolds.clear()
            waitingTimeoutJob?.cancel()
            waitingTimeoutJob = null
        }

        // Promoted as the work starts, on screen too: the start a background app is refused is the one it makes later.
        holdsWork = true
        reconcileForeground()
    }

    /** In the foreground while work is held, the relay is on or it stays connected; stopped otherwise. */
    private fun reconcileForeground() {
        if (refused) return
        if (holdsWork || latestSummary.keepsService) {
            isForegroundActive = true
            onStartOrUpdateForeground(latestSummary)
        } else {
            stopServiceIfActive()
        }
    }

    private fun acquireWakeLockIfNeeded() {
        if (!turnWake) {
            turnWake = true
            onAcquireWakeLock(turnHoldLimitMs)
        }
    }

    private fun releaseWakeLockIfHeld() {
        if (turnWake) {
            turnWake = false
            if (relayWake) onAcquireWakeLock(relayWakeMs) else onReleaseWakeLock()
        }
    }

    /**
     * A partial wake lock while the relay is on and the app is off screen, re-armed before it
     * lapses so it never outlives the switch (or the process) by more than [relayWakeMs].
     */
    private fun reconcileRelayWake(wanted: Boolean) {
        if (wanted == relayWake) return
        relayWake = wanted
        if (wanted) {
            onAcquireWakeLock(relayWakeMs)
            relayWakeJob = scope.launch {
                while (true) {
                    delay(relayWakeMs * 9 / 10)
                    onAcquireWakeLock(if (turnWake) maxOf(relayWakeMs, turnHoldLimitMs) else relayWakeMs)
                }
            }
        } else {
            relayWakeJob?.cancel()
            relayWakeJob = null
            if (!turnWake) onReleaseWakeLock()
        }
    }

    private fun scheduleWaitingTimeoutIfNeeded() {
        if (waitingTimeoutJob?.isActive == true) return
        val startedAt = clock.nowMs()
        waitingTimeoutJob = scope.launch {
            delay(waitingHoldLimitMs)
            waitingTimeoutJob = null
            if (clock.nowMs() - startedAt >= waitingHoldLimitMs || activeWaitingHolds.isNotEmpty()) {
                onTimeout()
            }
        }
    }

    private fun scheduleTurnTimeoutIfNeeded() {
        if (turnTimeoutJob?.isActive == true) return
        val startedAt = clock.nowMs()
        turnTimeoutJob = scope.launch {
            delay(turnHoldLimitMs)
            turnTimeoutJob = null
            if (clock.nowMs() - startedAt >= turnHoldLimitMs || activeTurnHolds.isNotEmpty()) {
                onTimeout()
            }
        }
    }

    private fun stopServiceIfActive() {
        if (isForegroundActive) {
            isForegroundActive = false
            onStopForegroundService()
        }
    }

    fun close() {
        cancelTimers()
        activeTurnHolds.clear()
        activeWaitingHolds.clear()
        releaseWakeLockIfHeld()
        reconcileRelayWake(false)
    }

    private fun cancelTimers() {
        graceJob?.cancel()
        graceJob = null
        waitingTimeoutJob?.cancel()
        waitingTimeoutJob = null
        turnTimeoutJob?.cancel()
        turnTimeoutJob = null
    }

    companion object {
        const val TURN_GRACE_MS = 30_000L
        const val WAITING_HOLD_LIMIT_MS = 30L * 60L * 1_000L
        const val TURN_HOLD_LIMIT_MS = 30L * 60L * 1_000L
        const val RELAY_WAKE_MS = 10L * 60L * 1_000L
        const val ACTIVITY_WAKE_MS = 15_000L

        const val STILL_WAITING_NOTICE = "Hermes is still waiting for you. Open the app to answer."
        const val STOPPED_NOTICE = "Background work stopped."
        const val REFUSED_NOTICE = "Android did not let Angelos keep running in the background. Open the app to continue."
    }
}

/**
 * Foreground [Service] holding the process and network awake while a turn runs or a request waits
 * in the background.
 */
class ActiveWorkService : Service() {
    inner class LocalBinder : Binder() {
        val service: ActiveWorkService get() = this@ActiveWorkService
    }

    private val binder = LocalBinder()
    private val serviceScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var wakeLock: PowerManager.WakeLock? = null
    private var modelJob: Job? = null

    lateinit var coordinator: ActiveWorkCoordinator
        private set

    var connectedModel: AppModel? = null
        private set

    /** In the foreground with the start-up notification, before the model's first state. */
    private var placeholderForeground = false

    /** Puts the service in the foreground; tests replace it to have Android refuse. */
    internal var foregroundStarter: (id: Int, notification: Notification, types: Int) -> Unit = { id, notification, types ->
        ServiceCompat.startForeground(this, id, notification, types)
    }

    override fun onCreate() {
        super.onCreate()
        AndroidNotificationDeliverer.ensureChannelsCreated(this)
        coordinator = createCoordinator(serviceScope)
        val app = application as? HermesApplication
        app?.activeWorkServiceRunning = true
        if (app != null) {
            modelJob = serviceScope.launch {
                val model = runCatching { app.appModel.await() }.getOrNull() ?: return@launch
                attachModel(model)
            }
        }
    }

    internal fun createCoordinator(
        scope: CoroutineScope,
        clock: WorkClock = WorkClock { System.currentTimeMillis() },
        turnGraceMs: Long = ActiveWorkCoordinator.TURN_GRACE_MS,
        waitingHoldLimitMs: Long = ActiveWorkCoordinator.WAITING_HOLD_LIMIT_MS,
        turnHoldLimitMs: Long = ActiveWorkCoordinator.TURN_HOLD_LIMIT_MS,
    ): ActiveWorkCoordinator = ActiveWorkCoordinator(
        scope = scope,
        clock = clock,
        turnGraceMs = turnGraceMs,
        waitingHoldLimitMs = waitingHoldLimitMs,
        turnHoldLimitMs = turnHoldLimitMs,
        onStartOrUpdateForeground = { summary -> promoteOrUpdateForeground(summary) },
        onStopForegroundService = {
            connectedModel?.setStayConnectedServiceRunning(false)
            ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
            stopSelf()
        },
        onAcquireWakeLock = { timeoutMs -> acquireWakeLock(timeoutMs) },
        onReleaseWakeLock = { releaseWakeLock() },
        onInterruptRunning = { connectedModel?.chat?.launchInterruptRunningSessions() },
        onPostNotice = { notice -> connectedModel?.chat?.postNotice(notice) },
        onPostTimeoutSystemNotification = { notice -> postStillWaitingNotification(this, notice) },
        onPostRefusedSystemNotification = { summary -> postBackgroundRefusedNotification(this, summary) },
    ).also { this.coordinator = it }

    fun attachModel(model: AppModel, observeScope: CoroutineScope = serviceScope) {
        connectedModel = model
        // Started after a reboot or a reclaim: nothing is on screen until the app opens (unless it already has).
        if (placeholderForeground && !model.chat.screenShown) model.setAppActive(false)
        observeScope.launch {
            model.backgroundWork.collect { summary ->
                coordinator.onStateChanged(summary, model.isAppActive)
                settlePlaceholder()
            }
        }
        observeScope.launch {
            model.chat.gatewayActivity.collect { coordinator.onGatewayActivity() }
        }
        observeScope.launch {
            model.appActive.collect { active ->
                coordinator.onStateChanged(model.backgroundWork.value, active)
            }
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // A null intent is the system restarting the service after it reclaimed the process
        // (`START_STICKY`; a force stop is not followed by one). Only staying connected is restored:
        // work in flight died with the process and is not resumed, and the relay is not restarted
        // here (a reboot does not either). If the opt-in was switched off since, nothing is.
        if (intent == null && !AndroidPreferences.shouldStayConnected(this)) {
            stopSelf(startId)
            return START_NOT_STICKY
        }
        if (intent == null || intent.getBooleanExtra(EXTRA_PROMOTE_NOW, false)) {
            // Started with the promise of a foreground service (after a reboot or a reclaim, or by the
            // app while it is on screen): Android wants the notification within seconds, before the
            // model is ready. The first state the model sends decides after.
            promoteNow(work = intent?.getBooleanExtra(EXTRA_PLACEHOLDER_WORK, false) == true)
        }
        when (intent?.action) {
            ACTION_STOP_WORK -> coordinator.stopFromUser()
            ACTION_RELAY_OFF -> connectedModel?.chat?.groups?.setBotRelayEnabled(false)
            ACTION_STAY_CONNECTED_OFF -> connectedModel?.chat?.setStayConnected(false)
            ACTION_SYNC_WORK -> {
                val model = connectedModel
                if (model != null) {
                    coordinator.onStateChanged(model.backgroundWork.value, model.isAppActive)
                }
            }
        }
        // Restartable after a reclaim only while the user keeps staying connected on.
        return if (AndroidPreferences.shouldStayConnected(this)) START_STICKY else START_NOT_STICKY
    }

    private fun promoteNow(work: Boolean) {
        if (coordinator.isForegroundActive) {
            promoteOrUpdateForeground(coordinator.summary)
            return
        }
        placeholderForeground = true
        promoteOrUpdateForeground(BackgroundWorkSummary(stayConnected = !work), forceWork = work)
        // The model may be ready already (a start by the app): its state came before this promise, so ask it now.
        connectedModel?.let { model ->
            coordinator.onStateChanged(model.backgroundWork.value, model.isAppActive)
            settlePlaceholder()
        }
    }

    /** The first state decided what the start-up notification was for: if nothing needs the service, it ends. */
    private fun settlePlaceholder() {
        if (!placeholderForeground) return
        placeholderForeground = false
        if (!coordinator.isForegroundActive) {
            ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
            stopSelf()
        }
    }

    override fun onBind(intent: Intent?): IBinder = binder

    override fun onTimeout(startId: Int) {
        coordinator.onTimeout()
    }

    override fun onTimeout(startId: Int, fgsType: Int) {
        coordinator.onTimeout()
    }

    override fun onDestroy() {
        connectedModel?.setStayConnectedServiceRunning(false)
        (application as? HermesApplication)?.activeWorkServiceRunning = false
        modelJob?.cancel()
        coordinator.close()
        releaseWakeLock()
        serviceScope.cancel()
        super.onDestroy()
    }

    /**
     * Puts the service in the foreground with [summary]'s notification, or tells the coordinator
     * Android refused: it ends or narrows the service and says so, rather than keep a service that
     * is not in the foreground (and that Android would then crash for never promoting). [forceWork]
     * is a start for work that no state has described yet.
     */
    private fun promoteOrUpdateForeground(summary: BackgroundWorkSummary, forceWork: Boolean = false) {
        val work = coordinator.holdsWork || forceWork
        if (startForeground(summary, foregroundTypes(work, summary.keepsService))) {
            connectedModel?.setStayConnectedServiceRunning(summary.stayConnected)
            return
        }
        if (work && summary.keepsService) {
            // The work's type may be what Android refused (its time limit used up): staying connected goes on.
            if (startForeground(summary.withoutWork(), foregroundTypes(false, true))) {
                connectedModel?.setStayConnectedServiceRunning(summary.stayConnected)
                coordinator.onForegroundRefused(summary, workOnly = true)
                return
            }
        }
        connectedModel?.setStayConnectedServiceRunning(false)
        coordinator.onForegroundRefused(summary)
    }

    private fun startForeground(summary: BackgroundWorkSummary, types: Int): Boolean {
        val notification = buildActiveWorkNotification(this, summary)
        return try {
            foregroundStarter(AndroidNotificationDeliverer.NOTIFICATION_ID_ACTIVE_WORK, notification, types)
            NotificationManagerCompat.from(this).cancel(AndroidNotificationDeliverer.NOTIFICATION_ID_BACKGROUND_REFUSED)
            true
        } catch (e: RuntimeException) {
            // The platform's own words (the exception's class and message) carry no chat content.
            Log.w(TAG, "the foreground was refused (${e.javaClass.simpleName}): ${e.message}")
            false
        }
    }

    /** Re-arms the one wake lock: a second hold extends it rather than stacking. */
    private fun acquireWakeLock(timeoutMs: Long) {
        val lock = wakeLock ?: run {
            val pm = getSystemService(PowerManager::class.java) ?: return
            pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, WAKE_LOCK_TAG).apply { setReferenceCounted(false) }
        }
        lock.acquire(timeoutMs)
        wakeLock = lock
    }

    private fun releaseWakeLock() {
        val lock = wakeLock ?: return
        wakeLock = null
        if (lock.isHeld) {
            runCatching { lock.release() }
        }
    }

    val isWakeLockHeld: Boolean
        get() = wakeLock?.isHeld == true || coordinator.isWakeLockHeld

    companion object {
        const val ACTION_SYNC_WORK = "tech.route.angelos.android.action.SYNC_ACTIVE_WORK"
        const val ACTION_STOP_WORK = "tech.route.angelos.android.action.STOP_ACTIVE_WORK"
        const val ACTION_RELAY_OFF = "tech.route.angelos.android.action.RELAY_OFF"
        const val ACTION_STAY_CONNECTED_OFF = "tech.route.angelos.android.action.STAY_CONNECTED_OFF"
        /** Promote to the foreground at once: a start that promised it (after a reboot, or by the app on screen). */
        const val EXTRA_PROMOTE_NOW = "tech.route.angelos.android.extra.PROMOTE_NOW"

        /** The start is for a turn or a request, not for staying connected: the notification before the first state is `dataSync`'s. */
        const val EXTRA_PLACEHOLDER_WORK = "tech.route.angelos.android.extra.PLACEHOLDER_WORK"
        const val WAKE_LOCK_TAG = "talarim:active_work"
        private const val TAG = "Angelos"

        /**
         * The types passed to `startForeground` (§3.12): only those the service needs now. The
         * relay and staying connected are `specialUse` (no time limit, and they leave `dataSync`'s
         * 6-hour cap to turns).
         */
        fun foregroundTypes(holdsWork: Boolean, keepsService: Boolean): Int {
            var types = 0
            if (holdsWork) types = types or ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
            if (keepsService) types = types or ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE
            return if (types == 0) ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC else types
        }

        /**
         * Starts the service when work, the relay or staying connected needs it. Android forbids
         * most foreground starts once the app has left the screen, so this starts it while the app is
         * on screen: as the work starts, on the relay's switch, or at launch when either was left on.
         * What Android refuses is said once ([ActiveWorkStarter]).
         */
        fun observeModelInProcess(
            context: Context,
            model: AppModel,
            scope: CoroutineScope,
            dispatcher: CoroutineDispatcher = Dispatchers.Main.immediate,
        ) {
            val starter = ActiveWorkStarter(
                startForegroundService = { context.startForegroundService(it) },
                serviceIntent = { Intent(context, ActiveWorkService::class.java) },
                isServiceRunning = { (context.applicationContext as? HermesApplication)?.activeWorkServiceRunning == true },
                onRefused = { summary ->
                    model.chat.postNotice(ActiveWorkCoordinator.REFUSED_NOTICE)
                    postBackgroundRefusedNotification(context, summary)
                },
            )
            scope.launch(dispatcher) {
                model.backgroundWork.collect { summary ->
                    starter.sync(summary, model.isAppActive)
                }
            }
            scope.launch(dispatcher) {
                model.appActive.collect { active ->
                    starter.sync(model.backgroundWork.value, active)
                }
            }
        }

        fun buildActiveWorkNotification(
            context: Context,
            summary: BackgroundWorkSummary,
        ): Notification {
            AndroidNotificationDeliverer.ensureChannelsCreated(context)
            val openPendingIntent = summary.primaryRef?.let { ref ->
                AndroidNotificationDeliverer.openSessionPendingIntent(context, ref)
            } ?: PendingIntent.getActivity(
                context,
                0,
                Intent(context, MainActivity::class.java).apply {
                    flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
                },
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )

            val stopIntent = Intent(context, ActiveWorkService::class.java).apply {
                action = ACTION_STOP_WORK
            }
            val stopPendingIntent = PendingIntent.getService(
                context,
                1,
                stopIntent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )

            val contentText = summary.notificationText.ifEmpty { "Hermes is working in the background" }

            val builder = NotificationCompat.Builder(context, AndroidNotificationDeliverer.CHANNEL_ACTIVE_WORK)
                .withAngelosBrandIcon(context)
                .setContentTitle(context.getString(R.string.app_name))
                .setContentText(contentText)
                .setOngoing(true)
                .setSilent(true)
                .setOnlyAlertOnce(true)
                .setCategory(NotificationCompat.CATEGORY_SERVICE)
                .setPriority(NotificationCompat.PRIORITY_LOW)
                .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
                .setContentIntent(openPendingIntent)
                .addAction(
                    NotificationCompat.Action.Builder(
                        R.drawable.ic_destination_chats,
                        "Open",
                        openPendingIntent,
                    ).build(),
                )
            // Stop ends turns; with nothing but staying connected there is nothing to stop.
            if (summary.hasWork || summary.relayOn || !summary.stayConnected) {
                builder.addAction(
                    NotificationCompat.Action.Builder(
                        R.drawable.ic_destination_chats,
                        "Stop",
                        stopPendingIntent,
                    ).build(),
                )
            }
            if (summary.stayConnected && !summary.relayOn) {
                val offIntent = PendingIntent.getService(
                    context,
                    4,
                    Intent(context, ActiveWorkService::class.java).apply { action = ACTION_STAY_CONNECTED_OFF },
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                )
                builder.addAction(
                    NotificationCompat.Action.Builder(
                        R.drawable.ic_destination_chats,
                        "Turn off",
                        offIntent,
                    ).build(),
                )
            }
            if (summary.relayOn) {
                val relayOffIntent = PendingIntent.getService(
                    context,
                    3,
                    Intent(context, ActiveWorkService::class.java).apply { action = ACTION_RELAY_OFF },
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                )
                builder.addAction(
                    NotificationCompat.Action.Builder(
                        R.drawable.ic_destination_chats,
                        "Turn Relay Off",
                        relayOffIntent,
                    ).build(),
                )
            }
            return builder.build()
        }

        @SuppressLint("MissingPermission")
        fun postStillWaitingNotification(context: Context, message: String) {
            if (!AndroidNotificationDeliverer.hasPostNotificationsPermission(context)) return
            AndroidNotificationDeliverer.ensureChannelsCreated(context)
            val openIntent = PendingIntent.getActivity(
                context,
                2,
                Intent(context, MainActivity::class.java).apply {
                    flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
                },
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
            val notification = NotificationCompat.Builder(
                context,
                AndroidNotificationDeliverer.CHANNEL_ACTIVE_WORK,
            )
                .withAngelosBrandIcon(context)
                .setContentTitle("Hermes is still waiting")
                .setContentText(message)
                .setAutoCancel(true)
                .setContentIntent(openIntent)
                .build()
            NotificationManagerCompat.from(context).notify(
                AndroidNotificationDeliverer.NOTIFICATION_ID_STILL_WAITING,
                notification,
            )
        }

        /**
         * Android refused to keep the app running in the background for [summary]'s work or its
         * staying connected: says so in the user's language, with no chat content, and opens the
         * app when tapped. Nothing is posted when notifications are denied (the in-app notice
         * remains); one replaces the last.
         */
        @SuppressLint("MissingPermission")
        fun postBackgroundRefusedNotification(context: Context, summary: BackgroundWorkSummary) {
            if (!AndroidNotificationDeliverer.hasPostNotificationsPermission(context)) return
            AndroidNotificationDeliverer.ensureChannelsCreated(context)
            val openIntent = PendingIntent.getActivity(
                context,
                5,
                Intent(context, MainActivity::class.java).apply {
                    flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
                },
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
            val text = context.getString(
                if (summary.stayConnected && !summary.hasWork) {
                    R.string.background_refused_stay_connected
                } else {
                    R.string.background_refused_work
                },
            )
            val notification = NotificationCompat.Builder(context, AndroidNotificationDeliverer.CHANNEL_ACTIVE_WORK)
                .withAngelosBrandIcon(context)
                .setContentTitle(context.getString(R.string.background_refused_title))
                .setContentText(text)
                .setStyle(NotificationCompat.BigTextStyle().bigText(text))
                .setAutoCancel(true)
                .setOnlyAlertOnce(true)
                .setContentIntent(openIntent)
                .build()
            NotificationManagerCompat.from(context).notify(
                AndroidNotificationDeliverer.NOTIFICATION_ID_BACKGROUND_REFUSED,
                notification,
            )
        }
    }
}

/** What [ActiveWorkService] holds with `runningRefs` and `waitingRefs` set aside; the rest stays as it was. */
private fun BackgroundWorkSummary.without(refs: Set<SessionRef>): BackgroundWorkSummary {
    val running = runningRefs.filterNot { it in refs }
    val waiting = waitingRefs.filterNot { it in refs }
    return copy(
        runningRefs = running,
        waitingRefs = waiting,
        gatewayNames = if (running.isEmpty() && waiting.isEmpty()) emptyList() else gatewayNames,
        primaryRef = primaryRef?.takeUnless { it in refs },
    )
}

private fun BackgroundWorkSummary.withoutWork(): BackgroundWorkSummary =
    without((runningRefs + waitingRefs).toSet())

/**
 * Asks for [ActiveWorkService] from the app's own process, at the moments Android allows a
 * foreground start: while the app is on screen, as turns or requests start, on the relay's switch,
 * or at launch when the relay or staying connected was left on. One start covers the episode: the
 * service observes the model itself from then on, so nothing starts it again from the background
 * (the start Android forbids), after the user stopped it or after its time ran out. A service that
 * already exists (started by a reboot, or restarted by the system) is left alone.
 *
 * When Android refuses a start ([startForegroundService] throws) the user is told once
 * ([onRefused]) and nothing is tried again until the app is on screen, which is when a start is
 * allowed again: no retry loop. A refused start never counts as started.
 */
internal class ActiveWorkStarter(
    private val startForegroundService: (Intent) -> Unit,
    private val serviceIntent: () -> Intent,
    private val isServiceRunning: () -> Boolean,
    private val onRefused: (BackgroundWorkSummary) -> Unit,
) {
    private var requested = false
    private var refused = false
    private var onScreen = true

    fun sync(summary: BackgroundWorkSummary, appActive: Boolean) {
        val cameOn = appActive && !onScreen
        onScreen = appActive
        if (!summary.isActive) {
            requested = false
            refused = false
            return
        }
        if (cameOn && !isServiceRunning()) {
            requested = false
            refused = false
        }
        if (requested || refused || isServiceRunning()) return
        val intent = serviceIntent().apply {
            action = ActiveWorkService.ACTION_SYNC_WORK
            putExtra(ActiveWorkService.EXTRA_PROMOTE_NOW, true)
            putExtra(ActiveWorkService.EXTRA_PLACEHOLDER_WORK, summary.hasWork && !summary.keepsService)
        }
        try {
            startForegroundService(intent)
            requested = true
        } catch (e: RuntimeException) {
            refused = true
            Log.w("Angelos", "the foreground start was refused (${e.javaClass.simpleName}): ${e.message}")
            onRefused(summary)
        }
    }
}
