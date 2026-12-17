import HermesCore
import SwiftUI
import UIKit

/// Angelos for iPhone and iPad. The model layer (`Model/`) came from the retired SwiftUI Mac app;
/// the views and the platform glue (`Platform/`) are this app's own.
@main
struct AngelosApp: App {
    private static var didSweepTempPreviews = false
    /// Tokens, SSH keys and P2P device keys in the Keychain; P2P gateways over Bare Kit's worklet.
    @State private var model = HermesAppModel.makeDefault(secretStore: KeychainSecretStore.makeDefault(), p2pTransport: BareKitP2pTransport())
    @State private var backgroundHold = BackgroundWorkHold()
    @State private var networkWatch = NetworkPathWatch()
    /// The first-run permission onboarding's progress (PLAN item 11).
    @State private var permissionOnboarding = PermissionOnboarding()
    /// Every window left the screen since the app was last in front.
    @State private var wasInBackground = false
    /// Every window at once: active while one is in front, background once all have left.
    @Environment(\.scenePhase) private var scenePhase

    init() {
        // iOS hands a tap on a notice that launches the app to the notification delegate, which
        // must be set before the app finishes launching: made here rather than whenever the model
        // is. A tap that comes before the model waits in the deliverer.
        _ = NotificationDeliverers.platform()
        AppFont.applyToSystemChrome()
        if !Self.didSweepTempPreviews {
            Self.didSweepTempPreviews = true
            GroupPhoneRules.sweepGroupPreviews()
            HermesAppModel.sweepMessageFilePreviews()
        }
    }

    var body: some Scene {
        WindowGroup {
            RootView()
                .modifier(BotFaceTimeline())
                .tint(AppTheme.accent)
                .toggleStyle(MonoSwitchToggleStyle())
                .font(AppFont.body)
                .environment(model)
                .environment(permissionOnboarding)
                .task {
                    model.fileSaver = DocumentExporter()
                    model.openInBrowser = { AdminWebPage.open($0) }
                    networkWatch.start { [model] event in _ = model.handleNetworkPathEvent(event) }
                    await model.start()
                    model.syncShareDestinationSnapshot()
                    model.resumePendingShare()
                }
                .onReceive(NotificationCenter.default.publisher(for: UIApplication.willTerminateNotification)) { _ in
                    model.shutdown()
                }
        }
        .onChange(of: scenePhase) { _, phase in
            // Not active (in the background, or under Control Center, the app switcher or a
            // system alert): a request now notifies even in the chat on screen. Back in front,
            // `appDidBecomeActive()` atomically clears on-screen notices, bumps `appActivations`
            // for in-flight dials, and dials idle/failed gateways in one main-actor turn so the
            // Local Network alert redial can never be dropped.
            if phase == .active {
                model.appDidBecomeActive()
                model.resumePendingShare()
            } else {
                model.setAppActive(false)
            }
            // In the background, hold a short grace (or the full OS budget while chats work) so
            // quick app switches keep sockets and the DHT up; suspend P2P only when the hold ends.
            backgroundHold.follow(model, inBackground: phase == .background)
            if phase == .background {
                wasInBackground = true
                model.openedByShare = false
                model.deferredShareId = nil
                model.stopDictationForBackground()
            }
            if phase == .active && wasInBackground {
                wasInBackground = false
                // Always run `appForegrounded()` (a cheap 2 s socket ping) on return even within
                // the grace so dead NAT mappings are caught immediately; skip the "Reconnecting…"
                // overlay when sockets stayed awake through the grace.
                let keptAlive = backgroundHold.keptP2pAliveThroughLastBackground && !model.isP2pSuspended
                model.enqueueAppForeground(keptAliveWithinGrace: keptAlive)
            }
        }
    }
}
