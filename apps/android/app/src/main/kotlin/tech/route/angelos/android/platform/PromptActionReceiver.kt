package tech.route.angelos.android.platform

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import tech.route.angelos.android.HermesApplication
import tech.route.angelos.android.model.ChatController
import tech.route.angelos.android.model.NotificationAnswer
import tech.route.angelos.android.model.SessionRef
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

/**
 * Answers an approval from its notification's action (Approve-like choices, Reject;
 * [AndroidNotificationDeliverer.approvalActions]). Not exported: only this app's explicit,
 * immutable PendingIntents reach it, and they carry ids only (gateway, session, request, choice),
 * never the command. The answer goes through [ChatController.answerApprovalFromNotification], with
 * the chat card's guards; the notification then says how it went.
 */
class PromptActionReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val action = PromptAction.from(intent) ?: return
        val app = context.applicationContext as? HermesApplication ?: return
        // `null` only when called outside a delivered broadcast.
        val pending: PendingResult? = goAsync()
        app.scope.launch(Dispatchers.Main.immediate) {
            try {
                handle(app.notifications, action) { app.appModel.await().chat }
            } finally {
                pending?.finish()
            }
        }
    }

    /** One tap on an approval's action, read back from the intent: ids only. */
    data class PromptAction(val ref: SessionRef, val requestId: String, val choice: String, val executionGeneration: Long?) {
        companion object {
            fun from(intent: Intent): PromptAction? {
                if (intent.action != ACTION_ANSWER_APPROVAL) return null
                fun extra(name: String) = intent.getStringExtra(name)?.takeIf { it.isNotBlank() }
                return PromptAction(
                    SessionRef(extra(AndroidNotificationDeliverer.EXTRA_GATEWAY_ID) ?: return null, extra(AndroidNotificationDeliverer.EXTRA_SESSION_ID) ?: return null),
                    extra(AndroidNotificationDeliverer.EXTRA_REQUEST_ID) ?: return null,
                    extra(EXTRA_CHOICE) ?: return null,
                    if (intent.hasExtra(EXTRA_GENERATION)) intent.getLongExtra(EXTRA_GENERATION, 0L) else null,
                )
            }
        }
    }

    companion object {
        const val ACTION_ANSWER_APPROVAL = "tech.route.angelos.android.action.ANSWER_APPROVAL"
        const val EXTRA_GENERATION = "tech.route.angelos.android.extra.EXECUTION_GENERATION"
        const val EXTRA_CHOICE = "tech.route.angelos.android.extra.CHOICE"

        /** Past this the notification says the answer was not sent; it may still land, and withdraws it then. */
        const val ANSWER_TIMEOUT_MS = 8_000L

        /** The action's broadcast: explicit, immutable, one per request and choice. */
        fun pendingIntent(context: Context, ref: SessionRef, requestId: String, choice: String, executionGeneration: Long?): PendingIntent {
            val intent = Intent(context, PromptActionReceiver::class.java).apply {
                action = ACTION_ANSWER_APPROVAL
                // Tells each request's and choice's PendingIntent apart without a request code.
                identifier = listOf(ref.gatewayId, ref.sessionId, requestId, choice, executionGeneration).joinToString("\u001F")
                putExtra(AndroidNotificationDeliverer.EXTRA_GATEWAY_ID, ref.gatewayId)
                putExtra(AndroidNotificationDeliverer.EXTRA_SESSION_ID, ref.sessionId)
                putExtra(AndroidNotificationDeliverer.EXTRA_REQUEST_ID, requestId)
                putExtra(EXTRA_CHOICE, choice)
                executionGeneration?.let { putExtra(EXTRA_GENERATION, it) }
            }
            return PendingIntent.getBroadcast(context, 0, intent, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
        }

        /**
         * Answers [action] through [chat] (the model, once it is up) and shows how it went: the
         * notification says it is sending at once (so a second tap has nothing to press), then is
         * withdrawn, says the request no longer waits, or says why the answer did not go and offers
         * it again. Runs on the main thread.
         */
        suspend fun handle(
            notifications: AndroidNotificationDeliverer,
            action: PromptAction,
            chat: suspend () -> ChatController,
        ): NotificationAnswer {
            notifications.showAnswerSending(action.ref, action.requestId, action.executionGeneration)
            val outcome = withTimeoutOrNull(ANSWER_TIMEOUT_MS) {
                chat().answerApprovalFromNotification(action.ref, action.requestId, action.choice, action.executionGeneration).await()
            } ?: NotificationAnswer.Failed("The gateway did not answer in time.")
            notifications.showAnswerOutcome(action.ref, action.requestId, outcome, action.executionGeneration)
            return outcome
        }
    }
}
