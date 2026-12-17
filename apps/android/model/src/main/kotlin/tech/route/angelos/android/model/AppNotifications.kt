package tech.route.angelos.android.model

import tech.route.angelos.android.core.KanbanNeedKind
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.promptNotificationIdentifier
import tech.route.angelos.android.core.promptNotificationText
import tech.route.angelos.android.core.sessionNotificationThreadIdentifier

/** Platform notification authorization state (`AppNotifications.swift:5-10`). */
enum class NotificationAuthorizationStatus {
    NotDetermined,
    Denied,
    Authorized,
    Unbundled,
}

/**
 * Persistent notification toggles (`AppNotifications.swift:14-46`).
 *
 * [dockBadgeEnabled] controls the launcher app-icon badge count on Android while preserving the
 * macOS property name so ported tests compare directly.
 */
data class NotificationPreferences(
    val enabled: Boolean = true,
    val soundEnabled: Boolean = true,
    val dockBadgeEnabled: Boolean = true,
    /** A notification when a chat has a new reply or message ([ReplyNotification]). */
    val repliesEnabled: Boolean = true,
    /**
     * Keep the gateways connected while the app is closed, so replies and requests notify at any
     * time; the service holds the connection with an ongoing notification (`ActiveWorkService`).
     */
    val stayConnected: Boolean = false,
) {
    val badgeEnabled: Boolean get() = dockBadgeEnabled
}

/** Kind of waiting request represented by a notification or in-app banner. */
enum class PromptKind {
    Approval,
    Clarify,
    Sudo,
    Secret,
}

/**
 * A platform notification representing a request waiting on the user
 * (`AppNotifications.swift:49-58`). [choices] are an approval's choice ids (`once` / `session` /
 * `always` / `deny`), for the notification's actions; empty for every other kind.
 */
data class UserNotificationPayload(
    val identifier: String,
    val threadIdentifier: String,
    val ref: SessionRef,
    val requestId: String,
    val kind: PromptKind,
    val title: String,
    val subtitle: String?,
    val body: String,
    val sound: Boolean,
    val choices: List<String> = emptyList(),
    val executionGeneration: Long? = null,
)

/** What answering an approval from its notification came to (`ChatController.answerApprovalFromNotification`). */
sealed interface NotificationAnswer {
    data class Sent(val choice: String) : NotificationAnswer

    /** Answered, settled or withdrawn, or not one of its choices: nothing was sent. */
    data object Stale : NotificationAnswer

    /** This process does not have the chat open (the app was restarted): nothing was sent. */
    data object Unknown : NotificationAnswer

    /** Another answer to it is on its way: nothing more was sent. */
    data object InFlight : NotificationAnswer

    data class Failed(val message: String) : NotificationAnswer
}

/**
 * An actionable in-app banner surfaced at the top of the workspace when an off-screen session
 * waits on an approval, clarify question, sudo password, or secret (`AppNotifications.swift:62-88`).
 */
data class PromptBanner(
    val id: String,
    val kind: PromptKind,
    val ref: SessionRef,
    val requestId: String,
    val title: String,
    val detail: String,
) {
    val displayMessage: String
        get() = if (detail.isEmpty()) title else "$title — $detail"
}

/**
 * Pure formatting and replay-filtering rules for prompt notifications, backed by the shared Rust
 * core (`core/src/notifications.rs`).
 */
object AppNotificationFormatter {
    data class PreparedPrompt(
        val payload: UserNotificationPayload,
        val banner: PromptBanner,
    )

    fun notificationIdentifier(ref: SessionRef, requestId: String): String =
        promptNotificationIdentifier(ref.gatewayId, ref.sessionId, requestId)

    fun sessionThreadIdentifier(ref: SessionRef): String =
        sessionNotificationThreadIdentifier(ref.gatewayId, ref.sessionId)

    fun prepare(
        event: SessionEvent,
        ref: SessionRef,
        sessionTitle: String?,
        gatewayName: String?,
        sound: Boolean,
    ): PreparedPrompt? {
        val kind = when (event) {
            is SessionEvent.ApprovalRequested -> PromptKind.Approval
            is SessionEvent.ClarifyRequested -> PromptKind.Clarify
            is SessionEvent.SudoRequested -> PromptKind.Sudo
            is SessionEvent.SecretRequested -> PromptKind.Secret
            else -> return null
        }
        val formatted = promptNotificationText(event, sessionTitle, gatewayName) ?: return null
        val id = notificationIdentifier(ref, formatted.requestId)
        val threadId = sessionThreadIdentifier(ref)
        return PreparedPrompt(
            payload = UserNotificationPayload(
                identifier = id,
                threadIdentifier = threadId,
                ref = ref,
                requestId = formatted.requestId,
                kind = kind,
                title = formatted.title,
                subtitle = formatted.subtitle,
                body = formatted.body,
                sound = sound,
                choices = (event as? SessionEvent.ApprovalRequested)?.prompt?.choices.orEmpty(),
                executionGeneration = (event as? SessionEvent.ApprovalRequested)?.prompt?.executionGeneration,
            ),
            banner = PromptBanner(
                id = id,
                kind = kind,
                ref = ref,
                requestId = formatted.requestId,
                title = formatted.bannerTitle,
                detail = formatted.bannerDetail,
            ),
        )
    }
}

/**
 * Platform delivery abstraction (`AppNotifications.swift:287-294`), keeping `:model` free of
 * `android.*` so JVM tests run on Linux without an emulator.
 */
interface NotificationDelivering {
    fun setActivationHandler(handler: (SessionRef) -> Unit)
    fun requestAuthorizationIfNeeded()
    suspend fun authorizationStatus(): NotificationAuthorizationStatus
    fun deliver(payload: UserNotificationPayload)
    fun withdraw(identifiers: List<String>)
    fun updateDock(pendingCount: Int, requestAttention: Boolean)

    /** Posts or replaces a chat's reply notification ([ReplyNotification.identifier]). */
    fun deliverReply(notification: ReplyNotification) = Unit

    /** Removes the reply notifications of these chats. */
    fun withdrawReplies(refs: List<SessionRef>) = Unit

    /** Registers the tap handler for Kanban needs-you notifications (D9). */
    fun setKanbanActivationHandler(handler: (KanbanTaskTarget) -> Unit) = Unit

    /** Posts or replaces a Kanban needs-you notification (D8). */
    fun deliverKanban(payload: KanbanNotificationPayload) = Unit

    /** Withdraws delivered Kanban notifications by their stable core identifier. */
    fun withdrawKanban(identifiers: List<String>) = Unit
}

/** Platform notification payload for a Kanban task that needs the user (D8, D9). */
data class KanbanNotificationPayload(
    val identifier: String,
    val target: KanbanTaskTarget,
    val kind: KanbanNeedKind,
    val title: String,
    val subtitle: String?,
    val body: String,
    val sound: Boolean,
)

object NoOpNotificationDeliverer : NotificationDelivering {
    override fun setActivationHandler(handler: (SessionRef) -> Unit) = Unit
    override fun requestAuthorizationIfNeeded() = Unit
    override suspend fun authorizationStatus(): NotificationAuthorizationStatus =
        NotificationAuthorizationStatus.Unbundled
    override fun deliver(payload: UserNotificationPayload) = Unit
    override fun withdraw(identifiers: List<String>) = Unit
    override fun updateDock(pendingCount: Int, requestAttention: Boolean) = Unit
}

/**
 * Snapshot of active background work that `ActiveWorkService` holds awake while the app is
 * backgrounded, and the relay switch it holds as a
 * `specialUse` service while it is on (A9).
 */
data class BackgroundWorkSummary(
    val runningRefs: List<SessionRef> = emptyList(),
    val waitingRefs: List<SessionRef> = emptyList(),
    val gatewayNames: List<String> = emptyList(),
    val primaryRef: SessionRef? = null,
    /** The bot-to-bot relay is switched on (`GroupsState.relayEnabled`). */
    val relayOn: Boolean = false,
    /** Stay connected for notifications is on and a gateway is configured. */
    val stayConnected: Boolean = false,
    /** The gateways connected now, for the stay-connected notification. */
    val connectedGatewayNames: List<String> = emptyList(),
) {
    val runningCount: Int get() = runningRefs.size
    val waitingCount: Int get() = waitingRefs.size
    /** A turn runs or a request waits: the `dataSync` holds. */
    val hasWork: Boolean get() = runningCount > 0 || waitingCount > 0
    val isActive: Boolean get() = hasWork || relayOn || stayConnected

    /** The service stays without a time limit (`specialUse`): the relay, or staying connected. */
    val keepsService: Boolean get() = relayOn || stayConnected

    val notificationText: String
        get() {
            val parts = mutableListOf<String>()
            if (runningCount > 0) {
                parts += if (runningCount == 1) "1 session running" else "$runningCount sessions running"
            }
            if (waitingCount > 0) {
                parts += "$waitingCount waiting for you"
            }
            val status = parts.joinToString(" · ")
            val work = if (gatewayNames.isEmpty()) {
                status
            } else {
                "$status (${gatewayNames.joinToString(", ")})"
            }
            if (relayOn) return listOf(work, RELAY_TEXT).filter { it.isNotEmpty() }.joinToString(" · ")
            if (work.isEmpty() && stayConnected) {
                return if (connectedGatewayNames.isEmpty()) {
                    STAY_CONNECTING_TEXT
                } else {
                    "Connected to ${connectedGatewayNames.joinToString(", ")} · $STAY_CONNECTED_TEXT"
                }
            }
            return work
        }

    companion object {
        const val RELAY_TEXT = "Relaying messages between your gateways"
        const val STAY_CONNECTED_TEXT = "notifications on"
        const val STAY_CONNECTING_TEXT = "Connecting to your gateways for notifications"
    }
}
