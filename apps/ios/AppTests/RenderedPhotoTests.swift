import CoreGraphics
import Foundation
import RohditorPhone
import Testing

@testable import Rohditor

struct RenderedPhotoTests {
  private func photo(_ rgba: Data) -> RenderedPhoto {
    RenderedPhoto(width: 3, height: 2, rgba: rgba, renderMicros: 0)
  }

  @Test func becomesAnImageWithTheSamePixels() throws {
    // Red, green and blue next to each other, then white, black and gray.
    let rgba: [UInt8] = [
      255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255,
      255, 255, 255, 255, 0, 0, 0, 255, 128, 128, 128, 255,
    ]
    let image = try #require(photo(Data(rgba)).cgImage)
    #expect(image.width == 3)
    #expect(image.height == 2)
    let pixels = try #require(image.dataProvider?.data)
    #expect(pixels as Data == Data(rgba))
  }

  @Test func isNoImageWithoutAllPixels() {
    #expect(photo(Data(count: 23)).cgImage == nil)
  }
}
