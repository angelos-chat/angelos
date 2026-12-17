import HermesCore
import SwiftUI

/// The Telegram tab: the conversations the chosen gateway's messaging platforms hold (Telegram,
/// Discord, …; every gateway's with All Gateways, see `GatewaySwitch`), by platform; within one,
/// bot DMs, groups, and groups with topics. A Telegram topic can be renamed. Ported from the Mac sidebar's Telegram mode; the rules (sections,
/// groups, topic names, where cron runs post) are the core's. The iOS model orders them by
/// most recent activity.
struct MessagingView: View {
    var body: some View {
        ChatStack(id: "telegram") { MessagingList() }
    }
}

private struct MessagingList: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        content
            .navigationTitle("Telegram")
            .gatewaySwitch()
    }

    @ViewBuilder
    private var content: some View {
        let gateways = model.listedGateways
        let sectionsByGateway = Dictionary(uniqueKeysWithValues: gateways.map { gateway in
            (gateway.id, model.messagingSections(gatewayId: gateway.id))
        })
        if gateways.isEmpty {
            ContentUnavailableView("No Gateways", systemImage: "server.rack",
                                   description: Text("Add a gateway in Settings to see its Telegram chats."))
        } else {
            List {
                ForEach(gateways) { gateway in
                    let sections = sectionsByGateway[gateway.id] ?? []
                    if !model.isConnected(gateway.id) || sections.isEmpty && model.loadingSidebar.contains(gateway.id) {
                        Section {
                            GatewayStateRow(gateway: gateway, emptyText: "", isEmpty: true)
                        } header: {
                            Text(gateway.name)
                                .font(AppFont.footnote)
                        }
                    }
                    ForEach(sections) { section in
                        Section {
                            PlatformRows(gatewayId: gateway.id, section: section)
                        } header: {
                            Text(gateways.count > 1 ? "\(section.label) · \(gateway.name)" : section.label)
                                .font(AppFont.footnote)
                        }
                    }
                    let errors = (model.sidebar[gateway.id] ?? []).filter { $0.messagingError != nil }
                    if !errors.isEmpty {
                        Section {
                            ForEach(errors) { group in
                                Label("Messaging chats of \(group.profile.name) could not all be read: \(group.messagingError ?? "")",
                                      systemImage: "exclamationmark.triangle")
                                    .font(AppFont.footnote)
                                    .foregroundStyle(.secondary)
                            }
                        }
                    }
                }
                .monoListRows()
            }
            .monoListBackground()
            .overlay {
                if sectionsByGateway.values.allSatisfy(\.isEmpty),
                   gateways.contains(where: { model.isConnected($0.id) && !model.loadingSidebar.contains($0.id) }) {
                    ContentUnavailableView("No Telegram Chats", systemImage: "paperplane",
                                           description: Text("Conversations from Telegram, Discord or other connected platforms show here."))
                }
            }
            .refreshable { await model.refreshAllSidebars() }
        }
    }
}

/// A platform's conversations: grouped when there are several or any group (bot DMs, groups,
/// groups with topics), else its rows with Show More.
private struct PlatformRows: View {
    @Environment(HermesAppModel.self) private var model
    let gatewayId: String
    let section: MessagingSection
    @State private var showAll = false

    var body: some View {
        let showsProfile = (model.sidebar[gatewayId]?.count ?? 0) > 1
        let grouped = section.conversations.count > 1 || section.conversations.contains { $0.kind != .direct || !$0.topics.isEmpty }
        if grouped {
            ForEach(section.conversations) { group in
                ConversationGroupRows(gatewayId: gatewayId, source: section.source, group: group, showsProfile: showsProfile)
            }
        } else {
            let shown = showAll ? section.rows : Array(section.rows.prefix(MessagingSection.initialRows))
            ForEach(shown) { row in
                SessionListRow(gatewayId: gatewayId, profile: row.profile, session: row.session,
                               detail: row.detail(showsProfile: showsProfile))
            }
            ShowMoreButton(total: section.rows.count, initial: MessagingSection.initialRows, showAll: $showAll)
        }
    }
}

/// One conversation (a bot DM, a group, a group with topics), folding away under its title.
private struct ConversationGroupRows: View {
    @Environment(HermesAppModel.self) private var model
    let gatewayId: String
    let source: String
    let group: MessagingConversationGroup
    let showsProfile: Bool
    @State private var showAll = false
    private let initialRows = 5

    var body: some View {
        let key = "msg-group:\(gatewayId):\(source):\(group.id)"
        FoldingHeader(title: group.title, systemImage: icon, count: group.rows.count, key: key)
        if model.isSidebarExpanded(key) {
            if group.kind == .forumGroup && !group.topics.isEmpty {
                ForEach(group.topics) { topic in
                    TopicRows(gatewayId: gatewayId, source: source, topic: topic, showsProfile: showsProfile)
                }
            } else {
                let shown = showAll ? group.rows : Array(group.rows.prefix(initialRows))
                ForEach(shown) { row in
                    SessionListRow(gatewayId: gatewayId, profile: row.profile, session: row.session,
                                   detail: row.detail(showsProfile: showsProfile))
                        .padding(.leading, 12)
                }
                ShowMoreButton(total: group.rows.count, initial: initialRows, showAll: $showAll)
            }
        }
    }

    private var icon: String {
        switch group.kind {
        case .direct: "person.circle"
        case .group: "person.2"
        case .forumGroup: "person.2.fill"
        }
    }
}

/// A topic in a forum group, folding away; a Telegram topic's menu renames it (the name lives
/// in Hermes's settings on the server).
private struct TopicRows: View {
    @Environment(HermesAppModel.self) private var model
    let gatewayId: String
    let source: String
    let topic: MessagingTopic
    let showsProfile: Bool
    @State private var showAll = false
    private let initialRows = 5

    private var renameTarget: TopicTarget? {
        guard source == "telegram", let chatId = topic.chatId else { return nil }
        return TopicTarget(gatewayId: gatewayId, profile: topic.profile, chatId: chatId, threadId: topic.id,
                           name: topic.named ? topic.title : "")
    }

    var body: some View {
        let key = "msg-topic:\(gatewayId):\(source):\(topic.id)"
        FoldingHeader(title: topic.title, systemImage: "number", count: topic.rows.count, key: key)
            .padding(.leading, 12)
            .contextMenu {
                if let target = renameTarget {
                    Button("Rename Topic…", systemImage: "pencil") { model.renameRequest = .topic(target) }
                        .disabled(!model.opensSheetsNow || !model.isConnected(gatewayId))
                }
            }
        if model.isSidebarExpanded(key) {
            let shown = showAll ? topic.rows : Array(topic.rows.prefix(initialRows))
            ForEach(shown) { row in
                SessionListRow(gatewayId: gatewayId, profile: row.profile, session: row.session,
                               detail: row.detail(showsProfile: showsProfile))
                    .padding(.leading, 24)
            }
            ShowMoreButton(total: topic.rows.count, initial: initialRows, showAll: $showAll)
                .padding(.leading, 24)
        }
    }
}

/// "Show 12 More" / "Show Fewer" under a list cut to its first rows.
struct ShowMoreButton: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let total: Int
    let initial: Int
    @Binding var showAll: Bool

    var body: some View {
        if total > initial {
            Button(showAll ? "Show Fewer" : "Show \(total - initial) More") {
                withAnimation(reduceMotion ? nil : Motion.spring) { showAll.toggle() }
            }
            .font(AppFont.callout)
        }
    }
}
