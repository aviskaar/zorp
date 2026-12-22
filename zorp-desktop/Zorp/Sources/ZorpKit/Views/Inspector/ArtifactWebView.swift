import AppKit
import SwiftUI
import WebKit

/// An HTML artifact, run as a page: scripts on, so a canvas animation or a
/// chart a run wrote actually draws. What keeps it contained is the wall
/// around the page, not a scripting switch:
///
/// - It loads with no base URL, so it lives in an opaque origin and can't
///   reach the server's origin, the app or any other file.
/// - Its data store is non-persistent and there are no script message
///   handlers, so nothing it does outlives the view or reaches Swift.
/// - A content rule list refuses every request to loopback (the local zorp
///   server included). Unless `allowsNetwork` is set, it refuses every other
///   http(s)/ws(s) request too, so by default nothing the page holds leaves
///   the machine.
/// - Links and `window.open` go to the default browser, never into this view.
///
/// The `zorp-web` pane keeps its bare `sandbox` CSP (ADR 0118). This is the
/// Mac app's own policy for the bytes it already fetched (ADR 0161).
public struct ArtifactWebView: NSViewRepresentable {
    public let html: String
    public let allowsNetwork: Bool
    /// Bumped by the Reload button to restart the page with the same bytes.
    public let reloadToken: Int

    public init(html: String, allowsNetwork: Bool = false, reloadToken: Int = 0) {
        self.html = html
        self.allowsNetwork = allowsNetwork
        self.reloadToken = reloadToken
    }

    public func makeCoordinator() -> Coordinator { Coordinator() }

    public func makeNSView(context: Context) -> WKWebView {
        Self.makeWebView(context.coordinator)
    }

    /// The view and its configuration, apart from SwiftUI so a test drives
    /// the same web view the pane shows.
    @MainActor static func makeWebView(_ coordinator: Coordinator) -> WKWebView {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.defaultWebpagePreferences.allowsContentJavaScript = true
        config.preferences.javaScriptCanOpenWindowsAutomatically = false
        let view = WKWebView(frame: .zero, configuration: config)
        view.navigationDelegate = coordinator
        view.uiDelegate = coordinator
        view.isInspectable = true
        return view
    }

    public func updateNSView(_ view: WKWebView, context: Context) {
        context.coordinator.show(Load(html: html, allowsNetwork: allowsNetwork, token: reloadToken), in: view)
    }

    struct Load: Equatable {
        let html: String
        let allowsNetwork: Bool
        let token: Int
    }

    @MainActor
    public final class Coordinator: NSObject, WKNavigationDelegate, WKUIDelegate {
        private var shown: Load?

        /// Loads only when something changed. SwiftUI calls `updateNSView` on
        /// every state change around it; reloading each time would restart a
        /// running animation every time the sidebar refreshed.
        func show(_ load: Load, in view: WKWebView) {
            guard load != shown else { return }
            shown = load
            Task {
                guard let rules = await ArtifactWebView.rules(allowingNetwork: load.allowsNetwork) else {
                    // No wall, no page: refusing to load is the safe failure.
                    view.loadHTMLString("<p style='font:13px -apple-system;color:gray;padding:12px'>The preview's network rules failed to compile, so the page was not loaded.</p>", baseURL: nil)
                    return
                }
                // A newer load may have landed while the rules compiled.
                guard shown == load else { return }
                let controller = view.configuration.userContentController
                controller.removeAllContentRuleLists()
                controller.add(rules)
                view.loadHTMLString(load.html, baseURL: nil)
            }
        }

        public func webView(
            _ webView: WKWebView,
            decidePolicyFor action: WKNavigationAction,
            decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void
        ) {
            // A subframe is a load like an image and the rule list already
            // decides it; only the page itself being replaced is stopped here.
            guard action.targetFrame?.isMainFrame ?? true,
                  let url = action.request.url, ArtifactWebView.leavesThePage(url) else {
                decisionHandler(.allow)
                return
            }
            if action.navigationType == .linkActivated { ArtifactWebView.openOutside(url) }
            decisionHandler(.cancel)
        }

        public func webView(
            _ webView: WKWebView,
            createWebViewWith configuration: WKWebViewConfiguration,
            for action: WKNavigationAction,
            windowFeatures: WKWindowFeatures
        ) -> WKWebView? {
            if let url = action.request.url, ArtifactWebView.leavesThePage(url) {
                ArtifactWebView.openOutside(url)
            }
            return nil
        }
    }

    /// A navigation that would replace the artifact with something else. The
    /// artifact itself is `about:blank`, and an in-page `#anchor` stays.
    nonisolated static func leavesThePage(_ url: URL) -> Bool {
        guard let scheme = url.scheme?.lowercased() else { return false }
        return !["about", "data", "blob"].contains(scheme)
    }

    /// Only a web address goes to the default browser. Anything else would
    /// go to LaunchServices, and a `file:` link to a `.command` or an `.app`
    /// the model also wrote would run it on one click, past every approval.
    nonisolated static func opensOutside(_ url: URL) -> Bool {
        ["http", "https"].contains(url.scheme?.lowercased() ?? "")
    }

    static func openOutside(_ url: URL) {
        if opensOutside(url) { NSWorkspace.shared.open(url) }
    }

    /// The WebKit content-blocker JSON. Loopback is always refused; the rest
    /// of the network only when `allowingNetwork` is false. One rule per
    /// scheme and host, because WebKit's url-filter has no `|`: a pattern
    /// with one fails to compile, and then no page loads at all.
    ///
    /// The loopback rule matches the address as written, after WebKit's own
    /// URL parsing (which turns `127.1` or `2130706433` into `127.0.0.1`). It
    /// cannot see DNS, so a public name that resolves to 127.0.0.1 is not
    /// caught. With the network off that request is refused anyway; with it
    /// on, the person chose to let the page out.
    nonisolated static func ruleJSON(allowingNetwork: Bool) -> String {
        let schemes = ["https?", "wss?"]
        let loopback = [
            #"localhost\.?"#, #"[^/:]*\.localhost\.?"#, #"127\.[0-9.]+"#, #"0\.0\.0\.0"#,
            #"\[::1\]"#, #"\[::\]"#, #"\[::ffff:7f[0-9a-f:]*\]"#, #"\[::ffff:127\.[0-9.]+\]"#,
            #"\[0:0:0:0:0:0:0:1\]"#,
        ]
        var filters = schemes.flatMap { scheme in loopback.map { "^\(scheme)://\($0)[:/?#]" } }
        if !allowingNetwork { filters += schemes.map { "^\($0)://" } }
        let rules = filters.map { filter -> [String: Any] in
            ["trigger": ["url-filter": filter], "action": ["type": "block"]]
        }
        let data = try! JSONSerialization.data(withJSONObject: rules)
        return String(decoding: data, as: UTF8.self)
    }

    @MainActor private static var compiled: [Bool: WKContentRuleList] = [:]

    @MainActor static func rules(allowingNetwork: Bool) async -> WKContentRuleList? {
        if let list = compiled[allowingNetwork] { return list }
        let id = allowingNetwork ? "zorp.artifact.loopback" : "zorp.artifact.offline"
        let list = try? await WKContentRuleListStore.default()
            .compileContentRuleList(forIdentifier: id, encodedContentRuleList: ruleJSON(allowingNetwork: allowingNetwork))
        if let list { compiled[allowingNetwork] = list }
        return list
    }
}
