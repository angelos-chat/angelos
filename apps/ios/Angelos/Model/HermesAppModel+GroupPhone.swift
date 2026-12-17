import Foundation
import HermesCore

extension HermesAppModel {
    func groupListings(matching query: String) -> [GroupRoomListing] {
        let query = query.trimmingCharacters(in: .whitespacesAndNewlines)
        return groupListings.filter {
            isListed($0.ref.gatewayId) && (query.isEmpty || $0.room.name.localizedCaseInsensitiveContains(query))
        }
    }

    func groupSupports(_ method: String, on gatewayId: String) -> Bool {
        groups.caps[gatewayId]?.methods?.contains(method) ?? true
    }

    /// Downloads a group attachment to a temporary copy owned by the viewer, under
    /// `tmp/group-preview/<UUID>` (swept at launch: `GroupPhoneRules.sweepGroupPreviews`).
    func previewGroupAttachment(
        _ attachment: GroupAttachment,
        event: GroupEvent,
        in ref: GroupRoomRef,
        previewRoot: URL = FileManager.default.temporaryDirectory
    ) async throws -> URL {
        let data = try await client.groupDownload(gatewayId: ref.gatewayId, profile: nil, roomId: ref.roomId,
                                                  eventId: event.eventId, attachmentId: attachment.attachmentId)
        try Task.checkCancellation()
        let folder = previewRoot
            .appendingPathComponent(GroupPhoneRules.previewFolder, isDirectory: true)
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        let url = folder.appendingPathComponent(GroupPhoneRules.fileName(attachment.name))
        do {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            try data.write(to: url)
            return url
        } catch {
            try? FileManager.default.removeItem(at: folder)
            throw error
        }
    }
}

enum GroupPhoneRules {
    static let maxAttachmentBytes = 15 * 1024 * 1024
    static let maxFilesPerPick = 8
    static let maxPurposeCharacters = 500
    static let maxNotesBytes = 4096
    /// Quick Look previews are written under `tmp/group-preview/<UUID>` so a launch can sweep them.
    static let previewFolder = "group-preview"

    /// Remove every Quick Look preview folder an earlier run left behind.
    static func sweepGroupPreviews(in base: URL = FileManager.default.temporaryDirectory) {
        let root = base.appendingPathComponent(previewFolder, isDirectory: true)
        try? FileManager.default.removeItem(at: root)
    }

    static func fileName(_ name: String) -> String {
        SafeFileName.sanitize(name)
    }

    static func peerStatus(_ status: String) -> String {
        switch status {
        case "ready": "Joined"
        case "needs_reauthorization": "Access ended"
        case "unavailable": "Not answering"
        default: "Not joined"
        }
    }

    static func relayStatusLine(_ status: BotRelayStatus) -> String {
        let outboxes = status.routes == 1 ? "outbox" : "outboxes"
        let gateways = status.gateways == 1 ? "gateway" : "gateways"
        return "Watching \(status.routes) \(outboxes) on \(status.gateways) \(gateways) · \(status.delivered) delivered · \(status.waiting) waiting"
    }

    static func pauses(in screen: GroupRoomScreen) -> [Int64: GroupPause] {
        guard screen.events.contains(where: { $0.role == .paused }) else { return [:] }
        let limit = UInt32(clamping: screen.driver?.maxContinues ?? 0)
        return groupPauses(events: screen.events, maxContinues: limit).reduce(into: [:]) { $0[$1.seq] = $1 }
    }

    static func contextError(purpose: String, notes: String, routing: GroupRouting, members: [GroupMember]) -> String? {
        if purpose.trimmingCharacters(in: .whitespacesAndNewlines).unicodeScalars.count > maxPurposeCharacters {
            return "The purpose can be at most \(maxPurposeCharacters) characters."
        }
        if notes.trimmingCharacters(in: .whitespacesAndNewlines).utf8.count > maxNotesBytes {
            return "Shared notes can be at most \(maxNotesBytes) bytes."
        }
        if let lead = routing.leadMemberId, !members.contains(where: { $0.memberId == lead }) {
            return "Choose a member who can lead this group."
        }
        return nil
    }

    static func author(of event: GroupEvent, in screen: GroupRoomScreen) -> String {
        if event.own { return "You" }
        return event.actorDisplayName ?? screen.member(event.memberId).map(HermesAppModel.groupMemberName) ?? event.actorId
    }

    static func notice(for event: GroupEvent, in screen: GroupRoomScreen) -> String {
        let title: String
        switch event.kind {
        case "turn.failed": title = "Turn failed"
        case "turn.cancelled": title = "Turn cancelled"
        case "turn.deferred": title = "Turn deferred"
        case "member.unavailable": title = "Member unavailable"
        case "room.stop_requested": title = "Stop requested"
        case "room.disbanded": title = "Group disbanded"
        case "authority.lost": title = "Group ownership changed"
        default: title = event.kind
        }
        let member = screen.member(event.memberId).map(HermesAppModel.groupMemberName)
        let reason = event.reason == "member_unavailable" ? "The bot did not answer in time" : event.reason
        return [member, title, reason].compactMap { $0 }.joined(separator: " · ")
    }
}

/// The room-details form's draft, kept in the room's screen (`GroupRoomScreen.details`) so closing
/// the details — Done, a swipe down, the iPad pane's toggle, a rotation, leaving the room — does
/// not lose unsaved edits.
struct GroupDetailsDraft: Equatable, Sendable {
    var purpose: String
    var notes: String
    var routing: GroupRouting
    /// Anything typed since the last save (or the last read of the room's context).
    var edited = false

    init(_ context: GroupContext?) {
        purpose = context?.purpose ?? ""
        notes = context?.notes ?? ""
        routing = GroupRouting(context)
    }
}

enum GroupRouting: Hashable {
    case everyone
    case automatic
    case lead(String)

    init(_ context: GroupContext?) {
        switch context?.routing {
        case "auto": self = .automatic
        case "lead":
            self = context?.leadMemberId.map(Self.lead) ?? .everyone
        default: self = .everyone
        }
    }

    var method: String {
        switch self {
        case .everyone: "everyone"
        case .automatic: "auto"
        case .lead: "lead"
        }
    }

    var leadMemberId: String? {
        if case .lead(let id) = self { return id }
        return nil
    }
}
