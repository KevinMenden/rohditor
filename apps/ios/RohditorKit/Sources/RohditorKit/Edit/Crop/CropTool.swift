import Foundation
import Observation
import RohditorPhone

#if canImport(CoreGraphics)
  import CoreGraphics
#endif

/// The tool that crops a photo, with a frame to drag and shapes that it can keep, and straightens, turns and
/// mirrors it.
///
/// The crop itself is in ``ViewedPhoto``. What it is here for is only the shape, and the finger on the frame.
@MainActor
@Observable
public final class CropTool {
  /// How much the frame changes at once without a finger, for VoiceOver.
  private static let step = 0.05

  private let photo: ViewedPhoto

  /// What the user chose, until the frame has another shape, such as after an undo.
  private var chosen: CropAspect

  @ObservationIgnored private var drag: CropDrag?

  /// The last crop that a choice of the shape made, and the one before. The next choice starts from that
  /// one, so that trying one after the other does not change the crop more and more.
  @ObservationIgnored private var lastChoice: (before: CropRect, after: CropRect)?

  public init(photo: ViewedPhoto) {
    self.photo = photo
    chosen = photo.crop.map { CropAspect(of: $0) } ?? .freeform
  }

  /// The shape that the frame keeps.
  public var aspect: CropAspect {
    guard let crop = photo.crop, chosen.matches(crop) else { return .freeform }
    return chosen
  }

  // MARK: - Shape

  /// Give the frame another shape. It gets larger for that where the photo has room, else smaller.
  public func choose(_ aspect: CropAspect) {
    chosen = aspect
    guard let crop = photo.crop else { return }
    let frame = crop.rect.frame(in: crop.canvas)
    // A square is neither, so it becomes what the photo is.
    let followsPhoto = aspect == .original || CropAspect.square.matches(crop)
    let isPortrait =
      followsPhoto ? crop.canvas.height > crop.canvas.width : frame.isPortrait
    shape(crop, isPortrait: isPortrait)
  }

  /// Change between landscape and portrait.
  public func turn() {
    guard aspect.canTurn, let crop = photo.crop else { return }
    shape(crop, isPortrait: !crop.rect.frame(in: crop.canvas).isPortrait)
  }

  private func shape(_ crop: CropState, isPortrait: Bool) {
    guard let ratio = chosen.ratio(isPortrait: isPortrait, canvas: crop.canvas) else { return }
    let before = lastChoice.flatMap { $0.after == crop.rect ? $0.before : nil } ?? crop.rect
    let frame = before.frame(in: crop.canvas).enlarged(toRatio: ratio)
      .moved(into: crop.canvas)
    photo.setCrop(CropRect(frame, in: crop.canvas))
    if let after = photo.crop?.rect { lastChoice = (before, after) }
  }

  /// Show all of the photo as the camera took it.
  public func reset() {
    chosen = .freeform
    lastChoice = nil
    photo.resetCrop()
  }

  // MARK: - Turns

  /// Turn the photo by so many degrees clockwise. ``endDrag()`` follows.
  public func straighten(to degrees: Double) {
    lastChoice = nil
    photo.dragStraighten(to: degrees)
  }

  public func resetStraighten() {
    straighten(to: 0)
    endDrag()
  }

  /// Turn the photo by a quarter.
  public func rotateCounterclockwise() {
    lastChoice = nil
    photo.rotateCounterclockwise()
  }

  /// Mirror the photo left to right.
  public func mirror() {
    lastChoice = nil
    photo.mirror()
  }

  // MARK: - Frame

  /// A finger went from `start` by `way`, on the uncropped photo that has `size` on the screen.
  /// ``endDrag()`` follows.
  public func drag(from start: CGPoint, by way: CGSize, in size: CGSize) {
    guard let crop = photo.crop else { return }
    if drag == nil {
      let frame = crop.rect.frame(in: size)
      drag = CropGrip(at: start, of: frame).map {
        CropDrag(grip: $0, start: frame, keepsAspect: aspect != .freeform)
      }
    }
    guard let drag else { return }
    photo.dragCrop(
      to: CropRect(drag.frame(movedBy: way), in: size),
      moveTogether: drag.movesTogether
    )
  }

  public func endDrag() {
    drag = nil
    photo.finishDrag()
  }

  /// Move the frame by a step, for each `1` to the right or down.
  public func move(right: Double = 0, down: Double = 0) {
    guard let crop = photo.crop else { return }
    let frame = crop.rect.frame(in: crop.canvas).offsetBy(
      dx: right * Self.step * crop.canvas.width,
      dy: down * Self.step * crop.canvas.height
    )
    photo.dragCrop(to: CropRect(frame, in: crop.canvas), moveTogether: false)
    photo.finishDrag()
  }

  /// Make the frame larger or smaller by a step around its middle, or away from the edge of the photo.
  public func resize(larger: Bool) {
    guard let crop = photo.crop else { return }
    let scale = larger ? 1 + 2 * Self.step : 1 / (1 + 2 * Self.step)
    let frame = crop.rect.frame(in: crop.canvas)
      .scaled(by: scale, around: CGPoint(x: 0.5, y: 0.5))
      .moved(into: crop.canvas)
    let shortest = 2 * Self.step * min(crop.canvas.width, crop.canvas.height)
    guard larger || min(frame.width, frame.height) >= shortest else { return }
    photo.setCrop(CropRect(frame, in: crop.canvas))
  }
}
