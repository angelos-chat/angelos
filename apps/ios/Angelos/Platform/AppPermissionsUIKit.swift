#if canImport(UIKit) && canImport(AVFoundation) && canImport(UserNotifications) && canImport(Network)
import Foundation
import UserNotifications

/// Reads and asks for the onboarding's permissions on iOS (PLAN item 11): local network through
/// `LocalNetworkProbe` (iOS has no API to read it, so its status is the probe's last answer),
/// notifications through `UNUserNotificationCenter`, and the camera through `QrCameraAuthorization`.
@MainActor
enum AppPermissions {
    static func statuses(record: PermissionOnboardingRecord) async -> [PermissionStep: PermissionStatus] {
        var statuses: [PermissionStep: PermissionStatus] = [:]
        for step in PermissionStep.allCases {
            statuses[step] = await status(step, record: record)
        }
        return statuses
    }

    static func status(_ step: PermissionStep, record: PermissionOnboardingRecord) async -> PermissionStatus {
        switch step {
        case .localNetwork:
            return record.localNetworkStatus
        case .notifications:
            switch await UNUserNotificationCenter.current().notificationSettings().authorizationStatus {
            case .notDetermined: return .notDetermined
            case .denied: return .denied
            case .authorized, .provisional, .ephemeral: return .granted
            @unknown default: return .granted
            }
        case .camera:
            switch QrCameraAuthorization.currentStatus() {
            case .unavailable: return .notApplicable
            case .notDetermined: return .notDetermined
            case .authorized: return .granted
            case .denied, .restricted: return .denied
            }
        }
    }

    /// Asks iOS for `step`; its alert shows only while the permission is undecided. `nil` when no
    /// answer came (the local network probe timed out).
    static func request(_ step: PermissionStep) async -> Bool? {
        switch step {
        case .localNetwork:
            return await LocalNetworkProbe().run()
        case .notifications:
            let center = UNUserNotificationCenter.current()
            return (try? await center.requestAuthorization(options: [.alert, .sound, .badge])) ?? false
        case .camera:
            return await QrCameraAuthorization.requestAccess() == .authorized
        }
    }
}
#endif
