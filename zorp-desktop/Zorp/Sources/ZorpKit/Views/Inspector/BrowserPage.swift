import Observation
import SwiftUI
import WebKit

/// A web page a person typed into the pane's address bar: an ordinary
/// browser tab, so a dev server on localhost or a docs page opens beside the
/// conversation. It is WebKit, the engine Safari runs, so it ships with the
/// OS and adds nothing to the app.
///
/// It is not an artifact and gets none of `ArtifactWebView`'s walls, because
/// a person chose the address, the same as typing it into Safari. A model
/// never puts an address here: a link inside an artifact still goes to the
/// default browser. Its data store is non-persistent, so nothing it signs in
/// to outlives the app.
@MainActor
@Observable
public final class BrowserPage: NSObject, WKUIDelegate {
    public let view: WKWebView
    public private(set) var url: URL?
    public private(set) var canGoBack = false
    public private(set) var canGoForward = false
    public private(set) var isLoading = false
    @ObservationIgnored private var observations: [NSKeyValueObservation] = []

    public override init() {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        view = WKWebView(frame: .zero, configuration: config)
        view.isInspectable = true
        view.allowsBackForwardNavigationGestures = true
        super.init()
        view.uiDelegate = self
        observations = [
            view.observe(\.url) { [weak self] v, _ in MainActor.assumeIsolated { self?.url = v.url } },
            view.observe(\.canGoBack) { [weak self] v, _ in MainActor.assumeIsolated { self?.canGoBack = v.canGoBack } },
            view.observe(\.canGoForward) { [weak self] v, _ in MainActor.assumeIsolated { self?.canGoForward = v.canGoForward } },
            view.observe(\.isLoading) { [weak self] v, _ in MainActor.assumeIsolated { self?.isLoading = v.isLoading } },
        ]
    }

    /// Loads what was typed, when it reads as a web address. Returns false
    /// for anything else, so the bar can say so instead of guessing.
    @discardableResult
    public func load(_ typed: String) -> Bool {
        guard let url = Self.address(typed) else { return false }
        view.load(URLRequest(url: url))
        return true
    }

    /// `http` and `https` only: no `file:`, no `javascript:`. A bare host
    /// gets `https://`, and a loopback one `http://`, since that is what a
    /// dev server speaks.
    nonisolated static func address(_ typed: String) -> URL? {
        let text = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty, !text.contains(" ") else { return nil }
        if let url = URL(string: text), let scheme = url.scheme?.lowercased() {
            if ["http", "https"].contains(scheme), url.host != nil { return url }
            // `localhost:3000` parses with `localhost` as its scheme.
            if url.host != nil || !text.lowercased().hasPrefix(scheme + ":") || text.contains("://") { return nil }
        }
        let host = text.split(whereSeparator: { ":/?#".contains($0) }).first.map(String.init)?.lowercased() ?? ""
        let local = host == "localhost" || host.hasPrefix("127.") || host == "0.0.0.0"
        guard local || host.contains(".") else { return nil }
        return URL(string: (local ? "http://" : "https://") + text)
    }

    /// `window.open` and `target=_blank` stay in this tab.
    public func webView(
        _ webView: WKWebView,
        createWebViewWith configuration: WKWebViewConfiguration,
        for action: WKNavigationAction,
        windowFeatures: WKWindowFeatures
    ) -> WKWebView? {
        webView.load(action.request)
        return nil
    }
}

struct BrowserPageView: NSViewRepresentable {
    let page: BrowserPage
    func makeNSView(context: Context) -> WKWebView { page.view }
    func updateNSView(_ view: WKWebView, context: Context) {}
}
