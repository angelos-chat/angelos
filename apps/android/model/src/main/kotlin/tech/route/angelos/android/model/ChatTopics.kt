package tech.route.angelos.android.model

import tech.route.angelos.android.core.MessagingTopic

/**
 * What a forum topic's header can rename (`SessionSidebarView.swift:1186-1191`). Telegram keeps a
 * topic's name in Hermes's settings (`group_topics`); other platforms have no such setting, and a
 * topic whose rows carry no chat id cannot be addressed.
 */
fun MessagingTopic.renameTarget(gatewayId: String, source: String): TopicTarget? {
    val chat = chatId?.takeIf { it.isNotBlank() } ?: return null
    if (!source.trim().equals("telegram", ignoreCase = true) || id.isBlank()) return null
    return TopicTarget(gatewayId, profile, chat, id, if (named) title else "")
}
