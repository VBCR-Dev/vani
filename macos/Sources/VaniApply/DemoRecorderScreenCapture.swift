#if !MAC_APP_STORE
import AppKit
import os
import ScreenCaptureKit

/// The ScreenCaptureKit backend: the window server's own picture of this app's windows.
///
/// No permission is involved. The SDK says of `SCShareableContent.currentProcess` (macOS 14.4) that it holds what is
/// "available to capture by current process without user consent via TCC", and a separately signed app without the
/// permission got every frame with no prompt and no entry (macOS 27.3, 2026-12-23). The other ways to get content do put
/// up the prompt, so none of them may be used here.
///
/// The filter names the window and what hangs on it, on one display. The window server adds child windows of those by
/// itself, and theirs, from the frame they open in; everything else, the desktop included, stays out. The source
/// rectangle follows the window. A window half off the display shows only that half.
@MainActor
final class DemoScreenCapture {
    private let canvas: DemoCanvas, fps: Int
    private let sink: Sink
    private var stream: SCStream?
    private var display: SCDisplay?
    private var shown = CGRect.null, windows = Windows()
    private var updating = false
    /// When the filter was last renewed because nothing came.
    private var renewed = 0.0

    /// Seconds without a word from the stream before its filter is renewed. A window that does not change is reported as
    /// idle at the frame rate, so this is many reports missed; less than half the recorder's patience, so that the
    /// pictures are back before it runs out.
    private static let silence = 0.2

    /// Which windows the filter was last asked to hold, and which it does hold. The window server may not list a window
    /// yet in the moment it opens: taken as held, it could stay out of the rest of the take.
    @MainActor
    struct Windows {
        private var asked: Set<CGWindowID> = [], held: Set<CGWindowID> = [], at = 0.0

        /// Whether the filter was never asked for one of `now`: it has to be made again at once.
        func isBehind(_ now: Set<CGWindowID>) -> Bool { !now.isSubset(of: asked) }

        /// Whether one of `now` was asked for and not listed: it is asked for again every `silence` seconds.
        func isMissing(_ now: Set<CGWindowID>, at time: Double) -> Bool {
            !isBehind(now) && !now.isSubset(of: held) && time - at > DemoScreenCapture.silence
        }

        mutating func ask(_ now: Set<CGWindowID>, at time: Double) { (asked, at) = (now, time) }
        mutating func hold(_ listed: Set<CGWindowID>) { held = listed }
    }

    init(writer: DemoMovieWriter, canvas: DemoCanvas, fps: Int) {
        self.canvas = canvas
        self.fps = fps
        sink = Sink(writer)
    }

    func start(window: NSWindow) async throws {
        let (filter, display, listed) = try await Self.filter(for: window)
        let content = DemoScene.content(of: window)
        let config = Self.configuration(content, on: display, canvas: canvas)
        pace(config)
        let stream = SCStream(filter: filter, configuration: config, delegate: sink)
        do {
            try stream.addStreamOutput(sink, type: .screen, sampleHandlerQueue: sink.queue)
            try await stream.startCapture()
        } catch {
            throw DemoRecorderError.captureStopped(error.localizedDescription)
        }
        self.stream = stream
        self.display = display
        shown = content
        windows.ask(listed, at: CACurrentMediaTime()) // what opened or was not listed meanwhile is asked for next
        windows.hold(listed)
    }

    /// Keeps the source rectangle on the window when it moves, is resized, or something opens beyond its edge, and the
    /// filter on what belongs to it. On macOS 26 the stream went silent for good when windows named in its filter closed
    /// (2026-12-27), so a silent one gets a filter that names only what is there now.
    func follow(_ window: NSWindow) {
        guard let stream, let display, !updating else { return }
        let content = DemoScene.content(of: window), numbers = Self.numbers(of: window)
        let now = CACurrentMediaTime(), heard = sink.heard.withLock { $0 }
        let again = windows.isMissing(numbers, at: now), more = again || windows.isBehind(numbers)
        let silent = heard > 0 && now - max(heard, renewed) > Self.silence
        guard content != shown || more || silent else { return }
        guard DemoStage.global(window.frame).intersects(display.frame) else {
            return sink.writer.fail(.captureStopped("the window moved to another display"))
        }
        updating = true
        shown = content
        if more || silent { windows.ask(numbers, at: now) }
        let config = Self.configuration(content, on: display, canvas: canvas)
        pace(config)
        let sink = sink
        Task {
            do {
                if more || silent {
                    let (filter, _, listed) = try await Self.filter(for: window)
                    try await stream.updateContentFilter(filter)
                    windows.hold(listed)
                }
                try await stream.updateConfiguration(config)
            } catch where sink.ended.value > 0 { // stopped meanwhile, which is why it failed
            } catch where silent || again { // the window may be gone from sight; the writer ends a take that stays without pictures
            } catch {
                sink.writer.fail(.captureStopped(error.localizedDescription))
            }
            if silent { renewed = CACurrentMediaTime() }
            updating = false
        }
    }

    private func pace(_ config: SCStreamConfiguration) {
        // Asked for exactly the frame rate, it often waits one display refresh too many: 5 to 10 in 100 frames went
        // missing. The writer keeps the rate constant, so a picture too many does no harm.
        config.minimumFrameInterval = CMTime(value: 2, timescale: CMTimeScale(fps * 3))
        config.queueDepth = 6 // the writer holds one buffer and the encoder a few
    }

    func stop() {
        guard let stream else { return }
        self.stream = nil
        sink.ended.add(1)
        Task { try? await stream.stopCapture() } // the pictures are already with the writer; there is no one to tell
    }

    static func picture(of window: NSWindow, canvas: DemoCanvas) async throws -> CVPixelBuffer {
        let (filter, display, _) = try await filter(for: window)
        let config = configuration(DemoScene.content(of: window), on: display, canvas: canvas)
        do {
            let sample = try await SCScreenshotManager.captureSampleBuffer(contentFilter: filter, configuration: config)
            guard let picture = sample.imageBuffer else { throw DemoRecorderError.captureStopped("no picture came") }
            return picture
        } catch let error as DemoRecorderError { throw error } catch {
            throw DemoRecorderError.captureStopped(error.localizedDescription)
        }
    }

    private static func numbers(of window: NSWindow) -> Set<CGWindowID> {
        Set(DemoScene.members(of: window).map { CGWindowID(truncatingIfNeeded: $0.windowNumber) })
    }

    private static func filter(for window: NSWindow) async throws -> (SCContentFilter, SCDisplay, Set<CGWindowID>) {
        guard #available(macOS 14.4, *) else { throw DemoRecorderError.captureStopped("it needs macOS 14.4") }
        let content: SCShareableContent
        do {
            content = try await SCShareableContent.currentProcess
        } catch {
            throw DemoRecorderError.captureStopped(error.localizedDescription)
        }
        let frame = DemoStage.global(window.frame)
        func overlap(_ d: SCDisplay) -> CGFloat {
            let r = d.frame.intersection(frame)
            return r.isNull ? 0 : r.width * r.height
        }
        let numbers = numbers(of: window), windows = content.windows.filter { numbers.contains($0.windowID) }
        guard let display = content.displays.max(by: { overlap($0) < overlap($1) }), overlap(display) > 0,
              windows.contains(where: { $0.windowID == CGWindowID(truncatingIfNeeded: window.windowNumber) })
        else { throw DemoRecorderError.captureStopped("the window is not on a display that can be captured") }
        return (SCContentFilter(display: display, including: windows), display, Set(windows.map(\.windowID)))
    }

    private static func configuration(_ content: CGRect, on display: SCDisplay, canvas: DemoCanvas) -> SCStreamConfiguration {
        let config = SCStreamConfiguration(), at = canvas.place(content), source = DemoStage.global(content)
        config.width = canvas.width
        config.height = canvas.height
        config.sourceRect = source.offsetBy(dx: -display.frame.minX, dy: -display.frame.minY)
        config.destinationRect = CGRect(x: at.x, y: at.y, width: content.width * at.scale, height: content.height * at.scale)
        config.backgroundColor = canvas.background // not retained by the configuration: the caller's canvas keeps it
        config.pixelFormat = kCVPixelFormatType_32BGRA
        config.colorSpaceName = CGColorSpace.sRGB
        config.showsCursor = false // the demo draws its own
        config.scalesToFit = true
        return config
    }

    /// Receives frames on ScreenCaptureKit's queue.
    private final class Sink: NSObject, SCStreamOutput, SCStreamDelegate, Sendable {
        let writer: DemoMovieWriter
        let queue = DispatchQueue(label: "dev.vbcr.vani.demo.screen", qos: .userInitiated)
        let ended = DemoCounter()
        /// When the stream last sent a picture or said that nothing had changed; 0 before the first.
        let heard = OSAllocatedUnfairLock(initialState: 0.0)

        init(_ writer: DemoMovieWriter) { self.writer = writer }

        func stream(_ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType) {
            guard ended.value == 0, type == .screen, let info = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
                  let raw = info.first?[.status] as? Int, let status = SCFrameStatus(rawValue: raw)
            else { return }
            switch status {
            case .complete, .started:
                guard let picture = sample.imageBuffer else { return }
                DemoSceneRenderer.tag(picture)
                heard.withLock { $0 = CACurrentMediaTime() }
                writer.offer(picture)
            case .idle:
                heard.withLock { $0 = CACurrentMediaTime() }
                writer.offerUnchanged()
            default: // blank, suspended, stopped: no picture, so the frame counts as dropped
                break
            }
        }

        func stream(_ stream: SCStream, didStopWithError error: any Error) {
            guard ended.value == 0 else { return }
            writer.fail(.captureStopped(error.localizedDescription))
        }
    }
}
#endif
