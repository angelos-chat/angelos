package tech.route.angelos.android.platform

import android.Manifest
import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.app.Person
import androidx.core.content.ContextCompat
import androidx.core.content.pm.ShortcutInfoCompat
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.core.graphics.drawable.IconCompat
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.core.KanbanNeedKind
import tech.route.angelos.android.model.AppNotificationFormatter
import tech.route.angelos.android.model.KanbanNotificationPayload
import tech.route.angelos.android.model.KanbanTaskTarget
import tech.route.angelos.android.model.NotificationAnswer
import tech.route.angelos.android.model.NotificationAuthorizationStatus
import tech.route.angelos.android.model.NotificationDelivering
import tech.route.angelos.android.model.PromptKind
import tech.route.angelos.android.model.ReplyNotification
import tech.route.angelos.android.model.SessionRef
import tech.route.angelos.android.model.UserNotificationPayload
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * Android NotificationManager implementation of [NotificationDelivering].
 *
 * - Creates the waiting-request channels (Approvals, Questions, Passwords & Secrets) and the
 *   foreground-service Active Work channel once.
 * - Requests `POST_NOTIFICATIONS` lazily the first time a notification would actually be posted,
 *   not eagerly on launch.
 * - Posts conversation-style (`NotificationCompat.MessagingStyle`) notifications associated with a
 *   long-lived dynamic shortcut per session, with private lock-screen content (`VISIBILITY_PRIVATE`
 *   and a public fallback notification).
 * - Carries the current pending badge count via `setNumber(pendingCount)` and
 *   `setBadgeIconType(BADGE_ICON_SMALL)` and withdraws delivered notifications on answer/settle.
 * - Offers an approval's answers ([approvalActions], [PromptActionReceiver]) and shows how an
 *   answer from there went ([showAnswerSending], [showAnswerOutcome]); every other kind is Open only.
 */
class AndroidNotificationDeliverer(
    private val context: Context,
) : NotificationDelivering {
    private val notificationManager: NotificationManager? =
        context.getSystemService(NotificationManager::class.java)
    private val compatManager: NotificationManagerCompat =
        NotificationManagerCompat.from(context)

    private var activationHandler: ((SessionRef) -> Unit)? = null
    private var pendingActivation: SessionRef? = null
    private var kanbanActivationHandler: ((KanbanTaskTarget) -> Unit)? = null
    private var pendingKanbanActivation: KanbanTaskTarget? = null
    private var didRequestAuth = false
    private var permissionAsked = false

    private val _shouldPromptPermission = MutableStateFlow(false)
    /** Observed by the active UI to launch the system `POST_NOTIFICATIONS` permission dialog once. */
    val shouldPromptPermission: StateFlow<Boolean> = _shouldPromptPermission.asStateFlow()

    /** Active delivered payloads keyed by their stable prompt notification identifier. */
    private val deliveredPayloads = LinkedHashMap<String, UserNotificationPayload>()
    private val pendingKanban = LinkedHashMap<String, KanbanNotificationPayload>()
    private var currentBadgeCount = 0

    init {
        ensureChannelsCreated(context)
    }

    override fun setActivationHandler(handler: (SessionRef) -> Unit) {
        activationHandler = handler
        pendingActivation?.let { pendingActivation = null; handler(it) }
    }

    override fun setKanbanActivationHandler(handler: (KanbanTaskTarget) -> Unit) {
        kanbanActivationHandler = handler
        pendingKanbanActivation?.let { pendingKanbanActivation = null; handler(it) }
    }

    override fun requestAuthorizationIfNeeded() {
        if (hasPostNotificationsPermission(context)) {
            _shouldPromptPermission.value = false
            return
        }
        if (!didRequestAuth) {
            didRequestAuth = true
            _shouldPromptPermission.value = true
        }
    }

    /**
     * The permission was asked outside this lazy flow (the onboarding, Settings ▸ Permissions): a
     * refusal there is not asked again at the first notification.
     */
    fun onPermissionAskedElsewhere(granted: Boolean) {
        didRequestAuth = true
        onPermissionRequestResult(granted)
    }

    fun onPermissionRequestResult(granted: Boolean) {
        permissionAsked = true
        _shouldPromptPermission.value = false
        if (granted) {
            repostAllDelivered()
            drainPendingKanban()
        }
    }

    override suspend fun authorizationStatus(): NotificationAuthorizationStatus {
        if (hasPostNotificationsPermission(context)) {
            return if (compatManager.areNotificationsEnabled()) {
                NotificationAuthorizationStatus.Authorized
            } else {
                NotificationAuthorizationStatus.Denied
            }
        }
        return if (permissionAsked || didRequestAuth) {
            NotificationAuthorizationStatus.Denied
        } else {
            NotificationAuthorizationStatus.NotDetermined
        }
    }

    @SuppressLint("MissingPermission")
    override fun deliver(payload: UserNotificationPayload) {
        deliveredPayloads[payload.identifier] = payload
        if (!hasPostNotificationsPermission(context)) {
            requestAuthorizationIfNeeded()
            return
        }
        postNotification(payload)
    }

    override fun withdraw(identifiers: List<String>) {
        if (identifiers.isEmpty()) return
        for (id in identifiers) {
            deliveredPayloads.remove(id)
            compatManager.cancel(id, NOTIFICATION_ID_PROMPT)
        }
    }

    @SuppressLint("MissingPermission")
    override fun deliverReply(notification: ReplyNotification) {
        if (!hasPostNotificationsPermission(context)) return
        compatManager.notify(notification.identifier, NOTIFICATION_ID_REPLY, buildReplyNotification(context, notification))
    }

    override fun withdrawReplies(refs: List<SessionRef>) {
        for (ref in refs) compatManager.cancel(ReplyNotification.identifier(ref), NOTIFICATION_ID_REPLY)
    }

    @SuppressLint("MissingPermission")
    override fun deliverKanban(payload: KanbanNotificationPayload) {
        if (!hasPostNotificationsPermission(context)) {
            pendingKanban[payload.identifier] = payload
            requestAuthorizationIfNeeded()
            return
        }
        pendingKanban.remove(payload.identifier)
        compatManager.notify(payload.identifier, NOTIFICATION_ID_KANBAN, buildKanbanNotification(context, payload))
    }

    override fun withdrawKanban(identifiers: List<String>) {
        for (id in identifiers) {
            pendingKanban.remove(id)
            compatManager.cancel(id, NOTIFICATION_ID_KANBAN)
        }
    }

    @SuppressLint("MissingPermission")
    override fun updateDock(pendingCount: Int, requestAttention: Boolean) {
        val previous = currentBadgeCount
        currentBadgeCount = pendingCount.coerceAtLeast(0)
        if (currentBadgeCount == 0 && deliveredPayloads.isEmpty()) {
            return
        }
        if (previous != currentBadgeCount && hasPostNotificationsPermission(context)) {
            repostAllDelivered()
        }
    }

    fun handleNotificationTap(ref: SessionRef) {
        val handler = activationHandler
        if (handler != null) {
            handler(ref)
        } else {
            pendingActivation = ref
        }
    }

    fun handleKanbanTap(target: KanbanTaskTarget) {
        val handler = kanbanActivationHandler
        if (handler != null) handler(target) else pendingKanbanActivation = target
    }

    fun handleIntent(intent: Intent?): Boolean {
        if (intent == null) return false
        if (intent.action == ACTION_OPEN_KANBAN_TASK) {
            val gatewayId = intent.getStringExtra(EXTRA_GATEWAY_ID)?.takeIf { it.isNotBlank() } ?: return false
            val board = intent.getStringExtra(EXTRA_BOARD_SLUG)?.takeIf { it.isNotBlank() } ?: return false
            val taskId = intent.getStringExtra(EXTRA_TASK_ID)?.takeIf { it.isNotBlank() } ?: return false
            handleKanbanTap(KanbanTaskTarget(gatewayId, board, taskId))
            return true
        }
        val gatewayId = intent.getStringExtra(EXTRA_GATEWAY_ID)?.takeIf { it.isNotBlank() } ?: return false
        val sessionId = intent.getStringExtra(EXTRA_SESSION_ID)?.takeIf { it.isNotBlank() } ?: return false
        handleNotificationTap(SessionRef(gatewayId, sessionId))
        return true
    }

    @SuppressLint("MissingPermission")
    private fun repostAllDelivered() {
        if (!hasPostNotificationsPermission(context)) return
        for (payload in deliveredPayloads.values.toList()) postNotification(payload)
    }

    @SuppressLint("MissingPermission")
    private fun drainPendingKanban() {
        if (!hasPostNotificationsPermission(context) || pendingKanban.isEmpty()) return
        val queued = pendingKanban.values.toList()
        pendingKanban.clear()
        for (payload in queued) {
            compatManager.notify(payload.identifier, NOTIFICATION_ID_KANBAN, buildKanbanNotification(context, payload))
        }
    }

    @SuppressLint("MissingPermission")
    private fun postNotification(payload: UserNotificationPayload, status: String? = null, answers: Boolean = true) {
        val notification = buildPromptNotification(
            context = context,
            payload = payload,
            badgeCount = currentBadgeCount,
            status = status,
            answers = answers,
        )
        compatManager.notify(payload.identifier, NOTIFICATION_ID_PROMPT, notification)
    }

    /** An approval's action was tapped: its notification says the answer is on its way, with nothing more to press. */
    fun showAnswerSending(ref: SessionRef, requestId: String, executionGeneration: Long?) {
        val payload = deliveredPayloads[AppNotificationFormatter.notificationIdentifier(ref, requestId)] ?: return
        if (payload.executionGeneration != executionGeneration || !hasPostNotificationsPermission(context)) return
        postNotification(payload, status = context.getString(R.string.chat_prompt_sending), answers = false)
    }

    /**
     * How answering from the notification went. Sent: the chat already withdrew it. On its way
     * elsewhere: it keeps saying so until that answer withdraws it. Stale: it says the request no
     * longer waits and goes after a while. Unknown (the app was restarted): it asks to open the
     * chat. Failed: it says why and offers the answers again.
     */
    @SuppressLint("MissingPermission")
    fun showAnswerOutcome(ref: SessionRef, requestId: String, outcome: NotificationAnswer, executionGeneration: Long? = null) {
        val id = AppNotificationFormatter.notificationIdentifier(ref, requestId)
        deliveredPayloads[id]?.let { if (it.executionGeneration != executionGeneration) return }
        if (outcome is NotificationAnswer.Sent) {
            withdraw(listOf(id))
            return
        }
        if (outcome == NotificationAnswer.InFlight || !hasPostNotificationsPermission(context)) return
        val payload = deliveredPayloads[id]
        if (outcome is NotificationAnswer.Failed && payload != null) {
            postNotification(payload, status = context.getString(R.string.chat_prompt_failed, outcome.message))
            return
        }
        // Stale, Unknown, or a failure for a request this process no longer tracks: no answers.
        deliveredPayloads.remove(id)
        val stale = outcome == NotificationAnswer.Stale
        val text = context.getString(if (stale) R.string.notification_no_longer_waiting else R.string.notification_open_to_answer)
        compatManager.notify(id, NOTIFICATION_ID_PROMPT, buildAnswerNoticeNotification(context, ref, requestId, payload?.title, text, timeout = stale))
    }

    companion object {
        const val CHANNEL_APPROVALS = "talarim.prompts.approvals"
        const val CHANNEL_QUESTIONS = "talarim.prompts.questions"
        const val CHANNEL_SECRETS = "talarim.prompts.secrets"
        const val CHANNEL_ACTIVE_WORK = "talarim.service.active_work"
        const val CHANNEL_REPLIES = "talarim.replies"

        const val PUBLIC_LOCKSCREEN_TEXT = "Hermes is waiting for you"

        const val ACTION_OPEN_SESSION = "tech.route.angelos.android.action.OPEN_SESSION"
        const val ACTION_OPEN_KANBAN_TASK = "tech.route.angelos.android.action.OPEN_KANBAN_TASK"
        const val EXTRA_GATEWAY_ID = "tech.route.angelos.android.extra.GATEWAY_ID"
        const val EXTRA_SESSION_ID = "tech.route.angelos.android.extra.SESSION_ID"
        const val EXTRA_REQUEST_ID = "tech.route.angelos.android.extra.REQUEST_ID"
        const val EXTRA_BOARD_SLUG = "tech.route.angelos.android.extra.BOARD_SLUG"
        const val EXTRA_TASK_ID = "tech.route.angelos.android.extra.TASK_ID"

        const val NOTIFICATION_ID_PROMPT = 4100
        const val NOTIFICATION_ID_ACTIVE_WORK = 4200
        const val NOTIFICATION_ID_STILL_WAITING = 4201
        const val NOTIFICATION_ID_BACKGROUND_REFUSED = 4202
        const val NOTIFICATION_ID_REPLY = 4300
        const val NOTIFICATION_ID_KANBAN = 4400
        const val PUBLIC_REPLY_TEXT = "New reply from Hermes"

        fun hasPostNotificationsPermission(context: Context): Boolean =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) ==
                    PackageManager.PERMISSION_GRANTED
            } else {
                true
            }

        fun channelIdFor(kind: PromptKind): String = when (kind) {
            PromptKind.Approval -> CHANNEL_APPROVALS
            PromptKind.Clarify -> CHANNEL_QUESTIONS
            PromptKind.Sudo, PromptKind.Secret -> CHANNEL_SECRETS
        }

        /** Kanban channels per D8: input → Questions, review → Approvals (no approval actions). */
        fun kanbanChannelIdFor(kind: KanbanNeedKind): String = when (kind) {
            KanbanNeedKind.INPUT -> CHANNEL_QUESTIONS
            KanbanNeedKind.REVIEW -> CHANNEL_APPROVALS
        }

        fun ensureChannelsCreated(context: Context) {
            val manager = context.getSystemService(NotificationManager::class.java) ?: return
            val channels = listOf(
                NotificationChannel(
                    CHANNEL_APPROVALS,
                    "Approvals",
                    NotificationManager.IMPORTANCE_HIGH,
                ).apply {
                    description = "Command and tool execution approval prompts"
                    lockscreenVisibility = Notification.VISIBILITY_PRIVATE
                    setShowBadge(true)
                },
                NotificationChannel(
                    CHANNEL_QUESTIONS,
                    "Questions",
                    NotificationManager.IMPORTANCE_HIGH,
                ).apply {
                    description = "Clarification questions from Hermes"
                    lockscreenVisibility = Notification.VISIBILITY_PRIVATE
                    setShowBadge(true)
                },
                NotificationChannel(
                    CHANNEL_SECRETS,
                    "Passwords and Secrets",
                    NotificationManager.IMPORTANCE_HIGH,
                ).apply {
                    description = "Sudo password and secret prompts"
                    lockscreenVisibility = Notification.VISIBILITY_PRIVATE
                    setShowBadge(true)
                },
                NotificationChannel(
                    CHANNEL_REPLIES,
                    "Replies",
                    NotificationManager.IMPORTANCE_DEFAULT,
                ).apply {
                    description = "New replies and messages in your chats"
                    lockscreenVisibility = Notification.VISIBILITY_PRIVATE
                    setShowBadge(true)
                },
                NotificationChannel(
                    CHANNEL_ACTIVE_WORK,
                    "Active Work",
                    NotificationManager.IMPORTANCE_LOW,
                ).apply {
                    description = "Ongoing background turns and waiting requests"
                    setSound(null, null)
                    enableVibration(false)
                    setShowBadge(false)
                },
            )
            manager.createNotificationChannels(channels)
        }

        fun openSessionIntent(context: Context, ref: SessionRef, requestId: String? = null): Intent =
            Intent(context, MainActivity::class.java).apply {
                action = ACTION_OPEN_SESSION
                flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
                putExtra(EXTRA_GATEWAY_ID, ref.gatewayId)
                putExtra(EXTRA_SESSION_ID, ref.sessionId)
                if (requestId != null) {
                    putExtra(EXTRA_REQUEST_ID, requestId)
                }
            }

        fun openSessionPendingIntent(
            context: Context,
            ref: SessionRef,
            requestId: String? = null,
        ): PendingIntent {
            val intent = openSessionIntent(context, ref, requestId)
            val requestCode = (ref.gatewayId + "::" + ref.sessionId + "::" + (requestId ?: "")).hashCode()
            return PendingIntent.getActivity(
                context,
                requestCode,
                intent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
        }

        /** How much of an approval the notification can show whole: past it, Approve waits for the chat. */
        const val APPROVAL_READABLE_BODY = 300

        /** How long "no longer waiting" stays. */
        const val STALE_NOTICE_TIMEOUT_MS = 10_000L

        /**
         * An approval's answers on its notification, in the chat card's words (owner request,
         * 2026-11-25; plan §4.5 had Open only): the first allowing choice the gateway offers and
         * Reject. Allowing needs the device unlocked (`setAuthenticationRequired`); Reject does not,
         * so a locked phone can still stop a command. Allowing is offered only while the
         * notification shows the whole description and command ([APPROVAL_READABLE_BODY]): it must
         * be read before it is allowed, as on the card. On the lock screen the notification stays
         * private, and its public version has no actions. Each action is an explicit, immutable
         * broadcast to [PromptActionReceiver] carrying ids only. Every other kind is Open only;
         * secrets are never entered in a notification.
         */
        fun approvalActions(context: Context, payload: UserNotificationPayload): List<NotificationCompat.Action> {
            if (payload.kind != PromptKind.Approval) return emptyList()
            val allow = payload.choices.firstOrNull { it != "deny" }?.takeIf { payload.body.length <= APPROVAL_READABLE_BODY }
            val reject = "deny".takeIf { it in payload.choices }
            return listOfNotNull(allow, reject).map { choice ->
                NotificationCompat.Action.Builder(
                    R.drawable.ic_destination_chats,
                    approvalLabel(context, choice),
                    PromptActionReceiver.pendingIntent(context, payload.ref, payload.requestId, choice, payload.executionGeneration),
                )
                    .setAuthenticationRequired(choice != "deny")
                    .setShowsUserInterface(false)
                    .build()
            }
        }

        /** The chat card's words for a choice (`ChatPromptCards.approvalLabel`). */
        fun approvalLabel(context: Context, choice: String): String = when (choice) {
            "once" -> context.getString(R.string.chat_approval_once)
            "session" -> context.getString(R.string.chat_approval_session)
            "always" -> context.getString(R.string.chat_approval_always)
            "deny" -> context.getString(R.string.chat_approval_deny)
            else -> choice.replaceFirstChar { it.titlecase() }
        }

        private fun openAction(context: Context, contentIntent: PendingIntent) = NotificationCompat.Action.Builder(
            R.drawable.ic_destination_chats,
            context.getString(R.string.notification_open),
            contentIntent,
        ).build()

        /** Applies the Angelos status-bar silhouette and brand shade tint to [this] notification builder. */
        internal fun NotificationCompat.Builder.withAngelosBrandIcon(context: Context): NotificationCompat.Builder =
            setSmallIcon(R.drawable.ic_stat_angelos)
                .setColor(ContextCompat.getColor(context, R.color.notification_accent))

        /** What replaces a request's notification once it cannot be answered from there: [text], and Open. */
        fun buildAnswerNoticeNotification(
            context: Context,
            ref: SessionRef,
            requestId: String,
            title: String?,
            text: String,
            timeout: Boolean,
        ): Notification {
            val contentIntent = openSessionPendingIntent(context, ref, requestId)
            val publicNotification = NotificationCompat.Builder(context, CHANNEL_APPROVALS)
                .withAngelosBrandIcon(context)
                .setContentTitle(title ?: "Hermes")
                .setContentText(PUBLIC_LOCKSCREEN_TEXT)
                .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
                .build()
            return NotificationCompat.Builder(context, CHANNEL_APPROVALS)
                .withAngelosBrandIcon(context)
                .setContentTitle(title ?: "Hermes")
                .setContentText(text)
                .setCategory(NotificationCompat.CATEGORY_MESSAGE)
                .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
                .setPublicVersion(publicNotification)
                .setContentIntent(contentIntent)
                .setAutoCancel(true)
                .setOnlyAlertOnce(true)
                .setSilent(true)
                .apply { if (timeout) setTimeoutAfter(STALE_NOTICE_TIMEOUT_MS) }
                .addAction(openAction(context, contentIntent))
                .build()
        }

        private fun buildPrivateNotice(
            context: Context,
            channelId: String,
            title: String,
            body: String,
            subtitle: String?,
            group: String,
            publicTitle: String,
            publicText: String,
            sound: Boolean,
            highPriority: Boolean,
            contentIntent: PendingIntent,
        ): Notification {
            val publicVersion = NotificationCompat.Builder(context, channelId)
                .withAngelosBrandIcon(context).setContentTitle(publicTitle).setContentText(publicText)
                .setCategory(NotificationCompat.CATEGORY_MESSAGE).setVisibility(NotificationCompat.VISIBILITY_PUBLIC).build()
            return NotificationCompat.Builder(context, channelId)
                .withAngelosBrandIcon(context).setContentTitle(title).setContentText(body).setSubText(subtitle)
                .setGroup(group).setCategory(NotificationCompat.CATEGORY_MESSAGE)
                .apply { if (highPriority) setPriority(NotificationCompat.PRIORITY_HIGH) }
                .setVisibility(NotificationCompat.VISIBILITY_PRIVATE).setPublicVersion(publicVersion)
                .setContentIntent(contentIntent).setAutoCancel(true).setOnlyAlertOnce(true).setSilent(!sound)
                .addAction(openAction(context, contentIntent)).build()
        }

        /** A chat's new reply: its title, where it is, and a tap that opens it. */
        fun buildReplyNotification(context: Context, reply: ReplyNotification): Notification =
            buildPrivateNotice(
                context, CHANNEL_REPLIES, reply.title, reply.body, reply.subtitle, GROUP_REPLIES,
                context.getString(R.string.app_name), PUBLIC_REPLY_TEXT, reply.sound, false,
                openSessionPendingIntent(context, reply.ref),
            )

        fun openKanbanTaskIntent(context: Context, target: KanbanTaskTarget): Intent =
            Intent(context, MainActivity::class.java).apply {
                action = ACTION_OPEN_KANBAN_TASK
                flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
                putExtra(EXTRA_GATEWAY_ID, target.gatewayId)
                putExtra(EXTRA_BOARD_SLUG, target.board)
                putExtra(EXTRA_TASK_ID, target.taskId)
            }

        fun openKanbanTaskPendingIntent(context: Context, target: KanbanTaskTarget): PendingIntent =
            PendingIntent.getActivity(
                context, listOf("kanban", target.gatewayId, target.board, target.taskId).hashCode(),
                openKanbanTaskIntent(context, target), PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )

        /** Kanban needs-you notification: D8 channels, private lock screen, no approval actions. */
        fun buildKanbanNotification(context: Context, payload: KanbanNotificationPayload): Notification =
            buildPrivateNotice(
                context, kanbanChannelIdFor(payload.kind), payload.title, payload.body, payload.subtitle, GROUP_KANBAN,
                payload.title, PUBLIC_LOCKSCREEN_TEXT, payload.sound, true,
                openKanbanTaskPendingIntent(context, payload.target),
            )

        private const val GROUP_REPLIES = "talarim.replies"
        private const val GROUP_KANBAN = "talarim.kanban"

        fun buildPromptNotification(
            context: Context,
            payload: UserNotificationPayload,
            badgeCount: Int,
            nowMs: Long = System.currentTimeMillis(),
            /** How an answer from the notification is going, shown under the request. */
            status: String? = null,
            /** The approval's answers ([approvalActions]); off while one is on its way. */
            answers: Boolean = true,
        ): Notification {
            val channelId = channelIdFor(payload.kind)
            val conversationLabel = payload.subtitle?.takeIf { it.isNotBlank() } ?: "Hermes"
            val shortcutId = payload.threadIdentifier

            // Push a long-lived dynamic shortcut for Android conversation-style notifications.
            runCatching {
                val shortcut = ShortcutInfoCompat.Builder(context, shortcutId)
                    .setShortLabel(conversationLabel)
                    .setLongLabel("$conversationLabel (${payload.title})")
                    .setLongLived(true)
                    .setIntent(openSessionIntent(context, payload.ref, payload.requestId))
                    .setIcon(IconCompat.createWithResource(context, R.drawable.ic_destination_chats))
                    .build()
                ShortcutManagerCompat.pushDynamicShortcut(context, shortcut)
            }

            val sender = Person.Builder()
                .setName(payload.title)
                .setKey(payload.threadIdentifier)
                .build()
            val user = Person.Builder()
                .setName("You")
                .build()

            val messagingStyle = NotificationCompat.MessagingStyle(user)
                .setConversationTitle(conversationLabel)
                .addMessage(payload.body, nowMs, sender)
            if (status != null) messagingStyle.addMessage(status, nowMs, sender)

            val contentIntent = openSessionPendingIntent(context, payload.ref, payload.requestId)

            val publicNotification = NotificationCompat.Builder(context, channelId)
                .withAngelosBrandIcon(context)
                .setContentTitle(payload.title)
                .setContentText(PUBLIC_LOCKSCREEN_TEXT)
                .setCategory(NotificationCompat.CATEGORY_MESSAGE)
                .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
                .build()

            val builder = NotificationCompat.Builder(context, channelId)
                .withAngelosBrandIcon(context)
                .setContentTitle(payload.title)
                .setContentText(payload.body)
                .setSubText(payload.subtitle)
                .setStyle(messagingStyle)
                .setShortcutId(shortcutId)
                .setGroup(payload.threadIdentifier)
                .setCategory(NotificationCompat.CATEGORY_MESSAGE)
                .setPriority(NotificationCompat.PRIORITY_HIGH)
                .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
                .setPublicVersion(publicNotification)
                .setContentIntent(contentIntent)
                .setAutoCancel(true)
                .setOnlyAlertOnce(true)
                .setSilent(!payload.sound || status != null)
                .setBadgeIconType(NotificationCompat.BADGE_ICON_SMALL)
                .setNumber(badgeCount.coerceAtLeast(0))
            if (answers) approvalActions(context, payload).forEach(builder::addAction)
            builder.addAction(openAction(context, contentIntent))

            return builder.build()
        }
    }
}
