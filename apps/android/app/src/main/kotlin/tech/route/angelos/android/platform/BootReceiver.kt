package tech.route.angelos.android.platform

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import tech.route.angelos.android.model.BackgroundWorkSummary

/**
 * After a reboot, starts [ActiveWorkService] again when "Stay connected for notifications" is on,
 * so notifications resume without opening the app. Android allows a `specialUse` foreground
 * service to start from `BOOT_COMPLETED`; the service promotes itself at once and the model's
 * first state decides whether it stays. When Android refuses the start, the user is told in a
 * notification (when those are allowed), not left with a connection that is not there.
 */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != Intent.ACTION_BOOT_COMPLETED) return
        if (!AndroidPreferences.shouldStayConnected(context)) return
        try {
            context.startForegroundService(
                Intent(context, ActiveWorkService::class.java).apply {
                    action = ActiveWorkService.ACTION_SYNC_WORK
                    putExtra(ActiveWorkService.EXTRA_PROMOTE_NOW, true)
                },
            )
        } catch (e: RuntimeException) {
            ActiveWorkService.postBackgroundRefusedNotification(context, BackgroundWorkSummary(stayConnected = true))
        }
    }
}
