// B4 developer-only owned-window experiment. Not linked, bundled or registered
// in Movie Party. The previous first-display sampler is retired. This source
// accepts only the exact native window created below and an explicit OS picker
// selection; it has no arbitrary window identifier, browser, network, audio,
// recording, frame serialization, or production room/IPC interface.
import AppKit
import AVFoundation
import CoreMedia
import CoreVideo
import ScreenCaptureKit

@available(macOS 15.2, *)
final class OwnedFrameSlot: NSObject, SCStreamOutput {
    private let lock = NSLock()
    private var expected: ObjectIdentifier?
    private var accepting = false
    private var latest: CMSampleBuffer?
    private var stopped = false

    func bind(_ stream: SCStream) {
        lock.lock(); defer { lock.unlock() }
        precondition(expected == nil)
        expected = ObjectIdentifier(stream)
        accepting = true
    }
    func retire() {
        lock.lock(); defer { lock.unlock() }
        accepting = false
        latest = nil
    }
    func take() -> (CMSampleBuffer?, Bool) {
        lock.lock(); defer { lock.unlock() }
        let result = (latest, stopped)
        latest = nil
        return result
    }
    func stream(_ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer,
                of outputType: SCStreamOutputType) {
        lock.lock(); defer { lock.unlock() }
        guard accepting, expected == ObjectIdentifier(stream), outputType == .screen else { return }
        guard sample.isValid,
              let attachment = (CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false)
                  as? [[SCStreamFrameInfo: Any]])?.first,
              let raw = attachment[.status] as? Int,
              let status = SCFrameStatus(rawValue: raw) else {
            latest = nil; stopped = true; accepting = false; return
        }
        switch status {
        case .complete:
            guard let image = sample.imageBuffer,
                  CVPixelBufferGetWidth(image) > 0, CVPixelBufferGetHeight(image) > 0 else {
                latest = nil; stopped = true; accepting = false; return
            }
            latest = sample // exactly one owned latest sample, never a queue
        case .started, .idle:
            break // no claim of newly presented frames
        default:
            latest = nil; stopped = true; accepting = false
        }
    }
}

final class OwnedPattern: NSView {
    private var counter = 0
    func advance() { counter = (counter + 1) % 60; needsDisplay = true }
    override func draw(_ dirtyRect: NSRect) {
        NSColor(calibratedWhite: 0.08, alpha: 1).setFill(); dirtyRect.fill()
        let side: CGFloat = 64
        for y in 0..<6 { for x in 0..<10 {
            let hue = CGFloat((x * 9 + y * 13 + counter) % 60) / 60
            NSColor(calibratedHue: hue, saturation: 0.65, brightness: 0.8, alpha: 1).setFill()
            NSRect(x: CGFloat(x) * side, y: CGFloat(y) * side, width: side - 2, height: side - 2).fill()
        } }
        let attrs: [NSAttributedString.Key: Any] = [.font: NSFont.boldSystemFont(ofSize: 22), .foregroundColor: NSColor.white,
                                                      .backgroundColor: NSColor.black]
        ("OWNED SYNTHETIC FIXTURE \(counter)" as NSString).draw(at: NSPoint(x: 22, y: 20), withAttributes: attrs)
    }
}

@available(macOS 15.2, *)
final class OwnedPreview: NSView {
    let display = AVSampleBufferDisplayLayer()
    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        layer?.backgroundColor = NSColor.black.cgColor
        display.videoGravity = .resizeAspect
        display.isHidden = true
        layer?.addSublayer(display)
    }
    required init?(coder: NSCoder) { fatalError("Developer experiment only") }
    override func layout() { super.layout(); display.frame = bounds }
    func blank() {
        display.isHidden = true
        display.sampleBufferRenderer.flush(removingDisplayedImage: true, completionHandler: nil)
    }
    enum Submission { case enqueued, dropped, failed }
    func show(_ sample: CMSampleBuffer) -> Submission {
        let renderer = display.sampleBufferRenderer
        if renderer.requiresFlushToResumeDecoding { return .failed }
        guard renderer.isReadyForMoreMediaData else { return .dropped } // drop the owned latest sample
        // Mark the current complete live sample for immediate local display.
        if let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: true) as? [NSMutableDictionary],
           let first = attachments.first { first[kCMSampleAttachmentKey_DisplayImmediately] = true }
        renderer.enqueue(sample)
        display.isHidden = false
        return .enqueued
    }
}

@available(macOS 15.2, *)
@MainActor
final class OwnedWindowExperiment: NSObject, NSApplicationDelegate, NSWindowDelegate, SCContentSharingPickerObserver, SCStreamDelegate {
    private enum Phase: Equatable { case idle, selecting, starting, running, stopping, finished }
    private var phase: Phase = .idle
    private let fixture = NSWindow(contentRect: NSRect(x: 100, y: 420, width: 640, height: 360),
        styleMask: [.titled, .closable, .miniaturizable], backing: .buffered, defer: false)
    private let controls = NSWindow(contentRect: NSRect(x: 790, y: 350, width: 640, height: 470),
        styleMask: [.titled, .closable, .miniaturizable], backing: .buffered, defer: false)
    private let pattern = OwnedPattern(frame: NSRect(x: 0, y: 0, width: 640, height: 360))
    private let preview = OwnedPreview(frame: NSRect(x: 0, y: 0, width: 640, height: 360))
    private let status = NSTextField(wrappingLabelWithString: "Disabled. Select the owned synthetic fixture only. No audio or recording.")
    private var startButton: NSButton!
    private let picker = SCContentSharingPicker.shared
    private var pickerAttached = false
    private var selectedID: CGWindowID?
    private let processID = ProcessInfo.processInfo.processIdentifier
    private var activeStream: SCStream?
    private var slot: OwnedFrameSlot?
    private var began = false
    private var watchStart = 0.0
    private var lastFrame = 0.0
    private var lastEnqueue = 0.0
    private var terminalMessage = "Stopped. Preview cleared."
    private var terminating = false
    private var timer: Timer?

    func applicationDidFinishLaunching(_ notification: Notification) {
        fixture.title = "Movie Party • OWNED SYNTHETIC FIXTURE"
        fixture.isReleasedWhenClosed = false; fixture.delegate = self; fixture.contentView = pattern
        controls.title = "Movie Party • local selected-window experiment"
        controls.isReleasedWhenClosed = false; controls.delegate = self
        startButton = NSButton(title: "Select OWNED FIXTURE using macOS picker", target: self, action: #selector(selectFixture))
        let stopButton = NSButton(title: "Stop / privacy clear", target: self, action: #selector(stopPressed))
        let buttons = NSStackView(views: [startButton, stopButton]); buttons.orientation = .horizontal; buttons.spacing = 12
        let stack = NSStackView(views: [preview, status, buttons]); stack.orientation = .vertical; stack.spacing = 8
        stack.edgeInsets = NSEdgeInsets(top: 10, left: 10, bottom: 10, right: 10)
        preview.translatesAutoresizingMaskIntoConstraints = false
        preview.heightAnchor.constraint(equalToConstant: 350).isActive = true
        stack.alignment = .width
        controls.contentView = stack
        fixture.orderFront(nil); controls.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        let center = NSWorkspace.shared.notificationCenter
        for name in [NSWorkspace.sessionDidResignActiveNotification, NSWorkspace.willSleepNotification, NSWorkspace.screensDidSleepNotification] {
            center.addObserver(self, selector: #selector(systemSuspended), name: name, object: nil)
        }
        NotificationCenter.default.addObserver(self, selector: #selector(applicationSuspended), name: NSApplication.didResignActiveNotification, object: nil)
        timer = Timer.scheduledTimer(timeInterval: 1.0 / 15.0, target: self, selector: #selector(tick), userInfo: nil, repeats: true)
    }

    // One selection attempt per helper lifetime prevents a delayed picker
    // callback from ever being associated with a newer source or launch.
    @objc private func selectFixture() {
        guard phase == .idle, fixture.isVisible, !fixture.isMiniaturized,
              let id = CGWindowID(exactly: fixture.windowNumber), id != 0 else { return }
        startButton.isEnabled = false
        selectedID = id
        phase = .selecting; watchStart = ProcessInfo.processInfo.systemUptime
        status.stringValue = "Select only the window labelled OWNED SYNTHETIC FIXTURE. Every other selection is refused before capture."
        var config = SCContentSharingPickerConfiguration()
        config.allowedPickerModes = [.singleWindow]
        config.excludedWindowIDs = [controls.windowNumber]
        config.allowsChangingSelectedContent = false
        picker.defaultConfiguration = config
        picker.maximumStreamCount = 1
        picker.add(self); pickerAttached = true
        picker.isActive = true
        picker.present(using: .window)
    }
    private func exactFilter(_ filter: SCContentFilter) -> Bool {
        guard phase == .selecting, let id = selectedID, fixture.windowNumber == Int(id),
              fixture.isVisible, !fixture.isMiniaturized, filter.style == .window,
              filter.includedDisplays.isEmpty, filter.includedWindows.count == 1,
              let window = filter.includedWindows.first else { return false }
        // Do not inspect the name, content, account or title of any other window.
        return window.windowID == id && window.owningApplication?.processID == processID
            && filter.includedApplications.allSatisfy { $0.processID == processID }
    }
    nonisolated func contentSharingPicker(_ picker: SCContentSharingPicker, didUpdateWith filter: SCContentFilter, for stream: SCStream?) {
        Task { @MainActor [weak self] in
            guard let self else { return }
            guard stream == nil, self.exactFilter(filter) else { self.stop("Selection changed or was not the owned fixture. Nothing else is captured."); return }
            self.phase = .starting
            self.watchStart = ProcessInfo.processInfo.systemUptime
            await self.startSelected(filter)
        }
    }
    nonisolated func contentSharingPicker(_ picker: SCContentSharingPicker, didCancelFor stream: SCStream?) {
        Task { @MainActor [weak self] in self?.stop("Selection or sharing cancelled. Preview cleared.") }
    }
    nonisolated func contentSharingPickerStartDidFailWithError(_ error: Error) {
        Task { @MainActor [weak self] in self?.stop("macOS did not start the picker; no capture.") }
    }
    nonisolated func stream(_ stream: SCStream, didStopWithError error: Error) {
        Task { @MainActor [weak self] in
            guard let self, self.activeStream === stream else { return }
            self.stop("macOS stopped or revoked the selected window. Preview cleared.")
        }
    }
    private func startSelected(_ filter: SCContentFilter) async {
        // Let the native picker dismiss, without starting a stream or stealing
        // user focus. If the helper is still inactive, refuse the selection.
        if !NSApp.isActive { try? await Task.sleep(nanoseconds: 250_000_000) }
        guard phase == .starting, let id = selectedID, fixture.windowNumber == Int(id), fixture.isVisible,
              !fixture.isMiniaturized, NSApp.isActive else { stop("Fixture unavailable or inactive."); return }
        let config = SCStreamConfiguration()
        config.width = 640; config.height = 360
        config.minimumFrameInterval = CMTime(value: 1, timescale: 15)
        config.queueDepth = 3; config.showsCursor = false; config.capturesAudio = false
        config.captureMicrophone = false; config.ignoreShadowsSingleWindow = true
        let stream = SCStream(filter: filter, configuration: config, delegate: self)
        let output = OwnedFrameSlot(); output.bind(stream)
        activeStream = stream; slot = output
        do {
            try stream.addStreamOutput(output, type: .screen, sampleHandlerQueue: DispatchQueue(label: "movie-party.owned-window-frame"))
            try await stream.startCapture()
            began = true
            guard phase == .starting, activeStream === stream, NSApp.isActive,
                  fixture.isVisible, !fixture.isMiniaturized, fixture.windowNumber == Int(id) else {
                stop("Selection or activity lost while starting. Preview cleared.")
                await finish(stream)
                return
            }
            phase = .running; watchStart = ProcessInfo.processInfo.systemUptime; lastFrame = watchStart; lastEnqueue = watchStart
            status.stringValue = "Waiting for a complete owned frame. Video-only local preview, maximum 30 seconds."
        } catch {
            stop("Selected-window capture unavailable. Preview cleared.")
            await finish(stream)
        }
    }
    @objc private func tick() {
        pattern.advance()
        let now = ProcessInfo.processInfo.systemUptime
        if phase == .selecting || phase == .starting {
            if now - watchStart > 30 { stop("Selection or capture startup expired.") }
            return
        }
        guard phase == .running else { return }
        guard let id = selectedID, fixture.windowNumber == Int(id), fixture.isVisible,
              !fixture.isMiniaturized, NSApp.isActive, now - watchStart < 30 else {
            stop("Fixture or activity changed, or 30-second limit reached. Preview cleared."); return
        }
        if let result = slot?.take() {
            if result.1 { stop("Frame state unavailable or suspended. Preview cleared."); return }
            if let sample = result.0 {
                lastFrame = now
                switch preview.show(sample) {
                case .enqueued:
                    lastEnqueue = now
                    status.stringValue = "Owned selected-window sample submitted to local renderer. No account, title, audio or synchronization claim."
                case .dropped: break
                case .failed: stop("Local rendering unavailable. Preview cleared."); return
                }
            }
        }
        if now - lastFrame > 2 || now - lastEnqueue > 2 { stop("No fresh complete frame or renderer admission. Restore fixture and relaunch explicitly.") }
    }
    @objc private func stopPressed() { stop("User stopped / privacy cleared the preview.") }
    @objc private func systemSuspended() { stop("Session inactive, locked or sleeping. Preview cleared.") }
    @objc private func applicationSuspended() {
        if phase == .running { stop("Experiment inactive. Preview cleared.") }
    }
    func windowWillClose(_ notification: Notification) { stop("Owned window closed. Preview cleared.") }
    func windowDidMiniaturize(_ notification: Notification) { stop("Window minimized. Preview cleared.") }
    private func stop(_ message: String) {
        guard phase != .finished, phase != .stopping else { return }
        terminalMessage = message; slot?.retire(); preview.blank(); startButton.isEnabled = false
        phase = .stopping; status.stringValue = message
        if let stream = activeStream {
            if began { Task { await finish(stream) } }
            // If startup is pending, its completion owns teardown. No new selection.
        } else {
            completeFinish()
        }
    }
    private func finish(_ stream: SCStream) async {
        guard activeStream === stream else { return }
        // Claim teardown once before suspension, avoiding a duplicate stop.
        activeStream = nil
        slot?.retire(); preview.blank()
        if began {
            do { try await stream.stopCapture() }
            catch { terminalMessage = "Stop not confirmed by macOS. Preview blank; quit helper to retire its process." }
        }
        if let output = slot { try? stream.removeStreamOutput(output, type: .screen) }
        slot = nil; began = false
        completeFinish()
    }
    private func completeFinish() {
        if pickerAttached { picker.isActive = false; picker.remove(self); pickerAttached = false }
        phase = .finished; preview.blank(); status.stringValue = terminalMessage
        if terminating { terminating = false; NSApp.reply(toApplicationShouldTerminate: true) }
    }
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        if phase == .starting || phase == .running || phase == .stopping {
            terminating = true; stop("Quit requested. Preview cleared.")
            // A broken OS callback must not leave a user trapped waiting to
            // quit. The explicit Quit retires this helper process, never a
            // different application. No further stream starts are possible.
            DispatchQueue.main.asyncAfter(deadline: .now() + 3) { [weak self] in
                guard let self, self.terminating else { return }
                self.terminating = false; self.slot?.retire(); self.preview.blank()
                NSApp.reply(toApplicationShouldTerminate: true)
            }
            return .terminateLater
        }
        return .terminateNow
    }
    func applicationWillTerminate(_ notification: Notification) { timer?.invalidate(); slot?.retire(); preview.blank() }
}

@main
struct OwnedWindowProbe {
    @MainActor static func main() {
        guard CommandLine.arguments.count == 2, CommandLine.arguments[1] == "--owned-window-experiment" else {
            print("Disabled. This developer experiment accepts only --owned-window-experiment; no capture started.")
            return
        }
        guard #available(macOS 15.2, *) else { print("Unavailable: macOS 15.2+ required for exact picker validation."); return }
        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        let experiment = OwnedWindowExperiment()
        app.delegate = experiment
        app.run()
        withExtendedLifetime(experiment) {}
    }
}
