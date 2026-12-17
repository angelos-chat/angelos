import HermesCore
import QuickLook
import SwiftUI

struct GroupTimelineView: View {
    @Environment(HermesAppModel.self) private var model
    @State private var position = ScrollPosition(edge: .bottom)
    @State private var follows = true
    @State private var scroll = GroupScrollController()
    @State private var preview: URL?
    @State private var opening: GroupAttachment?
    let ref: GroupRoomRef
    let screen: GroupRoomScreen

    var body: some View {
        let visible = screen.events.filter { $0.role != .hidden }
        let pauses = GroupPhoneRules.pauses(in: screen)
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 12) {
                if visible.isEmpty {
                    if screen.state != nil {
                        Text("No messages yet. @mention a bot to give it the turn, or write to everyone.")
                            .foregroundStyle(.secondary)
                            .frame(maxWidth: .infinity, minHeight: 140)
                    } else if screen.readError == nil {
                        ProgressView().frame(maxWidth: .infinity, minHeight: 140)
                    }
                }
                ForEach(visible, id: \.seq) { event in
                    eventRow(event, pause: pauses[event.seq])
                }
                ForEach(activity, id: \.memberId) { work in
                    let name = screen.member(work.memberId).map(HermesAppModel.groupMemberName) ?? work.memberId
                    HStack(spacing: 8) {
                        BusyRing(size: 14)
                        Text(work.tool.map { "\(name) is working (\($0))…" } ?? "\(name) is working…")
                    }
                    .font(AppFont.footnote)
                    .foregroundStyle(.secondary)
                }
                ForEach(screen.driver?.pendingActions ?? [], id: \.self) { action in
                    GroupPendingCard(ref: ref, screen: screen, action: action)
                }
                notices
            }
            .padding(16)
        }
        .background(Color(uiColor: .systemBackground))
        .scrollPosition($position)
        .defaultScrollAnchor(.bottom, for: .initialOffset)
        .scrollDismissesKeyboard(.interactively)
        .simultaneousGesture(TapGesture().onEnded { ChatView.hideKeyboard() })
        .onScrollPhaseChange { _, phase in
            scroll.scrolling = phase == .tracking || phase == .interacting || phase == .decelerating
        }
        .onScrollGeometryChange(for: CGFloat.self) { geometry in
            geometry.contentSize.height - (geometry.contentOffset.y + geometry.contentInsets.top + geometry.containerSize.height)
        } action: { _, distance in
            if scroll.scrolling {
                let nextFollows = distance < 28
                if follows != nextFollows { follows = nextFollows }
            }
        }
        .onScrollGeometryChange(for: CGSize.self) { geometry in
            CGSize(width: geometry.containerSize.height, height: geometry.contentSize.height)
        } action: { _, size in
            let viewportChanged = abs(size.width - scroll.lastViewportHeight) >= 1.0
            let contentChanged = abs(size.height - scroll.lastContentHeight) >= 1.0
            guard viewportChanged || contentChanged else { return }
            if viewportChanged { scroll.lastViewportHeight = size.width }
            if contentChanged { scroll.lastContentHeight = size.height }
            if follows, !scroll.scrolling { position.scrollTo(edge: .bottom) }
        }
        .onChange(of: visible.last?.seq) {
            if visible.last?.own == true {
                follows = true
                position.scrollTo(edge: .bottom)
            }
        }
        .overlay(alignment: .bottomTrailing) {
            if !follows {
                Button("Latest Messages", systemImage: "arrow.down") {
                    follows = true
                    withAnimation { position.scrollTo(edge: .bottom) }
                }
                .labelStyle(.iconOnly)
                .padding(10)
                .background(.regularMaterial, in: Circle())
                .padding(8)
            }
        }
        .refreshable { await model.readGroupRoom(ref) }
        .quickLookPreview($preview)
        // The copy goes once Quick Look closes. Not on `onDisappear`: on a phone Quick Look covers
        // the room full screen, which makes the room disappear while the file is still shown or
        // shared. A copy left by a room that really closed goes with the launch sweep.
        .onChange(of: preview) { old, _ in
            if let old { try? FileManager.default.removeItem(at: old.deletingLastPathComponent()) }
        }
    }

    private var activity: [GroupMemberActivity] {
        (screen.driver?.memberActivity ?? []).filter { $0.status == "running" || $0.status == "queued" }
    }

    private var canWrite: Bool {
        model.isConnected(ref.gatewayId) && !screen.busy && !screen.stopping
    }

    @ViewBuilder
    private var notices: some View {
        if let message = screen.readError {
            HStack {
                Text(message)
                Spacer()
                Button("Refresh") { Task { await model.readGroupRoom(ref) } }
            }
            .font(AppFont.footnote)
        } else if screen.state != nil, screen.driver == nil {
            eventLine("This group chat is unavailable. Update or reconnect the gateway that runs it.")
        }
        if let message = screen.error { Text(message).font(AppFont.footnote).foregroundStyle(.red) }
        if screen.stopNotice {
            eventLine("Stop requested. Use Retry or Discard on any turns that still need confirmation.")
        }
    }

    @ViewBuilder
    private func eventRow(_ event: GroupEvent, pause: GroupPause?) -> some View {
        switch event.role {
        case .message:
            message(event)
        case .notice:
            eventLine(GroupPhoneRules.notice(for: event, in: screen))
        case .paused:
            let count = pause?.count ?? 0
            eventLine(count > 0 ? "Group work limit reached after \(count) messages" : "Group work limit reached")
            if pause?.actionable == true, let discussion = event.discussionEventId {
                HStack {
                    Button("Continue") { Task { await model.continueGroup(discussionEventId: discussion) } }
                        .disabled(!canWrite)
                    Button("Stop", role: .destructive) { Task { await model.stopGroup() } }
                        .disabled(screen.stopping || !model.isConnected(ref.gatewayId))
                }
                .buttonStyle(.bordered)
            }
        case .assigned, .routed:
            let names = event.memberIds.compactMap { screen.member($0).map(HermesAppModel.groupMemberName) }
            if !names.isEmpty {
                eventLine("Assigned to \(names.joined(separator: ", "))")
            } else {
                eventLine(event.role == .assigned ? "The lead assigned the turn" : "The room picked who answers")
            }
        case .continued:
            eventLine("Continued")
        case .hidden:
            EmptyView()
        }
    }

    private func eventLine(_ text: String) -> some View {
        Text(text)
            .font(AppFont.footnote)
            .foregroundStyle(.secondary)
            .textSelection(.enabled)
    }

    private func message(_ event: GroupEvent) -> some View {
        let author = GroupPhoneRules.author(of: event, in: screen)
        return VStack(alignment: .leading, spacing: 5) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(author).font(AppFont.ui(.subheadline, .semibold))
                if event.scheduled { Text("Scheduled").font(AppFont.caption).foregroundStyle(.secondary) }
                if event.createdAt > 0 {
                    Text(Date(timeIntervalSince1970: event.createdAt).formatted(date: .abbreviated, time: .shortened))
                        .font(AppFont.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer(minLength: 0)
                if !event.own {
                    Button("Reply", systemImage: "arrowshape.turn.up.left") { model.replyInGroup(to: event) }
                        .labelStyle(.iconOnly)
                        .disabled(screen.composerLocked)
                }
            }
            if !event.text.isEmpty { Text(event.text).textSelection(.enabled) }
            ForEach(event.attachments, id: \.attachmentId) { attachment in
                attachmentRow(attachment, event: event)
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(event.own ? AppTheme.surfaceAlt : AppTheme.surface,
                    in: RoundedRectangle(cornerRadius: 12))
    }

    private func attachmentRow(_ attachment: GroupAttachment, event: GroupEvent) -> some View {
        HStack {
            Button(attachment.name, systemImage: "doc") { open(attachment, event: event) }
                .disabled(opening != nil || preview != nil)
            if opening?.attachmentId == attachment.attachmentId {
                ProgressView().controlSize(.small).accessibilityLabel("Downloading")
            }
            Spacer(minLength: 0)
            Button("Save \(attachment.name) to Files", systemImage: "square.and.arrow.down") {
                Task { await model.saveGroupAttachment(attachment, of: event) }
            }
            .labelStyle(.iconOnly)
        }
        .font(AppFont.callout)
        .disabled(!model.isConnected(ref.gatewayId) || !model.groupSupports("groups.attachment.download", on: ref.gatewayId))
    }

    private func open(_ attachment: GroupAttachment, event: GroupEvent) {
        opening = attachment
        Task {
            defer { opening = nil }
            do {
                let url = try await model.previewGroupAttachment(attachment, event: event, in: ref)
                if model.groups.open == ref {
                    preview = url
                } else {
                    try? FileManager.default.removeItem(at: url.deletingLastPathComponent())
                }
            } catch {
                model.lastError = "Could not open \(attachment.name): \(error.hermesMessage)"
            }
        }
    }
}

private struct GroupPendingCard: View {
    @Environment(HermesAppModel.self) private var model
    @State private var confirmingDiscard = false
    let ref: GroupRoomRef
    let screen: GroupRoomScreen
    let action: GroupPendingAction

    private var name: String {
        screen.member(action.memberId).map(HermesAppModel.groupMemberName) ?? action.memberId
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            switch action.kind {
            case "approval":
                Text("\(name) wants to run a command").font(AppFont.ui(.subheadline, .semibold))
                if let command = action.command {
                    Text(command).font(AppFont.mono(.footnote)).textSelection(.enabled)
                }
                if let description = action.description {
                    Text(description).font(AppFont.footnote).textSelection(.enabled)
                }
                if !action.reviewable, action.command == nil {
                    Text("Action details are unavailable. Refresh to check again.").font(AppFont.footnote)
                    Button("Refresh") { Task { await model.readGroupRoom(ref) } }
                }
                HStack {
                    if action.reviewable, action.choices.contains("once") {
                        Button("Allow Once") { act("once") }
                    }
                    if action.choices.contains("deny") {
                        Button("Deny", role: .destructive) { act("deny") }
                    }
                }
            case "retry":
                Text("\(name)’s turn did not finish.")
                Button("Retry Turn") { act() }
            case "discard":
                Text("\(name)’s turn may not have finished.")
                Button("Discard Turn…", role: .destructive) { confirmingDiscard = true }
            default:
                Text("\(name) is waiting (\(action.kind)).")
            }
        }
        .buttonStyle(.bordered)
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.orange.opacity(0.10), in: RoundedRectangle(cornerRadius: 12))
        .disabled(screen.busy || screen.stopping || !model.isConnected(ref.gatewayId))
        .alert("Discard \(name)’s turn?", isPresented: $confirmingDiscard) {
            Button("Discard", role: .destructive) { act() }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Any actions the bot already took will stay in effect.")
        }
    }

    private func act(_ choice: String? = nil) {
        Task { await model.actOnGroup(action, choice: choice) }
    }
}

@MainActor
private final class GroupScrollController {
    var scrolling = false
    var lastViewportHeight: CGFloat = 0
    var lastContentHeight: CGFloat = 0
}
