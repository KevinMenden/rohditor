import Testing

@testable import RohditorKit

struct PhotoRowsTests {
  private func rows(_ aspectRatios: [Double]) -> [PhotoRow] {
    photoRows(aspectRatios: aspectRatios, width: 390, targetHeight: 130, gap: 3)
  }

  @Test func fullRowsFillTheWidthAndTheLastOneKeepsTheHeight() {
    let rows = rows([1.5, 1.5, 0.67, 1.5, 1.5, 1.5])
    #expect(rows.map(\.photos) == [0..<2, 2..<5, 5..<6])
    for row in rows.dropLast() {
      let gaps = 3 * Double(row.photos.count - 1)
      #expect(abs(row.widths.reduce(0, +) + gaps - 390) < 0.001)
    }
    #expect(rows.last?.height == 130)
    #expect(rows.last?.widths == [195])
  }

  @Test func aLastRowThatIsNearlyFullFillsTheWidth() {
    let rows = rows([1.45, 1.45])
    #expect(rows.count == 1)
    #expect(rows[0].height > 130)
    #expect(abs(rows[0].widths.reduce(0, +) + 3 - 390) < 0.001)
  }

  @Test func everyPhotoIsInOneRowAndKeepsItsShape() {
    let aspectRatios = [1.5, 0.67, 3, 1, 1.78, 0.5, 6, 1.5]
    let rows = rows(aspectRatios)
    #expect(rows.flatMap { Array($0.photos) } == Array(aspectRatios.indices))
    for row in rows {
      for (index, width) in zip(row.photos, row.widths) {
        #expect(abs(width / row.height - aspectRatios[index]) < 0.001)
      }
    }
  }

  @Test func aPanoramaDoesNotPressTheOthersFlat() {
    let rows = rows([1.5, 8])
    #expect(rows.map(\.photos) == [0..<1, 1..<2])
    #expect(rows[0].height > 130)
    #expect(rows[1].widths == [390])
  }

  @Test func withoutPhotosThereAreNoRows() {
    #expect(rows([]).isEmpty)
  }
}
