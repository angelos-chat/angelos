import Foundation
import HermesCore

// One messaging platform's conversations on a gateway (Telegram, Discord, …), as desktop's sidebar
// lists them (`apps/desktop/src/app/chat/sidebar/index.tsx:1316-1368`). The rules live in the core
// (`core/src/messaging_sections.rs`): platform sections, Bot DMs / Groups / Groups with Topics,
// topic names, and where cron runs post.

extension MessagingSection {
    /// Rows shown before "Show More" (desktop's `NON_SESSION_INITIAL_ROWS`, `index.tsx:202`).
    static var initialRows: Int { Int(messagingSectionInitialRows()) }

    /// `topicNames` (profile name → its saved topic names) names forum topics; `cron` (profile
    /// name → where its jobs post) also lists each cron run in its job's chats.
    static func sections(_ groups: [ProfileSessions], topicNames: [String: [TopicName]] = [:],
                         cron: [String: [CronDelivery]] = [:]) -> [MessagingSection] {
        // The core builds the groups and their labels using its shared rules. Order the iOS
        // lists by updatedAt alone, including each container's most recent row.
        let sections = messagingSections(groups: groups, topicNames: topicNames, cron: cron).map { section in
            var section = section
            section.rows = ChatActivityOrder.newestFirst(section.rows, by: \.session.updatedAt)
            let conversations = section.conversations.map { conversation in
                var conversation = conversation
                conversation.rows = ChatActivityOrder.newestFirst(conversation.rows, by: \.session.updatedAt)
                let topics = conversation.topics.map { topic in
                    var topic = topic
                    topic.rows = ChatActivityOrder.newestFirst(topic.rows, by: \.session.updatedAt)
                    return topic
                }
                conversation.topics = ChatActivityOrder.newestFirst(topics) { $0.rows.first?.session.updatedAt }
                return conversation
            }
            section.conversations = ChatActivityOrder.newestFirst(conversations) { $0.rows.first?.session.updatedAt }
            return section
        }
        return ChatActivityOrder.newestFirst(sections) { $0.rows.first?.session.updatedAt }
    }
}

extension MessagingRow {
    /// What the sidebar shows before the time: "Cron" for a run, the profile when asked.
    func detail(showsProfile: Bool) -> String? {
        messagingRowDetail(row: self, showsProfile: showsProfile)
    }
}

extension HermesAppModel {
    /// The gateway's messaging-platform sections, built from its last sidebar listing.
    /// A pinned conversation is listed in the gateway's Pinned block instead (desktop counts it out
    /// of its platform, `sidebar/index.tsx:1326-1354`).
    func messagingSections(gatewayId: String) -> [MessagingSection] {
        let groups = (sidebar[gatewayId] ?? []).map { group -> ProfileSessions in
            var group = group
            group.messaging.removeAll(where: \.pinned)
            return group
        }
        return MessagingSection.sections(groups, topicNames: topicNames[gatewayId] ?? [:], cron: cronDeliveries(gatewayId: gatewayId))
    }

    /// The sidebar row of a messaging conversation; `nil` for the app's own sessions.
    func messagingRow(for ref: SessionRef) -> SessionSummary? {
        messagingRowForSession(groups: sidebar[ref.gatewayId] ?? [], sessionId: ref.sessionId)
    }

    /// The messaging platform a session belongs to (`Telegram`), when the sidebar listed it as a
    /// messaging conversation; `nil` for the app's own sessions.
    func messagingPlatform(for ref: SessionRef) -> String? {
        messagingPlatformForSession(groups: sidebar[ref.gatewayId] ?? [], sessionId: ref.sessionId)
    }

    /// The messaging chat moved on to a newer session, so this one is closed on its platform.
    func isEndedMessagingSession(_ ref: SessionRef) -> Bool {
        messagingRow(for: ref)?.ended == true
    }
}
