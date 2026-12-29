import Observation
import RohditorPhone

/// The picture of an open photo, rendered again when its edit or its size on the screen changes.
///
/// It is rendered at the size of the screen first, at the full size of its smart preview once the user
/// zooms in, and smaller while the dial turns. One render runs at a time, and each is of the newest edit:
/// those that came and went meanwhile are left out.
@MainActor
@Observable
public final class PhotoRenderer {
  public struct Picture: Sendable {
    /// No two pictures have the same, whatever photo they are of.
    public let id: Int
    public let pixels: RenderedPhoto

    /// When the edit became as it is here.
    public let changedAt: ContinuousClock.Instant
  }

  /// Long edge of the renders while the dial turns: small enough to follow the finger.
  static let dragLongEdge = 720.0

  /// The last render, `nil` before the first.
  public private(set) var picture: Picture?

  /// The photo without its edits, while the user holds it.
  public private(set) var before: Picture?

  /// Why the photo cannot be rendered, as text to show.
  private(set) var error: String?

  /// Whether ``picture`` shows the edit as it is now.
  var isCurrent: Bool { revision == renderedRevision }

  /// The size of the whole screen. Bars that come and go change the size of the photo, but not that of
  /// its render.
  @ObservationIgnored var screen: PixelSize {
    didSet { if screen != oldValue { renderIfNeeded() } }
  }

  /// Whether the user sees the photo larger than it fits on the screen.
  @ObservationIgnored public var isZoomed = false {
    didSet { if isZoomed != oldValue { renderIfNeeded() } }
  }

  /// Counts the changes to the edit, and which of them ``picture`` shows.
  private var revision = 0
  private var renderedRevision = -1

  /// The long edge that ``picture`` was asked for.
  @ObservationIgnored private var renderedEdge = 0.0
  @ObservationIgnored private var changedAt = ContinuousClock.now

  @ObservationIgnored private var source: (any OpenPhotoProtocol)?
  @ObservationIgnored private var isDragging = false
  @ObservationIgnored private var isRendering = false
  @ObservationIgnored private var isHeld = false

  /// Shared by all renderers: a view can go on with another one, and compares only the ids.
  private static var lastID = 0

  init(screen: PixelSize) {
    self.screen = screen
  }

  /// Render `source` from now on. What is shown stays until that is done.
  func show(_ source: any OpenPhotoProtocol) {
    self.source = source
    before = nil
    error = nil
    editChanged(isDragging: false)
  }

  /// The edit is another one now, and with `isDragging` about to change again.
  func editChanged(isDragging: Bool) {
    self.isDragging = isDragging
    revision += 1
    changedAt = .now
    renderIfNeeded()
  }

  /// Show the photo without its edits until ``hideBefore()``.
  public func showBefore() {
    guard let source, picture != nil else { return }
    isHeld = true
    let edge = PixelSize(of: source).longEdge(fittedTo: screen)
    Task {
      do {
        let pixels = try await RustQueue.run { try source.renderBefore(longEdge: UInt32(edge)) }
        guard isHeld, source === self.source else { return }
        before = makePicture(pixels, changedAt: .now)
      } catch {
        Log.failure("rendering the photo without its edits", error)
      }
    }
  }

  public func hideBefore() {
    isHeld = false
    before = nil
  }

  private func renderIfNeeded() {
    guard !isRendering, error == nil, let source else { return }
    let size = PixelSize(of: source)
    let fitted = size.longEdge(fittedTo: screen)
    guard fitted > 0 else { return }
    let edge =
      if isDragging { min(Self.dragLongEdge, fitted) } else { isZoomed ? size.longEdge : fitted }
    // Another one also when the user zoomed out, to give up that many pixels.
    let isTooLarge = !isZoomed && renderedEdge > fitted
    guard !isCurrent || renderedEdge < edge || isTooLarge else { return }
    Task { await render(source, longEdge: edge) }
    isRendering = true
  }

  private func render(_ source: any OpenPhotoProtocol, longEdge: Double) async {
    let (revision, changedAt) = (revision, changedAt)
    do {
      let pixels = try await RustQueue.run { try source.render(longEdge: UInt32(longEdge)) }
      if source === self.source {
        picture = makePicture(pixels, changedAt: changedAt)
        renderedRevision = revision
        renderedEdge = longEdge
      }
    } catch {
      if source === self.source { self.error = errorText(error) }
    }
    isRendering = false
    // The user may have moved the dial, zoomed or turned the phone meanwhile.
    renderIfNeeded()
  }

  private func makePicture(
    _ pixels: RenderedPhoto,
    changedAt: ContinuousClock.Instant
  ) -> Picture {
    Self.lastID += 1
    return Picture(id: Self.lastID, pixels: pixels, changedAt: changedAt)
  }
}
