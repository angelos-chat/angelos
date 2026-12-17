import Foundation

// Group chats and the relay (core `groups.rs`, `relay.rs`): the generated records and enums are
// plain values, so they cross concurrency domains.
extension GroupsMode: @unchecked Sendable {}
extension GroupPeerTarget: @unchecked Sendable {}
extension GroupCapabilities: @unchecked Sendable {}
extension GroupPeerPin: @unchecked Sendable {}
extension GroupMember: @unchecked Sendable {}
extension GroupRoom: @unchecked Sendable {}
extension GroupContext: @unchecked Sendable {}
extension GroupPendingAction: @unchecked Sendable {}
extension GroupMemberActivity: @unchecked Sendable {}
extension GroupPeerStatus: @unchecked Sendable {}
extension GroupDriverStatus: @unchecked Sendable {}
extension GroupRoomState: @unchecked Sendable {}
extension GroupAttachment: @unchecked Sendable {}
extension GroupEventRole: @unchecked Sendable {}
extension GroupEvent: @unchecked Sendable {}
extension GroupRoomRead: @unchecked Sendable {}
extension GroupPause: @unchecked Sendable {}
extension GroupDraft: @unchecked Sendable {}
extension GroupPendingSend: @unchecked Sendable {}
extension GroupSendOutcome: @unchecked Sendable {}
extension GroupMemberPick: @unchecked Sendable {}
extension GroupJoinProblem: @unchecked Sendable {}
extension GroupCreateOutcome: @unchecked Sendable {}
extension BotRelayStatus: @unchecked Sendable {}
extension BotRelayPass: @unchecked Sendable {}
