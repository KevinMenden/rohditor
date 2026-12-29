import Foundation

/// Photos next to each other in the library, all as high as the row.
public struct PhotoRow: Equatable, Sendable {
  /// The places of its photos in the list of all.
  public let photos: Range<Int>
  public let widths: [Double]
  public let height: Double
}

/// Lay out photos with these aspect ratios (width by height) in rows that are `width` wide with `gap`
/// between the photos, so that every photo is shown whole.
///
/// A row takes photos until it would be lower than `targetHeight` at the full width. The last one ends
/// before the right edge unless it nearly gets there.
public func photoRows(
  aspectRatios: [Double],
  width: Double,
  targetHeight: Double,
  gap: Double
) -> [PhotoRow] {
  var rows: [PhotoRow] = []
  var first = 0
  var sum = 0.0

  func finish(at end: Int, height: Double) {
    let widths = aspectRatios[first..<end].map { $0 * height }
    rows.append(PhotoRow(photos: first..<end, widths: widths, height: height))
    first = end
    sum = 0
  }

  /// The height at which `count` photos whose ratios add up to `sum` fill the width.
  func filling(_ count: Int, _ sum: Double) -> Double {
    (width - gap * Double(count - 1)) / sum
  }

  for (index, aspect) in aspectRatios.enumerated() {
    let before = index - first
    let height = filling(before + 1, sum + aspect)
    if height > targetHeight {
      sum += aspect
      continue
    }
    // End the row before or after this photo, whichever comes closer to the target. A panorama then
    // does not press the photos before it flat.
    if before > 0, filling(before, sum) / targetHeight < targetHeight / height {
      finish(at: index, height: filling(before, sum))
      sum = aspect
      if filling(1, aspect) <= targetHeight {
        finish(at: index + 1, height: filling(1, aspect))
      }
    } else {
      finish(at: index + 1, height: height)
    }
  }
  if first < aspectRatios.count {
    let full = filling(aspectRatios.count - first, sum)
    finish(at: aspectRatios.count, height: full < targetHeight * 1.1 ? full : targetHeight)
  }
  return rows
}

/// The place in the list of all photos of the one that is at `x` and `y` of the `rows`, or nearest to it.
/// `nil` if there are none.
public func photoIndex(x: Double, y: Double, in rows: [PhotoRow], gap: Double) -> Int? {
  var bottom = 0.0
  let row = rows.first { row in
    bottom += row.height + gap
    return y < bottom
  }
  guard let row = row ?? rows.last else { return nil }
  var right = 0.0
  let inRow = row.widths.firstIndex { width in
    right += width + gap
    return x < right
  }
  return row.photos.lowerBound + (inRow ?? row.widths.count - 1)
}
