import HermesCore
import SwiftUI
import UIKit

/// The 4th Workspace pane: renders agent-built HTML/SVG, images, PDFs, Source, and permitted web
/// pages with a compact mobile browser bar and lifecycle overlays (D3, D5, D6, D7, D8).
struct WorkspacePreviewPane: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.openURL) private var openURL
    let target: SessionTarget
    @State private var webController = PreviewWebViewController()

    var body: some View {
        let pane = model.rail.previews[target.ref]
        let tabs = pane?.tabs ?? []
        let paused = model.isGatewayPaused(target.ref.gatewayId)
        let connected = model.isConnected(target.ref.gatewayId)
        VStack(spacing: 0) {
            if let tab = pane?.selected {
                browserBar(tab: tab, tabs: tabs, paused: paused)
                Divider()
                content(tab: tab, pane: pane, paused: paused, connected: connected)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ContentUnavailableView("Nothing to Preview Yet", systemImage: "globe",
                                       description: Text("HTML, SVG, images, PDFs, or pages the agent opens appear here."))
            }
        }
    }

    private func browserBar(tab: PreviewTab, tabs: [PreviewTab], paused: Bool) -> some View {
        HStack(spacing: 8) {
            Button { webController.goBack() } label: { Image(systemName: "chevron.left") }
                .disabled(!tab.usesWebView || !webController.canGoBack).accessibilityLabel("Back")
            Button { webController.goForward() } label: { Image(systemName: "chevron.right") }
                .disabled(!tab.usesWebView || !webController.canGoForward).accessibilityLabel("Forward")
            Button { model.reloadPreview(target.ref, id: tab.id) } label: { Image(systemName: "arrow.clockwise") }
                .disabled(paused || !tab.canReload).accessibilityLabel("Reload")
            Text(verbatim: tab.barAddress)
                .font(AppFont.mono(.caption)).foregroundStyle(.secondary)
                .lineLimit(1).truncationMode(.middle).frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityLabel("Address \(tab.displayAddress)")
            Button { UIPasteboard.general.string = tab.displayAddress; model.lastNotice = "Copied." } label: {
                Image(systemName: "doc.on.doc")
            }.accessibilityLabel("Copy Address")
            if tab.canToggleSource && tab.fileKind == .markdown {
                Button(tab.showsSource ? "Formatted" : "Raw") {
                    model.setPreviewMode(target.ref, id: tab.id, mode: tab.showsSource ? .preview : .source)
                }.accessibilityLabel(tab.showsSource ? "Show Formatted" : "Show Raw")
            } else if tab.canToggleSource {
                Button { model.setPreviewMode(target.ref, id: tab.id, mode: tab.showsSource ? .preview : .source) } label: {
                    Image(systemName: tab.showsSource ? "globe" : "chevron.left.forwardslash.chevron.right")
                }.accessibilityLabel(tab.showsSource ? "Show Preview" : "Show Source")
            }
            Menu {
                if tabs.count > 1 {
                    Section(titled: "Open Previews") {
                        ForEach(tabs) { item in
                            Button { model.selectPreviewTab(target.ref, id: item.id) } label: {
                                if item.id == tab.id { Label(item.title, systemImage: "checkmark") } else { Text(item.title) }
                            }
                        }
                    }
                }
                Section {
                    Button("Close Tab", systemImage: "xmark", role: .destructive) { model.closePreviewTab(target.ref, id: tab.id) }
                    if tabs.count > 1 {
                        Button("Close All Tabs", systemImage: "xmark.circle", role: .destructive) { model.closePreviews(target.ref, matching: "") }
                    }
                }
            } label: {
                HStack(spacing: 3) {
                    if tabs.count > 1 { Text("\(tabs.count)").font(AppFont.ui(.caption2, .semibold).monospacedDigit()) }
                    Image(systemName: "ellipsis.circle")
                }
            }.accessibilityLabel("Preview Tabs")
            Button { model.closePreviewTab(target.ref, id: tab.id) } label: { Image(systemName: "xmark") }
                .accessibilityLabel("Close Tab")
        }
        .buttonStyle(.borderless).font(AppFont.callout).padding(.horizontal, 12).padding(.vertical, 8).background(.bar)
    }

    @ViewBuilder
    private func content(tab: PreviewTab, pane: PreviewPane?, paused: Bool, connected: Bool) -> some View {
        if paused {
            ContentUnavailableView {
                Label("Gateway Paused", systemImage: "pause.circle")
            } description: {
                Text("Resume the gateway to load previews.")
            } actions: {
                Button("Resume") { model.toggleGatewayPaused(id: target.ref.gatewayId, paused: false) }
                    .buttonStyle(.monoProminent)
            }
        } else if !connected && (tab.isFile || tab.isForwardedWeb) {
            ContentUnavailableView("Gateway Disconnected", systemImage: "bolt.horizontal.circle",
                                   description: Text("Reconnect to the gateway to load this preview."))
        } else if tab.crashed {
            reloadableError(title: "Preview Stopped", icon: "exclamationmark.triangle",
                            message: "The web content process ended unexpectedly.", tab: tab, prominent: true)
        } else if tab.restRefused {
            reloadableError(title: "REST API Required", icon: "lock.shield",
                            message: tab.loadError ?? "REST API access is required to preview files on this gateway.", tab: tab)
        } else if tab.showsSource || tab.fileKind == .markdown {
            sourceView(file: pane?.files[tab.id], tab: tab)
        } else {
            switch tab.target {
            case .external(let url, let reason):
                ContentUnavailableView {
                    Label("External Link", systemImage: "safari")
                } description: {
                    Text(reason)
                } actions: {
                    if let safe = MarkdownLinks.safeURL(from: url) {
                        Button("Open in Browser") { model.openChatLink(safe) { openURL($0) } }.buttonStyle(.monoProminent)
                    }
                }
            case .unreachable(_, let reason):
                ContentUnavailableView("Page Unreachable", systemImage: "network.slash", description: Text(reason))
            case .unsupported(_, let reason):
                ContentUnavailableView("Cannot Open in Preview", systemImage: "exclamationmark.triangle", description: Text(reason))
            case .web, .file:
                webBody(tab: tab)
            }
        }
    }

    @ViewBuilder
    private func webBody(tab: PreviewTab) -> some View {
        if let loadError = tab.loadError {
            reloadableError(title: "Could Not Load Preview", icon: "exclamationmark.triangle", message: loadError, tab: tab)
        } else {
            switch tab.page {
            case .failed(let message)?:
                reloadableError(title: "Could Not Load Preview", icon: "exclamationmark.triangle", message: message, tab: tab)
            case .loaded(let url)?:
                #if canImport(UIKit) && canImport(WebKit)
                PreviewWebViewRepresentable(
                    url: url, origin: tab.origin ?? "", reloadToken: tab.reloadToken, isAppActive: model.isAppActive,
                    fileSpec: fileSpec(for: tab), controller: webController, model: model,
                    onOpenExternal: { url in model.openChatLink(url) { openURL($0) } },
                    onPageFinished: { model.onPreviewPageFinished(target.ref, id: tab.id, loadedUrl: $0) },
                    onLoadError: { model.onPreviewLoadError(target.ref, id: tab.id, isEntry: $0, isRestRefusal: $1, message: $2) },
                    onProcessTerminated: { model.onPreviewCrashed(target.ref, id: tab.id) },
                    onDownloadBlocked: { model.lastNotice = "Downloads inside Preview are blocked. Use Save from the chat instead." }
                )
                .id("\(tab.id.uuidString):\(tab.fileToken ?? "web"):\(tab.reloadToken)")
                #else
                ContentUnavailableView("Preview Unavailable", systemImage: "globe")
                #endif
            case .loading?, .none:
                ProgressView("Loading preview…").frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
    }

    private func reloadableError(title: String, icon: String, message: String, tab: PreviewTab, prominent: Bool = false) -> some View {
        ContentUnavailableView {
            Label(title, systemImage: icon)
        } description: {
            Text(message)
        } actions: {
            if prominent {
                Button("Reload") { model.reloadPreview(target.ref, id: tab.id) }.buttonStyle(.monoProminent)
            } else {
                Button("Reload") { model.reloadPreview(target.ref, id: tab.id) }.buttonStyle(.bordered)
            }
        }
    }

    #if canImport(UIKit) && canImport(WebKit)
    private func fileSpec(for tab: PreviewTab) -> PreviewWebViewFileSpec? {
        guard case .file(let path) = tab.target, let token = tab.fileToken, let root = tab.fileRoot else { return nil }
        return PreviewWebViewFileSpec(gatewayId: target.ref.gatewayId, token: token, root: root, entryPath: path)
    }
    #endif

    @ViewBuilder
    private func sourceView(file: OpenFile?, tab: PreviewTab) -> some View {
        switch file?.content {
        case .none, .loading?:
            ProgressView("Reading \(tab.title)…").frame(maxWidth: .infinity, maxHeight: .infinity)
        case .failed(let message)?:
            reloadableError(title: "Could Not Read Source", icon: "exclamationmark.triangle", message: message, tab: tab)
        case .loaded(.text(let text, _))? where tab.fileKind == .markdown && !tab.showsSource && !text.truncated:
            ScrollView {
                MarkdownView(text: text.text).padding(12)
                    .environment(\.chatTarget, target)
                    .environment(\.markdownDocument, tab.displayAddress)
            }.id(tab.id)
        case .loaded(.text(let text, let code))?:
            CodeViewerView(
                documentKey: "preview:\(tab.id.uuidString):\(file?.id.uuidString ?? ""):\(file?.revision ?? 0)",
                mode: .file(text: text, code: code, gutterMarks: []),
                onCopyNotice: { model.lastNotice = "Copied." }
            )
        case .loaded(.image)?:
            ContentUnavailableView("Binary File", systemImage: "doc", description: Text(tab.displayAddress))
        }
    }
}
