import Foundation
import Network
import Testing
import WebKit
@testable import ZorpKit

@Test func onlyANavigationAwayFromTheArtifactLeavesThePage() {
    for url in ["https://example.com", "http://127.0.0.1:7777/api/sessions", "file:///etc/passwd", "mailto:a@b.c"] {
        #expect(ArtifactWebView.leavesThePage(URL(string: url)!), "\(url)")
    }
    for url in ["about:blank", "about:blank#section", "data:text/html,hi", "blob:null/1"] {
        #expect(!ArtifactWebView.leavesThePage(URL(string: url)!), "\(url)")
    }
}

@Test func onlyAWebAddressIsHandedToTheDefaultBrowser() {
    for url in ["https://zorp.dev", "http://example.com/a"] {
        #expect(ArtifactWebView.opensOutside(URL(string: url)!), "\(url)")
    }
    for url in ["file:///tmp/run.command", "file:///Applications/Calculator.app", "x-apple.systempreferences:", "mailto:a@b.c", "zorp://x"] {
        #expect(!ArtifactWebView.opensOutside(URL(string: url)!), "\(url)")
    }
}

@Test func theRulesAlwaysBlockLoopbackAndBlockTheRestUnlessAllowed() throws {
    func filters(_ allowing: Bool) throws -> [String] {
        let data = Data(ArtifactWebView.ruleJSON(allowingNetwork: allowing).utf8)
        let rules = try #require(try JSONSerialization.jsonObject(with: data) as? [[String: [String: String]]])
        #expect(rules.allSatisfy { $0["action"]?["type"] == "block" })
        return rules.compactMap { $0["trigger"]?["url-filter"] }
    }
    let loopback = try filters(true).map { try NSRegularExpression(pattern: $0, options: .caseInsensitive) }
    func hits(_ s: String) -> Bool {
        loopback.contains { $0.firstMatch(in: s, range: NSRange(s.startIndex..., in: s)) != nil }
    }
    #expect(try filters(true).allSatisfy { !$0.contains("|") }, "WebKit's url-filter has no alternation")
    #expect(try filters(false).count == (try filters(true).count) + 2)
    for url in ["http://127.0.0.1:7777/api/sessions", "http://localhost/", "ws://[::1]:9/", "https://0.0.0.0/", "http://LOCALHOST:7777/",
                "http://localhost.:7777/", "http://x.localhost/", "http://[::ffff:7f00:1]/", "http://[::ffff:127.0.0.1]/"] {
        #expect(hits(url), "\(url)")
    }
    for url in ["https://cdn.jsdelivr.net/npm/three", "https://localhost.example.com/"] {
        #expect(!hits(url), "\(url)")
    }
}

/// Counts TCP connections on a loopback port. A request that was blocked and
/// a request that failed look the same from inside the page, so the test
/// counts what reached the socket instead.
final class Canary: @unchecked Sendable {
    private let listener: NWListener
    private let lock = NSLock()
    private var count = 0
    var connections: Int { lock.withLock { count } }
    var port: UInt16 { listener.port?.rawValue ?? 0 }

    init() async throws {
        let params = NWParameters.tcp
        params.requiredLocalEndpoint = NWEndpoint.hostPort(host: "127.0.0.1", port: .any)
        listener = try NWListener(using: params)
        listener.newConnectionHandler = { [weak self] conn in
            self?.lock.withLock { self?.count += 1 }
            conn.cancel()
        }
        listener.start(queue: .global())
        for _ in 0..<50 where listener.port == nil || listener.port?.rawValue == 0 {
            try await Task.sleep(for: .milliseconds(20))
        }
    }

    deinit { listener.cancel() }
}

@MainActor
@Suite struct ArtifactPageTests {
    /// A page that runs a script and then tries every way it has to reach the
    /// canary: fetch, an image, a script tag and a WebSocket.
    static func page(port: UInt16) -> String {
        """
        <!DOCTYPE html><html><body><canvas id=c></canvas><script>
        window.ran = !!document.getElementById('c').getContext('2d');
        fetch('http://127.0.0.1:\(port)/f').catch(() => {});
        new Image().src = 'http://127.0.0.1:\(port)/i';
        const s = document.createElement('script'); s.src = 'http://localhost:\(port)/s'; document.body.appendChild(s);
        try { new WebSocket('ws://127.0.0.1:\(port)/w'); } catch (e) {}
        for (const h of ['localhost.', 'x.localhost', '[::ffff:127.0.0.1]', '127.1', '2130706433', '0x7f.1'])
          fetch('http://' + h + ':\(port)/v').catch(() => {});
        </script></body></html>
        """
    }

    func run(_ view: WKWebView) async throws -> Bool {
        var ran = false
        for _ in 0..<100 {
            try await Task.sleep(for: .milliseconds(50))
            if let value = try? await view.evaluateJavaScript("window.ran === true") as? Bool, value {
                ran = true
                break
            }
        }
        // Give any request the page fired time to land on the socket.
        try await Task.sleep(for: .milliseconds(800))
        return ran
    }

    @Test func scriptsRunButTheLocalServerIsUnreachable() async throws {
        for allowing in [false, true] {
            let canary = try await Canary()
            let coordinator = ArtifactWebView.Coordinator()
            let view = ArtifactWebView.makeWebView(coordinator)
            coordinator.show(.init(html: Self.page(port: canary.port), allowsNetwork: allowing, token: 0), in: view)
            #expect(try await run(view), "the page's script did not run")
            #expect(canary.connections == 0, "allowsNetwork \(allowing): \(canary.connections) connections reached loopback")
        }
    }

    /// The control: the same page in a web view without the rules does reach
    /// the canary, so a zero above means blocked and not a broken test.
    @Test func withoutTheRulesThePageDoesReachLoopback() async throws {
        let canary = try await Canary()
        let view = WKWebView(frame: .zero, configuration: WKWebViewConfiguration())
        view.loadHTMLString(Self.page(port: canary.port), baseURL: nil)
        #expect(try await run(view))
        #expect(canary.connections > 0)
    }
}

@Test func theAddressBarOpensWebAddressesAndNothingElse() {
    let opens: [String: String] = [
        "example.com": "https://example.com",
        "docs.rs/serde": "https://docs.rs/serde",
        "localhost:3000": "http://localhost:3000",
        "127.0.0.1:8080/app": "http://127.0.0.1:8080/app",
        "https://zorp.dev": "https://zorp.dev",
        "  http://localhost:5173/  ": "http://localhost:5173/",
    ]
    for (typed, want) in opens {
        #expect(BrowserPage.address(typed)?.absoluteString == want, "\(typed)")
    }
    for typed in ["", "hello world", "notes", "file:///etc/passwd", "javascript:alert(1)", "mailto:a@b.com", "ftp://x.com", "data:text/html,hi"] {
        #expect(BrowserPage.address(typed) == nil, "\(typed)")
    }
}
