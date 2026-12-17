#if canImport(UIKit)
import Foundation
import XCTest
@testable import Angelos

/// The phone's stacks (SwiftUI, so not in the Linux harness): a closed chat leaves no dead screen.
@MainActor
final class ShownChatsTests: XCTestCase {
    private let room = GroupRoomRef(gatewayId: "g1", roomId: "r1")

    func testAClosedChatLeavesTheStacksAlsoUnderAnotherOne() {
        let (empty, running) = (UUID(), UUID())
        let shown = ShownChats()
        shown.push(.allBots, on: "chats")
        shown.push(.chat(empty), on: "chats")
        shown.push(.workspace(empty), on: "chats")
        shown.push(.chat(running), on: "chats")
        shown.push(.chat(empty), on: "projects")

        shown.removeChats(notIn: [running])
        XCTAssertEqual(shown.path("chats"), [.allBots, .chat(running)])
        XCTAssertEqual(shown.path("projects"), [])
    }

    func testAnEndedGroupRoomLeavesTheStackItIsOn() {
        let shown = ShownChats()
        shown.push(.allBots, on: "chats")
        shown.push(.groupRoom(room), on: "chats")
        shown.remove(.groupRoom(room))
        XCTAssertEqual(shown.path("chats"), [.allBots])
    }
}
#endif
