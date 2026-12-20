import AppKit
import WebKit

// Standalone, owned-media feasibility fixture. Does not import Movie Party,
// start its app, or navigate to a third-party document.
enum Check: Error { case timedOut(String), invalid(String) }

@MainActor
final class OwnedNavigation: NSObject, WKNavigationDelegate, WKUIDelegate {
    var committed = 0
    var finished = 0
    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        let owned = action.targetFrame?.isMainFrame == true && action.request.url?.absoluteString == "about:blank"
        decisionHandler(owned ? .allow : .cancel)
    }
    func webView(_ webView: WKWebView, didCommit navigation: WKNavigation!) { committed += 1 }
    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) { finished += 1 }
    func webView(_ webView: WKWebView, createWebViewWith config: WKWebViewConfiguration,
                 for action: WKNavigationAction, windowFeatures: WKWindowFeatures) -> WKWebView? { nil }
}

@MainActor
@main
struct WebCinemaProof {
    static let world = WKContentWorld.world(name: "movie-party-owned-fixture")
    static func javascript(_ view: WKWebView, _ body: String, _ arguments: [String: Any] = [:]) async throws -> Any? {
        try await view.callAsyncJavaScript(body, arguments: arguments, in: nil, contentWorld: world)
    }

    static func check(_ yes: Bool, _ label: String) throws {
        guard yes else { throw Check.invalid(label) }
    }

    static func eventually(_ name: String, _ ready: () async throws -> Bool) async throws {
        let deadline = DispatchTime.now().uptimeNanoseconds + 4_000_000_000
        while DispatchTime.now().uptimeNanoseconds < deadline {
            if try await ready() { return }
            try await Task.sleep(nanoseconds: 25_000_000)
        }
        throw Check.timedOut(name)
    }

    static func rules(at directory: URL) async throws -> WKContentRuleList {
        try await withCheckedThrowingContinuation { complete in
            WKContentRuleListStore(url: directory).compileContentRuleList(
                forIdentifier: "movie-party-p2-offline-fixture",
                encodedContentRuleList: #"[{"trigger":{"url-filter":"^https?://"},"action":{"type":"block"}}]"#
            ) { list, error in
                if let list { complete.resume(returning: list) }
                else { complete.resume(throwing: error ?? Check.invalid("compile offline content policy")) }
            }
        }
    }

    static func snapshot(_ view: WKWebView) async throws -> NSImage {
        try await withCheckedThrowingContinuation { complete in
            view.takeSnapshot(with: nil) { image, error in
                if let image { complete.resume(returning: image) }
                else { complete.resume(throwing: error ?? Check.invalid("fixture snapshot")) }
            }
        }
    }

    static func ownedDocument(_ encoded: String, marker: String) -> String {
        """
        <!doctype html><meta charset="utf-8">
        <meta http-equiv="Content-Security-Policy" content="default-src 'none'; media-src data:; style-src 'unsafe-inline'">
        <style>body{margin:0;background:#101528}video{width:100%;max-height:76vh}.other{display:none}</style>
        <main data-fixture="\(marker)">
          <video id="feature" playsinline muted controls preload="auto" src="data:video/mp4;base64,\(encoded)"></video>
          <video class="other" id="extra" playsinline muted preload="none"></video>
          <input id="sibling" aria-label="Fixture text entry">
        </main>
        """
    }

    static func observe(_ view: WKWebView, _ id: String) async throws -> [String: Any] {
        // Only constants selected by the fixture drive this bridge. No
        // arbitrary JS, host object, IPC, data extraction or messaging.
        let result = try await javascript(view, """
            const media = document.getElementById(id);
            if (!media) return {};
            return { document: document.querySelector('main').dataset.fixture,
                position: media.currentTime, paused: media.paused, duration: media.duration || 0,
                width: media.videoWidth, height: media.videoHeight, ready: media.readyState,
                frames: media.getVideoPlaybackQuality?.().totalVideoFrames ?? media.webkitDecodedFrameCount ?? -1 };
            """, ["id": id])
        return result as? [String: Any] ?? [:]
    }

    static func run(_ clip: Data, rulesDirectory: URL) async throws {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.userContentController = WKUserContentController()
        config.userContentController.add(try await rules(at: rulesDirectory))
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        let visible = NSScreen.main?.visibleFrame ?? CGRect(x: 0, y: 0, width: 800, height: 550)
        let window = NSWindow(contentRect: CGRect(x: visible.maxX - 640, y: visible.minY + 8, width: 640, height: 400),
                              styleMask: [.borderless], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.ignoresMouseEvents = true
        let root = NSView(frame: CGRect(x: 0, y: 0, width: 640, height: 400))
        window.contentView = root
        let controls = NSTextField(labelWithString: "Fixture: independent controls")
        controls.frame = CGRect(x: 0, y: 0, width: 170, height: 32)
        let view = WKWebView(frame: CGRect(x: 0, y: 42, width: 640, height: 358), configuration: config)
        let navigation = OwnedNavigation()
        view.navigationDelegate = navigation
        view.uiDelegate = navigation
        root.addSubview(view)
        root.addSubview(controls)
        window.orderBack(nil) // Never take key focus or open a user application.
        defer {
            view.stopLoading()
            view.navigationDelegate = nil
            view.uiDelegate = nil
            config.userContentController.removeAllContentRuleLists()
            view.removeFromSuperview()
            window.orderOut(nil)
            window.close()
        }
        try check(!config.websiteDataStore.isPersistent, "ephemeral store")
        try check(!view.frame.intersects(controls.frame), "separate sibling controls")
        let data = clip.base64EncodedString()
        let start = DispatchTime.now().uptimeNanoseconds
        view.loadHTMLString(ownedDocument(data, marker: "first"), baseURL: nil)
        try await eventually("finite real video") {
            let info = try await observe(view, "feature")
            return (info["height"] as? Int == 240) && (info["duration"] as? Double ?? 0) > 2.5
                && (info["ready"] as? Int ?? 0) >= 2
        }
        let preroll = (DispatchTime.now().uptimeNanoseconds - start) / 1_000_000
        let count = try await javascript(view, "return document.querySelectorAll('video').length;") as? Int
        try check(count == 2, "two candidates present, fixture explicitly selects feature")
        let generation = navigation.committed
        _ = try await javascript(view, "const media = document.getElementById('feature'); media.muted = true; await media.play(); return media.paused;")
        try await eventually("real clock advancing") {
            let info = try await observe(view, "feature")
            return (info["position"] as? Double ?? 0) > 0.2
        }
        let pixels = try await javascript(view, """
            const media = document.getElementById('feature');
            const canvas = document.createElement('canvas'); canvas.width = 32; canvas.height = 24;
            const draw = canvas.getContext('2d'); draw.drawImage(media, 0, 0, 32, 24);
            const bytes = draw.getImageData(0, 0, 32, 24).data;
            return new Set(bytes).size;
            """) as? Int
        try check((pixels ?? 0) > 16, "real decoded fixture pixels")

        _ = try await javascript(view, "document.getElementById('feature').pause(); return null;")
        let paused = try await observe(view, "feature")
        try check(paused["paused"] as? Bool == true, "observed pause")
        _ = try await javascript(view, """
            const media = document.getElementById('feature');
            await new Promise(resolve => { media.addEventListener('seeked', resolve, {once:true}); media.currentTime = time; });
            return media.currentTime;
            """, ["time": 1.2])
        let seek = try await observe(view, "feature")
        try check(abs((seek["position"] as? Double ?? 0) - 1.2) < 0.12, "observed seek")
        window.setContentSize(CGSize(width: 820, height: 540))
        view.frame = CGRect(x: 0, y: 42, width: 820, height: 498)
        try check(!view.frame.intersects(controls.frame), "separate controls after resize")
        let bitmap = try await snapshot(view)
        try check(bitmap.size.width == 820 && bitmap.size.height == 498, "native rendering surface resized")
        // A real document replacement gets a new generation. Never use the
        // first document's observations to answer the replacement.
        view.loadHTMLString(ownedDocument(data, marker: "second"), baseURL: nil)
        try await eventually("new document") {
            let info = try await observe(view, "feature")
            return navigation.committed > generation && info["document"] as? String == "second"
        }
        _ = try await javascript(view, """
            const current = document.getElementById('feature'), replacement = current.cloneNode(true);
            replacement.id = 'replacement';
            current.replaceWith(replacement);
            return null;
            """)
        let stale = try await observe(view, "feature")
        let replacement = try await observe(view, "replacement")
        try check(stale.isEmpty && replacement["document"] as? String == "second", "no acknowledgement for a retired element")
        view.stopLoading()
        view.removeFromSuperview()
        try check(view.superview == nil, "owned native child detaches")
        print("PASS Apple WKWebView owned fixture: real 320×240 frames/play/pause/seek, sample contains \(pixels ?? 0) byte values; preroll \(preroll) ms; candidates \(count ?? 0); bounds 640×358 → 820×498; separate sibling; native snapshot; replacement/teardown; no external navigation")
    }

    static func main() async {
        do {
            guard CommandLine.arguments.count == 3 else { throw Check.invalid("supply the committed owned MP4") }
            let asset = try Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[1]))
            try check(asset.count < 200_000, "fixture asset bound")
            try await run(asset, rulesDirectory: URL(fileURLWithPath: CommandLine.arguments[2], isDirectory: true))
        } catch {
            FileHandle.standardError.write(Data("P2 fixture failed: \(error)\n".utf8))
            exit(1)
        }
    }
}
