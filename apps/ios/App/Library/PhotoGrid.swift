import RohditorKit
import RohditorPhone
import SwiftUI

/// The photos of a folder, whole and side by side in rows.
struct PhotoGrid: View {
  let photos: [Photo]
  let tiles: Namespace.ID

  /// The photo that the viewer shows or showed last.
  let shown: PhotoID?
  let page: ScrollViewProxy

  /// Called with the index of a photo.
  let open: (Int) -> Void

  private static let gap = 3.0
  private static let rowHeight = 130.0

  /// For a photo whose shape is not known yet, because its smart preview is not here.
  private static let usualAspectRatio = 1.5

  @State private var width = 0.0

  var body: some View {
    LazyVStack(alignment: .leading, spacing: Self.gap) {
      ForEach(rows, id: \.photos.lowerBound) { row in
        HStack(spacing: Self.gap) {
          ForEach(Array(zip(row.photos, row.widths)), id: \.0) { index, width in
            let photo = photos[index]
            PhotoTile(photo: photo) { open(index) }
              .frame(width: width, height: row.height)
              .matchedTransitionSource(id: photo.id, in: tiles)
              // Another photo in this place starts without the picture of the one before.
              .id(photo.id)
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
    // So that the open photo can go back into its tile.
    .onChange(of: shown) {
      let row = rows.first { photos[$0.photos].contains { $0.id == shown } }
      if let row { page.scrollTo(row.photos.lowerBound) }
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
