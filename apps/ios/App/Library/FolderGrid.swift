import RohditorKit
import RohditorPhone
import SwiftUI

/// The subfolders of a folder, above its photos.
struct FolderGrid: View {
  let folders: [Subfolder]
  let open: (Subfolder) -> Void

  /// At least two next to each other on a phone.
  private static let columns = [
    GridItem(.adaptive(minimum: 150, maximum: 240), spacing: 12, alignment: .top)
  ]

  var body: some View {
    if !folders.isEmpty {
      LazyVGrid(columns: Self.columns, spacing: 12) {
        ForEach(folders) { folder in
          Button {
            open(folder)
          } label: {
            FolderTile(folder: folder)
          }
          .buttonStyle(.plain)
        }
      }
      .padding(.horizontal, Look.margin)
      .padding(.bottom, Look.margin)
    }
  }
}

/// A folder: its cover picture, its name and how many photos are in it.
private struct FolderTile: View {
  let folder: Subfolder

  var body: some View {
    VStack(alignment: .leading, spacing: 2) {
      Look.raised
        // As wide as most photos.
        .aspectRatio(3 / 2, contentMode: .fit)
        .overlay { cover }
        .clipShape(.rect(cornerRadius: 12))
        .padding(.bottom, 4)
      Text(folder.name)
        .font(.subheadline.weight(.semibold))
        .lineLimit(1)
      Text(folder.photoCount)
        .font(.footnote)
        .foregroundStyle(Look.secondaryText)
    }
    .contentShape(.rect)
    .accessibilityElement(children: .combine)
  }

  @ViewBuilder private var cover: some View {
    if let photo = folder.cover {
      PhotoThumbnail(photo: photo) { symbol }
        // Another cover starts without the picture of the one before.
        .id(photo.id)
    } else {
      symbol
    }
  }

  private var symbol: some View {
    Image(systemName: "folder")
      .font(.largeTitle)
      .foregroundStyle(Look.secondaryText)
      .accessibilityHidden(true)
  }
}
