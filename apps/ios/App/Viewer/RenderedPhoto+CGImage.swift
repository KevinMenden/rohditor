import CoreGraphics
import RohditorPhone

extension RenderedPhoto {
  /// The pixels as an image of iOS, without copying them. `nil` if there are too few.
  var cgImage: CGImage? {
    guard rgba.count == Int(width) * Int(height) * 4,
      let provider = CGDataProvider(data: rgba as CFData),
      let sRGB = CGColorSpace(name: CGColorSpace.sRGB)
    else { return nil }
    return CGImage(
      width: Int(width),
      height: Int(height),
      bitsPerComponent: 8,
      bitsPerPixel: 32,
      bytesPerRow: Int(width) * 4,
      space: sRGB,
      bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue),
      provider: provider,
      decode: nil,
      shouldInterpolate: true,
      intent: .defaultIntent
    )
  }
}
