import RohditorPhone

/// A size in pixels.
public struct PixelSize: Equatable, Sendable {
  let width: Double
  let height: Double

  public init(width: Double, height: Double) {
    self.width = width
    self.height = height
  }

  init(of photo: any OpenPhotoProtocol) {
    self.init(width: Double(photo.width()), height: Double(photo.height()))
  }

  /// The size of all of the photo, whatever its crop is.
  init(ofUncropped photo: any OpenPhotoProtocol) {
    let crop = photo.cropState()
    self.init(width: Double(crop.canvasWidth), height: Double(crop.canvasHeight))
  }

  /// Width by height.
  var aspectRatio: Double { width / height }

  var longEdge: Double { max(width, height) }

  /// The long edge of this when it is fitted into `screen`, but never enlarged.
  func longEdge(fittedTo screen: PixelSize) -> Double {
    guard width > 0, height > 0 else { return 0 }
    let scale = min(screen.width / width, screen.height / height, 1)
    return (longEdge * scale).rounded()
  }
}
