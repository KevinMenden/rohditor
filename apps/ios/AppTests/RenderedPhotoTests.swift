import CoreGraphics
import Foundation
import RohditorPhone
import Testing

@testable import Rohditor

struct RenderedPhotoTests {
  @Test func becomesAnImageWithTheSamePixels() throws {
    // Red, green and blue next to each other, then white, black and gray.
    let rgba: [UInt8] = [
      255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255,
      255, 255, 255, 255, 0, 0, 0, 255, 128, 128, 128, 255,
    ]
    let photo = RenderedPhoto(width: 3, height: 2, rgba: Data(rgba))
    let image = try #require(photo.cgImage)
    #expect(image.width == 3)
    #expect(image.height == 2)
    let pixels = try #require(image.dataProvider?.data)
    #expect(pixels as Data == Data(rgba))
  }

  @Test func isNoImageWithoutAllPixels() {
    #expect(RenderedPhoto(width: 3, height: 2, rgba: Data(count: 23)).cgImage == nil)
  }
}
