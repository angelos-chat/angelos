import HermesCore
import SwiftUI

extension EnvironmentValues {
    @Entry var openGroupBotScreen: ((BotScreenKey) -> Void)?
}

struct GroupBotScreenPresenter: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.modalWindowId) private var window

    func body(content: Content) -> some View {
        content
            .environment(\.openGroupBotScreen) {
                model.openScreenCover($0, window: window)
            }
            .fullScreenCover(item: cover, onDismiss: { model.screenCoverDidDismiss(window: window) }) { target in
                GroupBotScreenView(cover: target, window: window)
                    .environment(\.modalWindowId, window)
            }
    }

    /// The cover's token-identified state lives in the model (`hasOpenSheet` counts it, and
    /// `screenCoverVisible` switches modal sheets to present directly on top of the cover).
    private var cover: Binding<PresentedScreenCover?> {
        Binding(
            get: { model.presentedScreenCover(inWindow: window) },
            set: { next in
                if next == nil {
                    model.beginScreenCoverDismissal(window: window)
                } else if let next {
                    model.openScreenCover(next.key, window: window)
                }
            }
        )
    }
}

struct GroupOpenBotScreenButton: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.openGroupBotScreen) private var open
    let bot: RosterBot

    var body: some View {
        Button("Open Screen", systemImage: "display") { open?(model.screenKey(for: bot)) }
            .disabled(!model.opensSheetsNow)
    }
}

private struct GroupBotScreenView: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.scenePhase) private var scenePhase
    @State private var watching = false
    let cover: PresentedScreenCover
    let window: String

    private var key: BotScreenKey { cover.key }

    var body: some View {
        let state = model.screens[key] ?? BotScreenState()
        NavigationStack {
            VStack(spacing: 0) {
                if state.status?.running == true {
                    HStack {
                        Label(ScreenRules.controlLabel(state.lease), systemImage: "eye")
                            .accessibilityHint("Watch only")
                        Spacer()
                        if let display = ScreenRules.displayLabel(state.status) { Text(display).monospacedDigit() }
                    }
                    .font(AppFont.footnote)
                    .foregroundStyle(.secondary)
                    .padding(10)
                    .background(.bar)
                }
                content(state)
            }
            .navigationTitle(model.screenTitle(key))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Done") { model.beginScreenCoverDismissal(window: window) }
                }
                if showsReconnect(state.phase) {
                    ToolbarItem(placement: .primaryAction) {
                        Button("Reconnect", systemImage: "arrow.clockwise") { model.reconnectScreen(key) }
                            .disabled(!model.isConnected(key.gatewayId))
                    }
                }
            }
        }
        // Prompt sheets attach directly to the cover while it is visible so prompts present on top
        // of Bot Screen without closing it or waiting on dismissal timers.
        .modifier(AppModalSheetPresenter(window: window, onCover: true))
        .modifier(ModelNoticeAndErrorOverlay(enabled: model.coverOwnsFeedback(inWindow: window)))
        // Only while active: coming back, `.inactive` comes before the app's foreground step wakes
        // P2P and checks the sockets, and in the app switcher the live desktop should not stream.
        .onAppear {
            model.screenCoverDidAppear(cover, window: window)
            setWatching(scenePhase == .active)
        }
        .onChange(of: scenePhase) { _, phase in setWatching(phase == .active) }
        .onDisappear {
            setWatching(false)
        }
    }

    @ViewBuilder
    private func content(_ state: BotScreenState) -> some View {
        switch state.phase {
        case .checking:
            ProgressView("Checking the screen…").frame(maxWidth: .infinity, maxHeight: .infinity)
        case .failed(let message):
            ContentUnavailableView {
                Label("Could Not Read the Screen", systemImage: "exclamationmark.circle")
            } description: {
                Text(message)
            } actions: {
                Button("Try Again") { Task { await model.refreshScreenStatus(key) } }
            }
        case .needsNewerHermes:
            ContentUnavailableView("Screen Needs a Newer Hermes", systemImage: "arrow.up.circle",
                                   description: Text("Update Hermes on this bot’s gateway to use Screen."))
        case .unsupported:
            ContentUnavailableView("No Bot Screen on This Host", systemImage: "display",
                                   description: Text("Bot screens run on Linux gateway hosts. This bot uses the host’s display."))
        case .notInstalled(let command):
            ScrollView {
                VStack(spacing: 12) {
                    Label("Screen Isn’t Installed", systemImage: "display").font(AppFont.ui(.title2, .semibold))
                    if let command {
                        Text("Install TigerVNC and Xfce on the gateway host.")
                        CodeBlock(title: "Run on the gateway host", text: command)
                    } else {
                        Text("The gateway host has no supported package manager (apt, dnf or pacman).")
                    }
                    Button("Check Again") { Task { await model.refreshScreenStatus(key) } }
                }
                .multilineTextAlignment(.center)
                .frame(maxWidth: 560)
                .frame(maxWidth: .infinity)
                .padding()
            }
        case .off(let blocker):
            ContentUnavailableView {
                Label("Screen Is Off", systemImage: "display")
            } description: {
                Text(blocker ?? "Start this bot’s desktop to watch what it does.")
            } actions: {
                Button(state.starting ? "Starting…" : "Start Screen") { Task { await model.startScreen(key) } }
                    .buttonStyle(.monoProminent)
                    .disabled(state.starting || blocker != nil || !model.isConnected(key.gatewayId))
                if let error = state.actionError { Text(error).font(AppFont.footnote).foregroundStyle(.red) }
            }
        case .connecting, .live, .ended:
            GroupBotScreenPicture(canvas: model.screenCanvas(key))
                .background(.black)
                .overlay {
                    if state.phase == .connecting {
                        ProgressView("Connecting to the screen…")
                            .padding(12)
                            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
                    }
                }
                .safeAreaInset(edge: .bottom, spacing: 0) {
                    if case .ended(let reason) = state.phase {
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Screen Stream Ended").font(AppFont.headline)
                            if reason != "Screen stream ended" {
                                Text(reason).font(AppFont.footnote).textSelection(.enabled)
                            }
                        }
                        .padding(10)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(.bar)
                    }
                }
        }
    }

    private func showsReconnect(_ phase: ScreenPhase) -> Bool {
        switch phase {
        case .live, .ended: true
        default: false
        }
    }

    private func setWatching(_ open: Bool) {
        guard open != watching else { return }
        watching = open
        if open { model.screenWindowOpened(key) } else { model.screenWindowClosed(key) }
    }
}

/// Read the canvas revision here so a new frame updates only the picture. The image is rebuilt at
/// most ~20 times a second (one 50 ms pause coalesces a burst of frames), and never twice for one
/// revision.
private struct GroupBotScreenPicture: View {
    let canvas: ScreenCanvas
    @State private var image: CGImage?
    @State private var shownRevision = -1
    @State private var rebuild: Task<Void, Never>?

    var body: some View {
        GroupScreenZoomView(picture: image)
            .onAppear { scheduleRebuild() }
            .onChange(of: canvas.revision) { _, _ in scheduleRebuild() }
            .onDisappear {
                rebuild?.cancel()
                rebuild = nil
            }
    }

    private func scheduleRebuild() {
        guard rebuild == nil else { return }
        rebuild = Task {
            defer { rebuild = nil }
            try? await Task.sleep(for: .milliseconds(50))
            guard !Task.isCancelled else { return }
            rebuildImage()
        }
    }

    private func rebuildImage() {
        guard canvas.revision != shownRevision else { return }
        shownRevision = canvas.revision
        image = canvas.makeImage()
    }
}
