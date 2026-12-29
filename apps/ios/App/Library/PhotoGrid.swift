import RohditorKit
import RohditorPhone
import SwiftUI

/// The photos of a folder, whole and side by side in rows.
struct PhotoGrid: View {
  let photos: [Photo]
  let tiles: Namespace.ID
  let open: (Photo) -> Void

  private static let gap = 3.0
  private static let rowHeight = 130.0

  /// For a photo whose shape is not known yet, because its smart preview is not here.
  private static let usualAspectRatio = 1.5

  @State private var width = 0.0

  var body: some View {
    LazyVStack(alignment: .leading, spacing: Self.gap) {
      ForEach(rows, id: \.photos.lowerBound) { row in
        HStack(spacing: Self.gap) {
          ForEach(Array(zip(photos[row.photos], row.widths)), id: \.0.id) { photo, width in
            PhotoTile(photo: photo) { open(photo) }
              .frame(width: width, height: row.height)
              .matchedTransitionSource(id: photo.id, in: tiles)
          }
        }
      }
    }
    .frame(maxWidth: .infinity, alignment: .leading)
    .onGeometryChange(for: Double.self) {
      $0.size.width
    } action: {
      width = $0
    }
  }

  private var rows: [PhotoRow] {
    guard width > 0 else { return [] }
    return photoRows(
      aspectRatios: photos.map { $0.aspectRatio ?? Self.usualAspectRatio },
      width: width,
      targetHeight: Self.rowHeight,
      gap: Self.gap
    )
  }
}
