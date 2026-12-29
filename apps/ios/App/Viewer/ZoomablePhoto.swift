import SwiftUI

/// A photo fitted into its place, to zoom with two fingers or a double tap.
///
/// SwiftUI has nothing that zooms around the fingers, so this is a scroll view of UIKit.
struct ZoomablePhoto: UIViewRepresentable {
  let name: String
  let image: PhotoImage?

  /// Width by height. Renders of other sizes are rounded, and would make the photo jump.
  let aspectRatio: Double?

  /// Whether this is the photo in the middle. Another one goes back to its whole size.
  let isOpen: Bool
  var onTap: () -> Void = {}

  /// Called with `true` when a finger is held on the photo, and with `false` when it is lifted.
  let onHold: (Bool) -> Void
  let onZoom: (_ isZoomed: Bool) -> Void

  /// Called when another image is on its way to the screen.
  var onShow: (PhotoImage) -> Void = { _ in }

  func makeUIView(context: Context) -> ZoomingScrollView {
    ZoomingScrollView()
  }

  func updateUIView(_ view: ZoomingScrollView, context: Context) {
    view.onTap = onTap
    view.onHold = onHold
    view.onZoom = onZoom
    view.photo.accessibilityLabel = name
    view.photo.accessibilityIdentifier = isOpen ? "photo" : nil
    if let image, view.show(image, aspectRatio: aspectRatio) { onShow(image) }
    if !isOpen { view.zoomOut() }
  }
}

final class ZoomingScrollView: UIScrollView, UIScrollViewDelegate {
  private static let largestZoom = 6.0

  /// How far a double tap zooms in at least.
  private static let doubleTapZoom = 2.5

  /// Shorter than usual, as it only shows something for as long as it lasts.
  private static let holdDelay = 0.3

  let photo = UIImageView()
  var onTap: () -> Void = {}
  var onHold: (Bool) -> Void = { _ in }
  var onZoom: (Bool) -> Void = { _ in }

  private var shown: PhotoImage?
  private var aspectRatio = 1.0
  private var isZoomed = false

  /// The size of the photo while it is not zoomed.
  private var fitted = CGSize.zero

  init() {
    super.init(frame: .zero)
    delegate = self
    maximumZoomScale = Self.largestZoom
    showsHorizontalScrollIndicator = false
    showsVerticalScrollIndicator = false
    contentInsetAdjustmentBehavior = .never
    photo.isAccessibilityElement = true
    photo.accessibilityTraits = .image
    photo.accessibilityIgnoresInvertColors = true
    addSubview(photo)

    let doubleTap = UITapGestureRecognizer(target: self, action: #selector(doubleTapped))
    doubleTap.numberOfTapsRequired = 2
    let tap = UITapGestureRecognizer(target: self, action: #selector(tapped))
    tap.require(toFail: doubleTap)
    let hold = UILongPressGestureRecognizer(target: self, action: #selector(held))
    hold.minimumPressDuration = Self.holdDelay
    for gesture in [doubleTap, tap, hold] { addGestureRecognizer(gesture) }
  }

  @available(*, unavailable)
  required init?(coder: NSCoder) {
    fatalError("not used by a storyboard")
  }

  /// Returns whether it was not shown before.
  func show(_ image: PhotoImage, aspectRatio: Double?) -> Bool {
    guard image != shown, let content = image.image, content.size.height > 0 else { return false }
    shown = image
    photo.image = content
    self.aspectRatio = aspectRatio ?? content.size.width / content.size.height
    setNeedsLayout()
    return true
  }

  func zoomOut() {
    if zoomScale != 1 { zoomScale = 1 }
  }

  override func layoutSubviews() {
    super.layoutSubviews()
    fit()
    // In the middle for as long as it is smaller than its place.
    photo.center = CGPoint(
      x: max(contentSize.width, bounds.width) / 2,
      y: max(contentSize.height, bounds.height) / 2
    )
  }

  /// Fit the photo into its place, which changes when the phone is turned or controls appear.
  private func fit() {
    let width = min(bounds.width, bounds.height * aspectRatio)
    let size = CGSize(width: width, height: width / aspectRatio)
    guard size != fitted else { return }
    fitted = size
    // The size of a zoomed view cannot be changed.
    let zoom = zoomScale
    zoomScale = 1
    photo.bounds = CGRect(origin: .zero, size: size)
    contentSize = size
    zoomScale = zoom
  }

  func viewForZooming(in scrollView: UIScrollView) -> UIView? { photo }

  func scrollViewDidZoom(_ scrollView: UIScrollView) {
    guard isZoomed != (zoomScale > 1) else { return }
    isZoomed.toggle()
    onZoom(isZoomed)
  }

  @objc private func tapped() {
    onTap()
  }

  @objc private func doubleTapped(_ gesture: UITapGestureRecognizer) {
    let finger = gesture.location(in: self)
    guard !UIAccessibility.isReduceMotionEnabled else { return toggleZoom(at: finger) }
    // Not with `zoom(to:animated:)`: the photo is moved to the middle in `layoutSubviews`, which would be
    // no part of its animation, so that the photo would jump.
    UIView.animate(withDuration: 0.3, delay: 0, options: .allowUserInteraction) {
      self.toggleZoom(at: finger)
      self.layoutIfNeeded()
    }
  }

  /// Zoom in so far that the photo fills the screen, or out again. What is at `finger`, a place in this
  /// view, stays there, unless an edge of the photo would come into the screen.
  func toggleZoom(at finger: CGPoint) {
    guard !isZoomed else {
      zoomOut()
      contentOffset = .zero
      return
    }
    guard fitted.width > 0, fitted.height > 0 else { return }
    let spot = convert(finger, to: photo)
    let onScreen = CGPoint(x: finger.x - bounds.minX, y: finger.y - bounds.minY)
    let filling = max(bounds.width / fitted.width, bounds.height / fitted.height)
    let zoom = min(max(filling, Self.doubleTapZoom), Self.largestZoom)
    zoomScale = zoom
    contentOffset = CGPoint(
      x: min(max(spot.x * zoom - onScreen.x, 0), max(fitted.width * zoom - bounds.width, 0)),
      y: min(max(spot.y * zoom - onScreen.y, 0), max(fitted.height * zoom - bounds.height, 0))
    )
  }

  @objc private func held(_ gesture: UILongPressGestureRecognizer) {
    switch gesture.state {
    case .began: onHold(true)
    case .ended, .cancelled, .failed: onHold(false)
    default: break
    }
  }
}
