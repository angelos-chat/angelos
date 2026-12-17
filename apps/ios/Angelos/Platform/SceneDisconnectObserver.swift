#if canImport(UIKit)
import SwiftUI
import UIKit

/// Detects real `UIWindowScene` teardown for the hosting `WindowGroup` window by matching
/// `UIScene.didDisconnectNotification` to this window's `UISceneSession.persistentIdentifier`.
///
/// Unlike SwiftUI's `.onDisappear` — which iOS can fire on `RootView` when a `.fullScreenCover`
/// (such as Bot Screen) is presented over it — `UIScene.didDisconnectNotification` fires only
/// when the scene itself actually disconnects.
struct SceneDisconnectObserver: UIViewRepresentable {
    var onAttach: (@MainActor (String) -> Void)? = nil
    let onDisconnect: @MainActor () -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(onAttach: onAttach, onDisconnect: onDisconnect)
    }

    func makeUIView(context: Context) -> ObserverView {
        let view = ObserverView(frame: .zero)
        view.isHidden = true
        view.isUserInteractionEnabled = false
        let coordinator = context.coordinator
        view.onWindowScene = { scene in
            coordinator.attach(to: scene)
        }
        return view
    }

    func updateUIView(_ uiView: ObserverView, context: Context) {
        let coordinator = context.coordinator
        coordinator.onAttach = onAttach
        coordinator.onDisconnect = onDisconnect
        uiView.onWindowScene = { scene in
            coordinator.attach(to: scene)
        }
        if let scene = uiView.window?.windowScene {
            coordinator.attach(to: scene)
        }
    }

    static func dismantleUIView(_ uiView: ObserverView, coordinator: Coordinator) {
        uiView.onWindowScene = nil
        coordinator.detach()
    }

    final class ObserverView: UIView {
        var onWindowScene: (@MainActor (UIWindowScene) -> Void)?

        override func didMoveToWindow() {
            super.didMoveToWindow()
            // Only attach when moved into a live window scene; a temporary `window == nil`
            // (for example under a full-screen presentation) keeps watching the attached session.
            if let scene = window?.windowScene {
                onWindowScene?(scene)
            }
        }
    }

    @MainActor
    final class Coordinator {
        var onAttach: (@MainActor (String) -> Void)?
        var onDisconnect: @MainActor () -> Void
        private var tracker = SceneSessionDisconnectTracker()
        nonisolated(unsafe) private var token: NSObjectProtocol?

        init(onAttach: (@MainActor (String) -> Void)?, onDisconnect: @escaping @MainActor () -> Void) {
            self.onAttach = onAttach
            self.onDisconnect = onDisconnect
        }

        deinit {
            if let token {
                NotificationCenter.default.removeObserver(token)
            }
        }

        func attach(to scene: UIWindowScene) {
            let sessionId = scene.session.persistentIdentifier
            guard tracker.sessionId != sessionId else { return }
            tracker.attach(sessionId: sessionId)
            onAttach?(sessionId)
            detach()
            token = NotificationCenter.default.addObserver(
                forName: UIScene.didDisconnectNotification,
                object: nil,
                queue: .main
            ) { [weak self] notification in
                MainActor.assumeIsolated {
                    let disconnectedId = (notification.object as? UIScene)?.session.persistentIdentifier
                    self?.handleDisconnect(sessionId: disconnectedId)
                }
            }
        }

        func detach() {
            if let token {
                NotificationCenter.default.removeObserver(token)
                self.token = nil
            }
        }

        private func handleDisconnect(sessionId: String?) {
            guard tracker.shouldClose(forDisconnectedSession: sessionId) else { return }
            detach()
            onDisconnect()
        }
    }
}
#endif
