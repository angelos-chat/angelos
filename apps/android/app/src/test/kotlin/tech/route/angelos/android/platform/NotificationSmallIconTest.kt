package tech.route.angelos.android.platform

import android.Manifest
import android.app.Application
import android.app.Notification
import android.app.NotificationManager
import android.os.Looper
import androidx.core.content.ContextCompat
import androidx.test.core.app.ApplicationProvider
import tech.route.angelos.android.R
import tech.route.angelos.android.model.AppNotificationFormatter
import tech.route.angelos.android.model.BackgroundWorkSummary
import tech.route.angelos.android.model.NotificationAnswer
import tech.route.angelos.android.model.PromptKind
import tech.route.angelos.android.model.ReplyNotification
import tech.route.angelos.android.model.SessionRef
import tech.route.angelos.android.model.UserNotificationPayload
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class NotificationSmallIconTest {
    private val context: Application
        get() = ApplicationProvider.getApplicationContext()

    private fun assertAngelosIcon(label: String, notification: Notification?) {
        assertNotNull("$label must be posted", notification)
        requireNotNull(notification)
        val expectedAccent = ContextCompat.getColor(context, R.color.notification_accent)
        assertEquals("$label smallIcon", R.drawable.ic_stat_angelos, notification.smallIcon.resId)
        assertEquals("$label color", expectedAccent, notification.color)
        notification.publicVersion?.let { publicVersion ->
            assertEquals("$label publicVersion smallIcon", R.drawable.ic_stat_angelos, publicVersion.smallIcon.resId)
            assertEquals("$label publicVersion color", expectedAccent, publicVersion.color)
        }
    }

    @Test
    fun everyPostedNotificationUsesAngelosLogoSmallIcon() {
        shadowOf(context).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        val nm = context.getSystemService(NotificationManager::class.java)
        val shadowNm = shadowOf(nm)
        val deliverer = AndroidNotificationDeliverer(context)

        val ref = SessionRef("g1", "s1")
        val promptId = AppNotificationFormatter.notificationIdentifier(ref, "req1")
        val promptPayload = UserNotificationPayload(
            identifier = promptId,
            threadIdentifier = AppNotificationFormatter.sessionThreadIdentifier(ref),
            ref = ref,
            requestId = "req1",
            kind = PromptKind.Approval,
            title = "Approval Required",
            subtitle = "Deploy · Work",
            body = "Run tests",
            sound = true,
            choices = listOf("once", "deny"),
        )
        deliverer.deliver(promptPayload)
        val promptPosted = shadowNm.getNotification(promptId, AndroidNotificationDeliverer.NOTIFICATION_ID_PROMPT)
        assertAngelosIcon("prompt", promptPosted)

        val reply = ReplyNotification(
            ref = ref,
            profile = "default",
            title = "Deploy",
            subtitle = "Work",
            body = "Done",
            sound = true,
        )
        deliverer.deliverReply(reply)
        val replyPosted = shadowNm.getNotification(reply.identifier, AndroidNotificationDeliverer.NOTIFICATION_ID_REPLY)
        assertAngelosIcon("reply", replyPosted)

        val answerId = AppNotificationFormatter.notificationIdentifier(ref, "req2")
        deliverer.showAnswerOutcome(ref, "req2", NotificationAnswer.Stale)
        val answerNoticePosted = shadowNm.getNotification(answerId, AndroidNotificationDeliverer.NOTIFICATION_ID_PROMPT)
        assertAngelosIcon("answer notice", answerNoticePosted)

        val controller = Robolectric.buildService(ActiveWorkService::class.java).create()
        try {
            val service = controller.get()
            val activeWork = ActiveWorkService.buildActiveWorkNotification(
                service,
                BackgroundWorkSummary(
                    runningRefs = listOf(ref),
                    gatewayNames = listOf("Work"),
                    primaryRef = ref,
                ),
            )
            assertAngelosIcon("active work", activeWork)

            ActiveWorkService.postStillWaitingNotification(service, "Hermes is waiting")
            val stillWaiting = shadowNm.getNotification(AndroidNotificationDeliverer.NOTIFICATION_ID_STILL_WAITING)
            assertAngelosIcon("still waiting", stillWaiting)

            ActiveWorkService.postBackgroundRefusedNotification(service, BackgroundWorkSummary(stayConnected = true))
            val refused = shadowNm.getNotification(AndroidNotificationDeliverer.NOTIFICATION_ID_BACKGROUND_REFUSED)
            assertAngelosIcon("background refused", refused)
        } finally {
            controller.destroy()
            shadowOf(Looper.getMainLooper()).idle()
        }
    }
}
