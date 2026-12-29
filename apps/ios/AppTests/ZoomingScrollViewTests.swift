import Testing
import UIKit

@testable import Rohditor

struct ZoomingScrollViewTests {
  private let view = ZoomingScrollView()

  private func image(_ width: Double, _ height: Double) -> PhotoImage {
    .thumbnail(UIGraphicsImageRenderer(size: CGSize(width: width, height: height)).image { _ in })
  }

  private func place(_ width: Double, _ height: Double) {
    view.frame = CGRect(x: 0, y: 0, width: width, height: height)
    view.layoutIfNeeded()
  }

  @Test func aPhotoIsWholeAndInTheMiddle() {
    #expect(view.show(image(300, 200), aspectRatio: 1.5))
    place(300, 600)
    #expect(view.photo.frame == CGRect(x: 0, y: 200, width: 300, height: 200))
    // On its side.
    place(600, 200)
    #expect(view.photo.frame == CGRect(x: 150, y: 0, width: 300, height: 200))
  }

  @Test func anotherRenderLeavesThePhotoWhereItIs() {
    let first = image(300, 200)
    _ = view.show(first, aspectRatio: 1.5)
    place(300, 600)
    view.zoomScale = 2
    view.layoutIfNeeded()
    let frame = view.photo.frame
    #expect(!view.show(first, aspectRatio: 1.5))
    // Its height is rounded.
    #expect(view.show(image(100, 67), aspectRatio: 1.5))
    view.layoutIfNeeded()
    #expect(view.photo.frame == frame)
  }

  @Test func aDoubleTapFillsTheScreenAndGoesBack() {
    _ = view.show(image(300, 200), aspectRatio: 1.5)
    place(300, 600)
    let whole = view.photo.frame
    // A third of the way from the left, and a quarter from the top of the photo.
    view.toggleZoom(at: CGPoint(x: 100, y: 250))
    view.layoutIfNeeded()
    #expect(view.zoomScale == 3)
    #expect(view.photo.frame == CGRect(x: 0, y: 0, width: 900, height: 600))
    // The spot is still below the finger.
    #expect(view.contentOffset == CGPoint(x: 200, y: 0))

    view.toggleZoom(at: CGPoint(x: 300, y: 300))
    view.layoutIfNeeded()
    #expect(view.photo.frame == whole)
    #expect(view.contentOffset == .zero)

    // In the bar below the photo, whose edge stays at that of the screen.
    view.toggleZoom(at: CGPoint(x: 100, y: 550))
    view.layoutIfNeeded()
    #expect(view.contentOffset == CGPoint(x: 200, y: 0))
  }

  @Test func aDoubleTapAtAnEdgeShowsNothingBesideThePhoto() {
    _ = view.show(image(300, 600), aspectRatio: 0.5)
    place(300, 600)
    view.toggleZoom(at: CGPoint(x: 300, y: 0))
    view.layoutIfNeeded()
    // It fills the screen already.
    #expect(view.zoomScale == 2.5)
    #expect(view.contentOffset == CGPoint(x: 450, y: 0))
  }

  @Test func zoomingIsReportedOnce() {
    var reports: [Bool] = []
    view.onZoom = { reports.append($0) }
    _ = view.show(image(300, 200), aspectRatio: 1.5)
    place(300, 600)
    view.zoomScale = 2
    view.zoomScale = 3
    view.zoomOut()
    #expect(reports == [true, false])
    #expect(view.zoomScale == 1)
  }
}
