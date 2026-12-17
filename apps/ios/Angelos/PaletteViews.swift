import HermesCore
import SwiftUI

extension View {
    /// The ⌘K command palette and the ⇧⌘K gateway switcher over the app, and the hardware-keyboard
    /// shortcuts (`HardwareShortcut`). `stack` is the list tab in front, whose chat ⌘W closes;
    /// `showSettings` brings the Settings tab forward.
    func commandPalette(navigation: ShownChats, stack: String?, showSettings: @escaping () -> Void) -> some View {
        modifier(CommandPaletteHost(navigation: navigation, stack: stack, showSettings: showSettings))
    }
}

/// "Command Palette" in a list's or a chat's "…" menu: the palette by touch (⌘K from a keyboard).
struct PaletteMenuItem: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        Button("Command Palette", systemImage: "command") { model.presentCommandPalette() }
    }
}

/// The palette and the switcher lie over the whole app rather than in a sheet, as on Android and
/// desktop: a row's question or sheet then comes up at once, and a chat's sudo prompt can still
/// come up over them. They fill an iPhone's screen; on an iPad they are a panel near the top of the
/// window over the dimmed app.
private struct CommandPaletteHost: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.horizontalSizeClass) private var widthClass
    @Environment(\.verticalSizeClass) private var heightClass
    let navigation: ShownChats
    let stack: String?
    let showSettings: () -> Void

    func body(content: Content) -> some View {
        content
            .background { ShortcutKeys(run: runShortcut) }
            .overlay {
                if model.isCommandPalettePresented {
                    CommandPalettePanel(docked: docked, go: go)
                        .transition(.opacity)
                } else if model.isGatewaySwitcherPresented {
                    GatewaySwitcherPanel(docked: docked, go: go)
                        .transition(.opacity)
                }
            }
            .animation(.easeOut(duration: 0.15), value: model.isCommandPalettePresented)
            .animation(.easeOut(duration: 0.15), value: model.isGatewaySwitcherPresented)
            // A notice or the banner pushed a chat: that chat shows, not the palette over it.
            .onChange(of: navigation.paths) { model.dismissPalette() }
    }

    private var docked: Bool { widthClass == .regular && heightClass == .regular }

    private func go(_ next: PaletteNavigation?) {
        switch next {
        case .showSettings?: showSettings()
        case .closeChat?: closeChatOnTop()
        case nil: break
        }
    }

    /// ⌘W: back from the chat on top of the list tab in front.
    private func closeChatOnTop() {
        guard let stack, case .chat? = navigation.path(stack).last else { return }
        navigation.setPath(Array(navigation.path(stack).dropLast()), for: stack)
    }

    private func runShortcut(_ shortcut: HardwareShortcut) {
        // Under a sheet, a question or a menu, the keys are theirs.
        guard !isCovered else { return }
        go(model.runShortcut(shortcut))
    }

    /// iOS shows something over the app's window (a sheet, an alert, a menu), the gateway editor and
    /// sheets of other screens included, which the model does not know about.
    private var isCovered: Bool {
        UIApplication.shared.connectedScenes.contains { scene in
            guard let scene = scene as? UIWindowScene, scene.activationState == .foregroundActive else { return false }
            return scene.keyWindow?.rootViewController?.presentedViewController != nil
        }
    }
}

/// The shortcuts as buttons nobody sees: their keys work on every tab and in the palette, and iPadOS
/// lists them while ⌘ is held. One with nothing to do is off, so its key goes on to iOS.
private struct ShortcutKeys: View {
    @Environment(HermesAppModel.self) private var model
    let run: (HardwareShortcut) -> Void

    var body: some View {
        ZStack {
            ForEach(HardwareShortcut.allCases, id: \.self) { shortcut in
                Button(shortcut.title) { run(shortcut) }
                    .keyboardShortcut(shortcut.key, modifiers: shortcut.modifiers)
                    .disabled(!model.canRunShortcut(shortcut))
            }
        }
        .frame(width: 0, height: 0)
        .opacity(0)
        .accessibilityHidden(true)
    }
}

private extension HardwareShortcut {
    var key: KeyEquivalent {
        switch self {
        case .newChat: KeyEquivalent("n")
        case .close: KeyEquivalent("w")
        case .commandPalette, .gatewaySwitcher: KeyEquivalent("k")
        case .stop: KeyEquivalent(".")
        case .refresh, .reconnect: KeyEquivalent("r")
        case .settings: KeyEquivalent(",")
        }
    }

    var modifiers: EventModifiers {
        switch self {
        case .gatewaySwitcher, .reconnect: [.command, .shift]
        case .newChat, .close, .commandPalette, .stop, .refresh, .settings: .command
        }
    }
}

// MARK: - Palette

/// ⌘K: every gateway's chats, the gateways, the focused gateway's commands and the actions of the
/// chat on screen, filtered by every word typed (`PaletteItem.filter`). A tap runs a row; Return
/// (Go) runs the highlighted one, which ↑ and ↓ move.
private struct CommandPalettePanel: View {
    @Environment(HermesAppModel.self) private var model
    let docked: Bool
    let go: (PaletteNavigation?) -> Void
    @State private var query = ""
    @State private var highlighted: String?

    var body: some View {
        let rows = Array(PaletteItem.filter(model.phonePaletteItems(), query: query).prefix(PaletteHighlight.rowLimit))
        let ids = rows.map(\.id)
        let current = PaletteHighlight.resolved(ids, highlighted)
        QuickSwitchPanel(
            docked: docked, prompt: "Search chats, gateways and commands", query: $query,
            move: { highlighted = PaletteHighlight.moved(ids, from: current, by: $0) },
            submit: {
                if let row = rows.first(where: { $0.id == current }) { run(row) }
            },
            close: { model.dismissPalette() }
        ) {
            if rows.isEmpty {
                NoRows(text: "Nothing matches “\(query.trimmingCharacters(in: .whitespaces))”.")
            } else {
                PaletteRows(rows: rows, current: current, run: run)
            }
        } footer: {
            EmptyView()
        }
        .onChange(of: query) { highlighted = nil }
    }

    private func run(_ row: PaletteItem) {
        go(model.runPaletteItem(row.action))
    }
}

private struct PaletteRows: View {
    let rows: [PaletteItem]
    let current: String?
    let run: (PaletteItem) -> Void

    var body: some View {
        ScrollViewReader { proxy in
            List(rows) { row in
                Button {
                    run(row)
                } label: {
                    PaletteRow(item: row)
                }
                .foregroundStyle(row.action == .deleteSession ? Color.red : Color.primary)
                .listRowBackground(row.id == current ? AppTheme.selected : Color.clear)
            }
            .listStyle(.plain)
            .scrollContentBackground(.hidden)
            .scrollDismissesKeyboard(.immediately)
            .onChange(of: current) { _, id in
                if let id { proxy.scrollTo(id) }
            }
        }
    }
}

/// A palette row: its symbol, its title (a command's in monospace) and what it acts on.
private struct PaletteRow: View {
    let item: PaletteItem

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: item.systemImage)
                .foregroundStyle(.secondary)
                .frame(width: 24)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(item.title)
                    .font(isCommand ? AppFont.mono(.body) : AppFont.body)
                    .lineLimit(1)
                if let subtitle = item.subtitle, !subtitle.isEmpty {
                    Text(subtitle)
                        .font(AppFont.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
            }
            Spacer(minLength: 0)
        }
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }

    private var isCommand: Bool {
        if case .insertCommand = item.action { true } else { false }
    }
}

// MARK: - Gateway switcher

/// ⇧⌘K: the gateways with their connection, address and operator, the focused one first in line.
/// Choosing one focuses it, so new chats go there; Manage Gateways… opens Settings.
private struct GatewaySwitcherPanel: View {
    @Environment(HermesAppModel.self) private var model
    let docked: Bool
    let go: (PaletteNavigation?) -> Void
    @State private var query = ""
    @State private var highlighted: String?

    var body: some View {
        let shown = model.switcherGateways(matching: query)
        let ids = shown.map(\.id)
        let focusedId = model.activeGateway?.id
        // The focused gateway until something is typed, then the first match.
        let current = PaletteHighlight.resolved(ids, highlighted ?? (query.isEmpty ? focusedId : nil))
        QuickSwitchPanel(
            docked: docked, prompt: "Focus a gateway", query: $query,
            move: { highlighted = PaletteHighlight.moved(ids, from: current, by: $0) },
            submit: {
                if let current { model.focusGateway(current) }
            },
            close: { model.dismissPalette() }
        ) {
            if shown.isEmpty {
                NoRows(text: model.gateways.isEmpty
                    ? "No gateways yet. Add one in Settings."
                    : "No gateways match “\(query.trimmingCharacters(in: .whitespaces))”.")
            } else {
                ScrollViewReader { proxy in
                    List(shown) { gateway in
                        HStack(spacing: 8) {
                            Button {
                                model.focusGateway(gateway.id)
                            } label: {
                                GatewaySwitcherRow(gateway: gateway, state: model.state(for: gateway.id), focused: gateway.id == focusedId)
                            }
                            .foregroundStyle(Color.primary)
                            if gateway.paused {
                                Button("Resume") {
                                    model.toggleGatewayPaused(id: gateway.id, paused: false)
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                            }
                        }
                        .listRowBackground(gateway.id == current ? AppTheme.selected : Color.clear)
                    }
                    .listStyle(.plain)
                    .scrollContentBackground(.hidden)
                    .scrollDismissesKeyboard(.immediately)
                    .onChange(of: current) { _, id in
                        if let id { proxy.scrollTo(id) }
                    }
                }
            }
        } footer: {
            VStack(spacing: 0) {
                Divider()
                Button("Manage Gateways…", systemImage: "gearshape") { go(model.runShortcut(.settings)) }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 12)
            }
        }
        .onChange(of: query) { highlighted = nil }
    }
}

/// A gateway in the switcher: its connection's dot, its kind, name, address, operator and state.
private struct GatewaySwitcherRow: View {
    let gateway: GatewayConfig
    let state: HermesAppModel.ConnectionState
    let focused: Bool

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: "circle.fill")
                .font(AppFont.symbol(size: 9))
                .foregroundStyle(dot)
                .accessibilityHidden(true)
            Image(systemName: gateway.connectionSystemImage)
                .foregroundStyle(.secondary)
                .frame(width: 24)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(gateway.name)
                        .lineLimit(1)
                    if gateway.paused {
                        Text("Paused")
                            .font(AppFont.ui(.caption2, .semibold))
                            .padding(.horizontal, 6)
                            .padding(.vertical, 1)
                            .background(Color.secondary.opacity(0.15), in: Capsule())
                            .foregroundStyle(.secondary)
                    }
                }
                Text([gateway.addressSummary, gateway.operatorName, statusLabel].filter { !$0.isEmpty }.joined(separator: " · "))
                    .font(AppFont.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 8)
            if focused {
                Label("Focused", systemImage: "checkmark")
                    .labelStyle(.titleAndIcon)
                    .font(AppFont.ui(.caption, .semibold))
                    .foregroundStyle(AppTheme.accent)
            }
        }
        .opacity(gateway.paused ? 0.65 : 1.0)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }

    private var statusLabel: String {
        gateway.paused ? "Paused" : state.shortLabel
    }

    private var dot: Color {
        if gateway.paused { return .secondary }
        return switch state {
        case .connected: .green
        case .connecting, .reconnecting: .orange
        case .failed: .red
        case .disconnected: .secondary
        }
    }
}

// MARK: - Shared

/// The search field over a list that the palette and the switcher share: the whole screen on an
/// iPhone, a panel near the top of the window on an iPad (tapping the dimmed app closes it).
private struct QuickSwitchPanel<Rows: View, Footer: View>: View {
    let docked: Bool
    let prompt: String
    @Binding var query: String
    let move: (Int) -> Void
    let submit: () -> Void
    let close: () -> Void
    @ViewBuilder let rows: () -> Rows
    @ViewBuilder let footer: () -> Footer
    @FocusState private var searching: Bool

    var body: some View {
        if docked {
            ZStack(alignment: .top) {
                Color.black.opacity(0.2)
                    .ignoresSafeArea()
                    .contentShape(Rectangle())
                    .onTapGesture(perform: close)
                    .accessibilityHidden(true)
                panel
                    .frame(maxWidth: 620, maxHeight: 540)
                    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
                    .clipShape(RoundedRectangle(cornerRadius: 18, style: .continuous))
                    .shadow(color: .black.opacity(0.2), radius: 24, y: 8)
                    .padding(.horizontal, 24)
                    .padding(.top, 60)
            }
        } else {
            panel
                .background(Color(uiColor: .systemBackground).ignoresSafeArea())
        }
    }

    private var panel: some View {
        VStack(spacing: 0) {
            searchBar
            Divider()
            rows()
                .frame(maxHeight: .infinity)
            footer()
        }
        // VoiceOver stays in the panel; its escape gesture closes it.
        .accessibilityAddTraits(.isModal)
        .accessibilityAction(.escape, close)
    }

    private var searchBar: some View {
        HStack(spacing: 10) {
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass")
                    .foregroundStyle(.secondary)
                    .accessibilityHidden(true)
                TextField(prompt, text: $query)
                    .focused($searching)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .submitLabel(.go)
                    .onSubmit { submit() }
                    // A hardware keyboard's ↑ and ↓ move the highlight; Esc closes.
                    .onKeyPress(.downArrow) {
                        move(1)
                        return .handled
                    }
                    .onKeyPress(.upArrow) {
                        move(-1)
                        return .handled
                    }
                    .onKeyPress(.escape) {
                        close()
                        return .handled
                    }
                if !query.isEmpty {
                    Button {
                        query = ""
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .foregroundStyle(.tertiary)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Clear")
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 8)
            .background(Color(uiColor: .tertiarySystemFill), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
            Button("Cancel", action: close)
                .keyboardShortcut(.cancelAction)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .task {
            // Focus asked for while the panel still fades in can show a caret that takes no keys.
            try? await Task.sleep(for: .milliseconds(150))
            searching = true
        }
    }
}

/// Why a list is empty, near its top.
private struct NoRows: View {
    let text: String

    var body: some View {
        Text(text)
            .foregroundStyle(.secondary)
            .multilineTextAlignment(.center)
            .padding(.horizontal, 24)
            .padding(.vertical, 48)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
    }
}
