import Foundation

// Bot Screen (core `screen.rs`): the generated records are plain values, and `BotScreen` is a
// thread-safe Rust object (its methods lock inside), so they cross concurrency domains.
extension DisplayLeaseHolder: @unchecked Sendable {}
extension DisplayLease: @unchecked Sendable {}
extension DisplayStatus: @unchecked Sendable {}
extension DisplayEvent: @unchecked Sendable {}
extension ScreenState: @unchecked Sendable {}
extension ScreenUpdate: @unchecked Sendable {}
extension BotScreen: @unchecked Sendable {}
