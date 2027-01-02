import QuartzCore
import RohditorKit

/// Measures how well the photo keeps up with the finger, for the display that is switched on by holding the
/// text above the licenses.
@Observable
final class SpeedMeter {
  /// Where the switch is kept in the user defaults.
  static let isShownKey = "showsSpeed"

  /// How long Rust took for the last render, in milliseconds.
  private(set) var render = 0.0

  /// How long it took from the last change until it was on the screen, in milliseconds.
  private(set) var untilShown = 0.0

  /// Frames that came late since the slider was touched.
  private(set) var droppedFrames = 0

  @ObservationIgnored private var frames: FrameClock?
  @ObservationIgnored private var lastFrame: CFTimeInterval?
  @ObservationIgnored private var waiting: PhotoRenderer.Picture?

  /// Measure until ``stop()``.
  func start() {
    stop()
    droppedFrames = 0
    frames = FrameClock { [weak self] in self?.frame($0) }
  }

  func stop() {
    frames?.stop()
    frames = nil
    lastFrame = nil
    waiting = nil
  }

  /// `picture` is drawn with the next frame.
  func show(_ picture: PhotoRenderer.Picture) {
    if frames != nil { waiting = picture }
  }

  private func frame(_ link: CADisplayLink) {
    if let lastFrame {
      let late = ((link.timestamp - lastFrame) / FrameClock.interval).rounded() - 1
      if late > 0 { droppedFrames += Int(late) }
    }
    lastFrame = link.timestamp
    guard let picture = waiting else { return }
    waiting = nil
    render = Double(picture.pixels.renderMicros) / 1000
    // It was handed over before this frame, which shows it.
    untilShown = picture.changedAt.duration(to: .now) / .milliseconds(1)
  }
}

/// Calls back with every frame of the screen, 60 times a second.
private final class FrameClock: NSObject {
  static let interval = 1.0 / 60

  private let onFrame: (CADisplayLink) -> Void
  private var link: CADisplayLink?

  init(onFrame: @escaping (CADisplayLink) -> Void) {
    self.onFrame = onFrame
    super.init()
    let link = CADisplayLink(target: self, selector: #selector(tick))
    link.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: 60, preferred: 60)
    link.add(to: .main, forMode: .common)
    self.link = link
  }

  /// The link keeps this alive until then.
  func stop() {
    link?.invalidate()
  }

  @objc private func tick(_ link: CADisplayLink) {
    onFrame(link)
  }
}
