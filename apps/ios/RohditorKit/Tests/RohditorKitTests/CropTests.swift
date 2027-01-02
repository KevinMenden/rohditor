import Foundation
import RohditorPhone
import Testing

#if canImport(CoreGraphics)
  import CoreGraphics
#endif

@testable import RohditorKit

private func expectClose(
  _ frame: CGRect,
  _ other: CGRect,
  _ tolerance: Double = 1e-6,
  sourceLocation: SourceLocation = #_sourceLocation
) {
  let isClose = zip(
    [frame.minX, frame.minY, frame.maxX, frame.maxY],
    [other.minX, other.minY, other.maxX, other.maxY]
  )
  .allSatisfy { abs($0 - $1) < tolerance }
  #expect(isClose, "\(frame) is not \(other)", sourceLocation: sourceLocation)
}

struct CropDragTests {
  private let frame = CGRect(x: 100, y: 50, width: 300, height: 200)

  private func dragged(
    _ horizontal: CropGrip.Side?,
    _ vertical: CropGrip.Side?,
    by way: CGSize,
    keepsAspect: Bool = false
  ) -> CGRect {
    let grip = CropGrip(horizontal: horizontal, vertical: vertical)
    return CropDrag(grip: grip, start: frame, keepsAspect: keepsAspect).frame(movedBy: way)
  }

  @Test(
    arguments: [
      (100, 50, .low, .low), (410, 260, .high, .high), (120, 150, .low, nil),
      (250, 230, nil, .high), (250, 150, nil, nil), (80, 245, .low, .high),
    ] as [(Double, Double, CropGrip.Side?, CropGrip.Side?)]
  )
  func aFingerHoldsWhatIsNextToIt(
    x: Double,
    y: Double,
    horizontal: CropGrip.Side?,
    vertical: CropGrip.Side?
  ) {
    let grip = CropGrip(at: CGPoint(x: x, y: y), of: frame)
    #expect(grip == CropGrip(horizontal: horizontal, vertical: vertical))
  }

  @Test func aFingerFarFromTheFrameHoldsNothing() {
    #expect(CropGrip(at: CGPoint(x: 60, y: 150), of: frame) == nil)
    #expect(CropGrip(at: CGPoint(x: 250, y: 290), of: frame) == nil)
  }

  @Test func aSmallFrameCanStillBeMoved() {
    let small = CGRect(x: 0, y: 0, width: 30, height: 30)
    #expect(CropGrip(at: CGPoint(x: 15, y: 15), of: small)?.isInside == true)
    #expect(CropGrip(at: CGPoint(x: 5, y: 15), of: small)?.horizontal == .low)
  }

  @Test func onlyTheHeldEdgesMove() {
    let way = CGSize(width: 30, height: -20)
    expectClose(dragged(nil, nil, by: way), CGRect(x: 130, y: 30, width: 300, height: 200))
    expectClose(dragged(.low, nil, by: way), CGRect(x: 130, y: 50, width: 270, height: 200))
    expectClose(dragged(.high, .low, by: way), CGRect(x: 100, y: 30, width: 330, height: 220))
  }

  @Test func theFrameNeverGetsTooSmallToHold() {
    let way = CGSize(width: 900, height: 900)
    expectClose(dragged(.low, .low, by: way), CGRect(x: 352, y: 202, width: 48, height: 48))
    expectClose(
      dragged(.low, .low, by: way, keepsAspect: true),
      CGRect(x: 328, y: 202, width: 72, height: 48)
    )
    // One that is smaller already stays as it is.
    let small = CGRect(x: 0, y: 0, width: 30, height: 20)
    let grip = CropGrip(horizontal: .high, vertical: .high)
    for keepsAspect in [false, true] {
      let drag = CropDrag(grip: grip, start: small, keepsAspect: keepsAspect)
      expectClose(drag.frame(movedBy: CGSize(width: -9, height: -9)), small)
    }
  }

  @Test func aKeptAspectLeavesTheOppositeSideInItsPlace() {
    // Along the diagonal, the corner stays under the finger.
    let way = CGSize(width: 30, height: 20)
    expectClose(
      dragged(.high, .high, by: way, keepsAspect: true),
      CGRect(x: 100, y: 50, width: 330, height: 220)
    )
    expectClose(
      dragged(.low, .low, by: way, keepsAspect: true),
      CGRect(x: 130, y: 70, width: 270, height: 180)
    )
    // An edge takes the two beside it along, evenly.
    expectClose(
      dragged(.low, nil, by: CGSize(width: -30, height: 99), keepsAspect: true),
      CGRect(x: 70, y: 40, width: 330, height: 220)
    )
  }
}

struct CropAspectTests {
  private func state(_ rect: CropRect, width: UInt32 = 6000, height: UInt32 = 4000) -> CropState {
    CropState(
      rect: rect,
      canvasWidth: width,
      canvasHeight: height,
      straightenDegrees: 0,
      orientation: 1,
      isCropped: rect != .whole,
      isChanged: rect != .whole
    )
  }

  @Test func theShapeOfACropIsRecognized() {
    #expect(CropAspect(of: state(.whole)) == .freeform)
    let landscape = CropRect(left: 0, top: 0, right: 0.5, bottom: 0.5)
    #expect(CropAspect(of: state(landscape)) == .original)
    #expect(CropAspect(of: state(landscape, width: 6048, height: 4024)) == .original)
    let square = CropRect(left: 0.1, top: 0, right: 0.5, bottom: 0.6)
    #expect(CropAspect(of: state(square)) == .square)
    // 1800 by 3200 pixels.
    let portrait = CropRect(left: 0.1, top: 0.1, right: 0.4, bottom: 0.9)
    #expect(CropAspect(of: state(portrait)) == .sixteenToNine)
    let other = CropRect(left: 0.1, top: 0.1, right: 0.4, bottom: 0.8)
    #expect(CropAspect(of: state(other)) == .freeform)
  }

  @Test func theSizeIsThatOfThePixels() {
    let crop = state(CropRect(left: 0.1, top: 0, right: 0.60001, bottom: 0.33333))
    #expect(crop.sizeText == "3000 × 1333")
  }
}

/// With a real photo, so that Rust keeps the crop inside.
@MainActor
struct CropToolTests {
  private let scratch: ScratchFolder
  private let writer = SidecarWriter()

  init() throws {
    scratch = try ScratchFolder()
    try scratch.addPhoto("a.NEF.rohsmart")
  }

  private func open() async -> ViewedPhoto {
    let viewed = ViewedPhoto(
      readPhoto(rawFile: scratch.path + "/a.NEF", copy: nil),
      screen: PixelSize(width: 200, height: 200),
      writer: writer,
      files: .onDisk
    )
    await viewed.load()
    return viewed
  }

  /// Width by height in pixels.
  private func ratio(_ photo: ViewedPhoto) throws -> Double {
    let crop = try #require(photo.crop)
    let frame = crop.rect.frame(in: crop.canvas)
    return frame.width / frame.height
  }

  private func isClose(_ one: Double, _ other: Double) -> Bool { abs(one - other) < 1e-6 }

  @Test func oneShapeAfterTheOtherIsAsLargeAsTheFirst() async throws {
    let photo = await open()
    let tool = CropTool(photo: photo)
    #expect(tool.aspect == .freeform)
    let canvas = try #require(photo.crop?.canvas)
    let original = canvas.width / canvas.height
    tool.choose(.square)
    #expect(tool.aspect == .square)
    #expect(isClose(try ratio(photo), 1))
    tool.choose(.sixteenToNine)
    let wide = try #require(photo.crop?.rect)
    #expect(isClose(max(wide.right - wide.left, wide.bottom - wide.top), 1))
    tool.choose(.original)
    #expect(photo.crop?.isChanged == false)
    #expect(isClose(try ratio(photo), original))
    tool.turn()
    #expect(isClose(try ratio(photo), 1 / original))
    #expect(tool.aspect == .original)
    tool.turn()
    #expect(isClose(try ratio(photo), original))
  }

  @Test func aFrameInTheCornerGetsLargerForAnotherShape() async throws {
    let photo = await open()
    let tool = CropTool(photo: photo)
    let canvas = try #require(photo.crop?.canvas)
    let side = canvas.height / 4
    photo.setCrop(CropRect(CGRect(x: 0, y: 0, width: side, height: side), in: canvas))
    tool.choose(.threeToTwo)
    let shape = canvas.width > canvas.height ? (side * 1.5, side) : (side, side * 1.5)
    let frame = try #require(photo.crop?.rect.frame(in: canvas))
    expectClose(frame, CGRect(x: 0, y: 0, width: shape.0, height: shape.1), 1e-3)
    tool.turn()
    let turned = try #require(photo.crop?.rect.frame(in: canvas))
    expectClose(turned, CGRect(x: 0, y: 0, width: shape.1, height: shape.0), 1e-3)
  }

  @Test func aShapeAfterAResetStartsFromAllOfThePhoto() async throws {
    let photo = await open()
    let tool = CropTool(photo: photo)
    photo.setCrop(CropRect(left: 0, top: 0, right: 0.3, bottom: 1))
    tool.choose(.original)
    #expect(photo.crop?.isChanged == false)
    tool.reset()
    tool.choose(.square)
    let square = try #require(photo.crop?.rect)
    #expect(isClose(square.left + square.right, 1) && isClose(square.top + square.bottom, 1))
  }

  @Test func aDragIsOneStepAndSavedAndKeepsTheShape() async throws {
    let photo = await open()
    let tool = CropTool(photo: photo)
    let canvas = try #require(photo.crop?.canvas)
    let size = CGSize(width: 400, height: 400 * canvas.height / canvas.width)
    tool.choose(.square)
    let square = try #require(photo.crop?.rect)
    let corner = square.frame(in: size).origin
    for step in 1...5 {
      tool.drag(from: corner, by: CGSize(width: step * 10, height: step * 4), in: size)
    }
    #expect(photo.isDragging)
    tool.endDrag()
    #expect(!photo.isDragging)
    #expect(isClose(try ratio(photo), 1))
    let dragged = try #require(photo.crop?.rect)
    #expect(dragged.left > square.left && isClose(dragged.right, square.right))

    await writer.finish()
    let reopened = await open()
    #expect(reopened.crop == photo.crop)
    #expect(CropTool(photo: reopened).aspect == .square)

    photo.undo()
    #expect(photo.crop?.rect == square)
    photo.undo()
    #expect(photo.crop?.isChanged == false)
    #expect(photo.edit?.canUndo == false)
    #expect(tool.aspect == .freeform, "all of the photo is no square")
  }

  @Test func theFrameStopsWhereThePhotoEnds() async throws {
    let photo = await open()
    let tool = CropTool(photo: photo)
    let size = CGSize(width: 300, height: 300)
    tool.drag(from: CGPoint(x: 300, y: 300), by: CGSize(width: -150, height: -150), in: size)
    tool.endDrag()
    tool.drag(from: CGPoint(x: 75, y: 75), by: CGSize(width: 900, height: 30), in: size)
    tool.endDrag()
    let frame = try #require(photo.crop?.rect.frame(in: size))
    expectClose(frame, CGRect(x: 150, y: 30, width: 150, height: 150), 1e-3)
    // Beside the frame there is nothing to drag.
    tool.drag(from: CGPoint(x: 10, y: 290), by: CGSize(width: 50, height: 0), in: size)
    #expect(!photo.isDragging)
  }

  @Test func aStraightenedPhotoFillsTheFrameAndKeepsItsShape() async throws {
    let photo = await open()
    let tool = CropTool(photo: photo)
    tool.choose(.square)
    let square = try #require(photo.crop?.rect)
    for degrees in [3.0, 40, 90] { tool.straighten(to: degrees) }
    #expect(photo.crop?.straightenDegrees == 45, "the limit of the dial is that of Rust")
    tool.straighten(to: 2)
    tool.endDrag()
    let crop = try #require(photo.crop)
    #expect(crop.straightenDegrees == 2)
    #expect(isClose(try ratio(photo), 1) && tool.aspect == .square)
    let share = (crop.rect.right - crop.rect.left) / (square.right - square.left)
    #expect(share < 1 && share > 0.9, "no smaller for the larger angles on the way")
    tool.resetStraighten()
    #expect(photo.crop?.straightenDegrees == 0)
    for _ in 0..<3 { photo.undo() }
    #expect(photo.edit?.canUndo == false)
    #expect(photo.crop?.isChanged == false)
  }

  @Test func aTurnedPhotoKeepsItsCropUntilTheReset() async throws {
    let photo = await open()
    let tool = CropTool(photo: photo)
    let canvas = try #require(photo.crop?.canvas)
    tool.choose(.sixteenToNine)
    let shape = try ratio(photo)
    tool.rotateCounterclockwise()
    #expect(photo.crop?.canvas == CGSize(width: canvas.height, height: canvas.width))
    #expect(isClose(try ratio(photo), 1 / shape) && tool.aspect == .sixteenToNine)
    photo.setCrop(CropRect(left: 0, top: 0, right: 0.3, bottom: 1))
    tool.mirror()
    let mirrored = try #require(photo.crop?.rect)
    #expect(isClose(mirrored.left, 0.7) && isClose(mirrored.right, 1))
    #expect(photo.aspectRatio.map { $0 < 1 } == (canvas.height * 0.3 < canvas.width))
    tool.reset()
    #expect(photo.crop?.canvas == canvas)
    #expect(photo.crop?.isChanged == false && tool.aspect == .freeform)
  }

  @Test func aPhotoThatIsOnlyStraightenedHasNoShape() async throws {
    let photo = await open()
    let tool = CropTool(photo: photo)
    tool.straighten(to: 5)
    tool.endDrag()
    #expect(photo.crop?.isChanged == true && photo.crop?.isCropped == false)
    #expect(CropTool(photo: photo).aspect == .freeform)
  }

  @Test func voiceOverMovesAndResizesTheFrame() async throws {
    let photo = await open()
    let tool = CropTool(photo: photo)
    tool.resize(larger: false)
    let smaller = try #require(photo.crop?.rect)
    #expect(isClose(smaller.right - smaller.left, 1 / 1.1))
    tool.move(right: -1)
    let moved = try #require(photo.crop?.rect)
    #expect(abs(moved.left) < 1e-6 && isClose(moved.top, smaller.top))
    tool.resize(larger: true)
    let larger = try #require(photo.crop?.rect)
    #expect(larger.right - larger.left > (moved.right - moved.left) * 1.09, "away from the edge")
    for _ in 0..<60 { tool.resize(larger: false) }
    let smallest = try #require(photo.crop?.rect)
    #expect(smallest.right - smallest.left > 0.05)
    tool.reset()
    #expect(photo.crop?.isChanged == false)
  }
}
