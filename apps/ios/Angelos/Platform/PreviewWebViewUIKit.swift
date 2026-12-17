#if canImport(UIKit) && canImport(WebKit)
import Foundation
import HermesCore
import SwiftUI
import UIKit
import WebKit

struct PreviewWebViewFileSpec: Equatable, Sendable {
    let gatewayId: String, token: String, root: PreviewRoot, entryPath: String
}

/// Thin UIKit/WebKit adapter (D3, D4, D8): nonPersistent store, empty content controller, no popups
/// or link previews or data detectors, not inspectable, scheme handler only on file tabs (weak server).
struct PreviewWebViewRepresentable: UIViewRepresentable {
    static let schemeName = "angelos-preview"

    let url: String, origin: String, reloadToken: Int, isAppActive: Bool
    let fileSpec: PreviewWebViewFileSpec?
    let controller: PreviewWebViewController
    let model: HermesAppModel
    let onOpenExternal: @MainActor (URL) -> Void
    let onPageFinished: @MainActor (String) -> Void
    let onLoadError: @MainActor (_ isEntry: Bool, _ isRestRefusal: Bool, _ message: String) -> Void
    let onProcessTerminated: @MainActor () -> Void
    let onDownloadBlocked: @MainActor () -> Void

    func makeCoordinator() -> Coordinator {
        let server: PreviewFileServer? = fileSpec.map { spec in
            let onErr = onLoadError
            return PreviewFileServer(
                token: spec.token, root: spec.root, entryPath: spec.entryPath,
                bindingProvider: { [weak model] in model?.previewFileBinding(token: spec.token) },
                isGatewayLive: { [weak model] in model?.isGatewayLiveForPreview(spec.gatewayId) ?? false },
                reader: { [weak model] binding, hostPath in
                    guard let model else { throw HermesError.Unavailable(message: "Preview closed.") }
                    return try await model.readPreviewFile(binding: binding, hostPath: hostPath)
                },
                onLoadError: { onErr($0, $1, $2) }
            )
        }
        return Coordinator(parent: self, fileServer: server)
    }

    func makeUIView(context: Context) -> WKWebView {
        let coord = context.coordinator
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.userContentController = WKUserContentController()
        config.defaultWebpagePreferences.allowsContentJavaScript = true
        config.preferences.javaScriptCanOpenWindowsAutomatically = false
        config.dataDetectorTypes = []
        if let server = coord.fileServer {
            model.registerPreviewServer(server)
            config.setURLSchemeHandler(PreviewSchemeHandlerAdapter(server: server), forURLScheme: Self.schemeName)
        }
        let webView = WKWebView(frame: .zero, configuration: config)
        webView.allowsLinkPreview = false
        webView.isInspectable = false
        webView.isOpaque = false
        webView.backgroundColor = .clear
        webView.scrollView.backgroundColor = .clear
        webView.navigationDelegate = coord
        webView.uiDelegate = coord
        coord.attach(webView)
        coord.loadIfNeeded(webView: webView, url: url, reloadToken: reloadToken)
        return webView
    }

    func updateUIView(_ uiView: WKWebView, context: Context) {
        context.coordinator.parent = self
        context.coordinator.loadIfNeeded(webView: uiView, url: url, reloadToken: reloadToken)
        if !isAppActive { uiView.pauseAllMediaPlayback(completionHandler: nil) }
    }

    static func dismantleUIView(_ uiView: WKWebView, coordinator: Coordinator) { coordinator.teardown(uiView) }

    @MainActor
    private final class PreviewSchemeHandlerAdapter: NSObject, WKURLSchemeHandler {
        weak var server: PreviewFileServer?
        init(server: PreviewFileServer) { self.server = server }

        func webView(_ webView: WKWebView, start urlSchemeTask: WKURLSchemeTask) {
            guard let url = urlSchemeTask.request.url else {
                urlSchemeTask.didFailWithError(NSError(domain: "AngelosPreview", code: (server?.isClosed ?? true) ? 410 : 400))
                return
            }
            let method = urlSchemeTask.request.httpMethod ?? "GET"
            let isHead = method.caseInsensitiveCompare("HEAD") == .orderedSame
            guard let server else {
                Self.deliver(.error(status: 410, body: "Gone", isHead: isHead), url: url, to: urlSchemeTask); return
            }
            server.start(taskKey: ObjectIdentifier(urlSchemeTask as AnyObject), url: url.absoluteString, method: method) {
                Self.deliver($0, url: url, to: urlSchemeTask)
            }
        }

        func webView(_ webView: WKWebView, stop urlSchemeTask: WKURLSchemeTask) {
            server?.stop(taskKey: ObjectIdentifier(urlSchemeTask as AnyObject))
        }

        private static func deliver(_ response: PreviewSchemeResponse, url: URL, to task: WKURLSchemeTask) {
            guard let http = HTTPURLResponse(url: url, statusCode: response.statusCode, httpVersion: "HTTP/1.1", headerFields: response.headers) else {
                task.didFailWithError(NSError(domain: "AngelosPreview", code: response.statusCode)); return
            }
            task.didReceive(http)
            if !response.isHead && !response.body.isEmpty { task.didReceive(response.body) }
            task.didFinish()
        }
    }

    @MainActor
    final class Coordinator: NSObject, WKNavigationDelegate, WKUIDelegate {
        var parent: PreviewWebViewRepresentable
        let fileServer: PreviewFileServer?
        private var lastReloadToken: Int?, lastRequestedUrl: String?, lastNavigatedUrl: String?

        init(parent: PreviewWebViewRepresentable, fileServer: PreviewFileServer?) {
            self.parent = parent; self.fileServer = fileServer
        }

        func attach(_ webView: WKWebView) {
            parent.controller.attach(
                owner: webView, canGoBack: webView.canGoBack, canGoForward: webView.canGoForward,
                goBack: { [weak webView] in if let w = webView, w.canGoBack { w.goBack() } },
                goForward: { [weak webView] in if let w = webView, w.canGoForward { w.goForward() } }
            )
        }

        func loadIfNeeded(webView: WKWebView, url: String, reloadToken: Int) {
            if PreviewNavigationPolicy.shouldSkipReload(
                previousReloadToken: lastReloadToken, previousRequestedUrl: lastRequestedUrl,
                currentReloadToken: reloadToken, lastNavigatedUrl: lastNavigatedUrl,
                requestedUrl: url, fileToken: parent.fileSpec?.token
            ) {
                lastReloadToken = reloadToken; lastRequestedUrl = url; return
            }
            guard let targetUrl = URL(string: url) else { return }
            lastReloadToken = reloadToken; lastRequestedUrl = url; lastNavigatedUrl = nil
            webView.load(URLRequest(url: targetUrl))
        }

        func teardown(_ webView: WKWebView) {
            if let fileServer { fileServer.close(); parent.model.unregisterPreviewServer(fileServer) }
            parent.controller.detach(owner: webView)
            webView.stopLoading(); webView.navigationDelegate = nil; webView.uiDelegate = nil
            webView.configuration.websiteDataStore.removeData(ofTypes: WKWebsiteDataStore.allWebsiteDataTypes(),
                                                              modifiedSince: .distantPast, completionHandler: {})
        }

        func webView(_ webView: WKWebView, decidePolicyFor navigationAction: WKNavigationAction) async -> WKNavigationActionPolicy {
            if navigationAction.shouldPerformDownload { parent.onDownloadBlocked(); return .cancel }
            let urlStr = navigationAction.request.url?.absoluteString ?? ""
            let isMain = navigationAction.targetFrame?.isMainFrame ?? true
            let action = PreviewNavigationPolicy.decideNavigation(
                origin: parent.origin, url: urlStr, isMainFrame: isMain,
                isNewWindow: navigationAction.targetFrame == nil,
                isUserGesture: navigationAction.navigationType == .linkActivated,
                gateways: parent.model.gateways
            )
            switch action {
            case .allow:
                if isMain { fileServer?.willStartMainFrameNavigation(url: urlStr) }
                return .allow
            case .openExternal(let url): parent.onOpenExternal(url); return .cancel
            case .block: return .cancel
            }
        }

        func webView(_ webView: WKWebView, decidePolicyFor navigationResponse: WKNavigationResponse) async -> WKNavigationResponsePolicy {
            if PreviewNavigationPolicy.shouldAllowResponse(canShowMIMEType: navigationResponse.canShowMIMEType) { return .allow }
            parent.onDownloadBlocked(); return .cancel
        }

        func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
            parent.controller.updateHistory(owner: webView, canGoBack: webView.canGoBack, canGoForward: webView.canGoForward)
            if let urlStr = webView.url?.absoluteString {
                lastNavigatedUrl = urlStr; fileServer?.syncEntryPath(url: urlStr); parent.onPageFinished(urlStr)
            }
        }

        func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
            handleLoadError(error)
        }

        func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
            handleLoadError(error)
        }

        func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
            if let fileServer { fileServer.close(); parent.model.unregisterPreviewServer(fileServer) }
            parent.controller.detach(owner: webView); parent.onProcessTerminated()
        }

        private func handleLoadError(_ error: Error) {
            let ns = error as NSError
            guard !PreviewNavigationPolicy.shouldIgnoreLoadError(domain: ns.domain, code: ns.code) else { return }
            parent.onLoadError(true, false, error.localizedDescription)
        }

        func webView(_ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
                     for navigationAction: WKNavigationAction, windowFeatures: WKWindowFeatures) -> WKWebView? {
            if navigationAction.navigationType == .linkActivated {
                let urlStr = navigationAction.request.url?.absoluteString ?? ""
                if case .openExternal(let url) = PreviewNavigationPolicy.decideNavigation(
                    origin: parent.origin, url: urlStr, isMainFrame: true, isNewWindow: false,
                    isUserGesture: true, gateways: parent.model.gateways
                ) { parent.onOpenExternal(url) }
            }
            return nil
        }
    }
}
#endif
