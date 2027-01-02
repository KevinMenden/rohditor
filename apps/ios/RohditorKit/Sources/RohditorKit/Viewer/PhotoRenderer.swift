import Observation
import RohditorPhone

/// The picture of an open photo, rendered again when its edit or its size on the screen changes.
///
/// It is rendered at the size of the screen first, at the full size of its smart preview once the user
/// zooms in, and smaller while a slider is dragged. To crop it, all of the photo is rendered instead. One render runs at a time, and each is of the newest edit:
/// those that came and went meanwhile are left out.
@MainActor
@Observable
public final class PhotoRenderer {
  public struct Picture: Sendable {
    /// No two pictures have the same, whatever photo they are of.
    public let id: Int
    public let pixels: RenderedPhoto

    /// Width by height, without the rounding of `pixels`.
    public let aspectRatio: Double

    /// Whether this is all of the photo, whatever its crop is.
    public let isUncropped: Bool

    /// How the photo is turned and mirrored in it, as in `CropState`.
    public let orientation: UInt8

    /// When the edit became as it is here.
    public let changedAt: ContinuousClock.Instant
  }

  /// Long edge of the renders while a slider is dragged: small enough to follow the finger.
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

  /// Whether to render all of the photo, to crop it. ``picture`` follows.
  public var showsUncropped = false {
    didSet { if showsUncropped != oldValue { editChanged(isDragging: false) } }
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
    // That has the crop of the edit.
    if isHeld { showBefore() }
  }

  /// The drag is over and left the edit as it is. What was rendered small for it is rendered again.
  func dragEnded() {
    isDragging = false
    renderIfNeeded()
  }

  /// Show the photo without its edits until ``hideBefore()``.
  public func showBefore() {
    guard let source, picture != nil else { return }
    isHeld = true
    let size = PixelSize(of: source)
    let orientation = source.cropState().orientation
    let edge = size.longEdge(fittedTo: screen)
    Task {
      do {
        let pixels = try await RustQueue.run { try source.renderBefore(longEdge: UInt32(edge)) }
        guard isHeld, source === self.source else { return }
        before = makePicture(
          pixels,
          aspectRatio: size.aspectRatio,
          orientation: orientation,
          changedAt: .now
        )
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
    let size = size(of: source)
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

  /// The largest size of a render as it is asked for now.
  private func size(of source: any OpenPhotoProtocol) -> PixelSize {
    showsUncropped ? PixelSize(ofUncropped: source) : PixelSize(of: source)
  }

  private func render(_ source: any OpenPhotoProtocol, longEdge: Double) async {
    let (revision, changedAt, isUncropped) = (revision, changedAt, showsUncropped)
    let aspectRatio = size(of: source).aspectRatio
    let orientation = source.cropState().orientation
    do {
      let pixels = try await RustQueue.run {
        isUncropped
          ? try source.renderUncropped(longEdge: UInt32(longEdge))
          : try source.render(longEdge: UInt32(longEdge))
      }
      if source === self.source {
        picture = makePicture(
          pixels,
          aspectRatio: aspectRatio,
          isUncropped: isUncropped,
          orientation: orientation,
          changedAt: changedAt
        )
        renderedRevision = revision
        renderedEdge = longEdge
      }
    } catch {
      if source === self.source { self.error = errorText(error) }
    }
    isRendering = false
    // The user may have moved a slider, zoomed or turned the phone meanwhile.
    renderIfNeeded()
  }

  private func makePicture(
    _ pixels: RenderedPhoto,
    aspectRatio: Double,
    isUncropped: Bool = false,
    orientation: UInt8,
    changedAt: ContinuousClock.Instant
  ) -> Picture {
    Self.lastID += 1
    return Picture(
      id: Self.lastID,
      pixels: pixels,
      aspectRatio: aspectRatio,
      isUncropped: isUncropped,
      orientation: orientation,
      changedAt: changedAt
    )
  }
}
