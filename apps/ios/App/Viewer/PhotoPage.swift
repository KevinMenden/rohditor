import RohditorKit
import RohditorPhone
import SwiftUI

/// One photo with its edits, as large as the screen.
struct PhotoPage: View {
  let photo: Photo

  @Environment(PhotoSync.self) private var sync
  @Environment(Thumbnails.self) private var thumbnails
  @State private var image: CGImage?
  @State private var error: String?

  var body: some View {
    ZStack {
      Look.photo.ignoresSafeArea()
      if let image {
        Image(image, scale: 1, label: Text(photo.name))
          .resizable()
          .scaledToFit()
          .accessibilityIdentifier("photo")
      } else if let error {
        ContentUnavailableView(
          "Cannot Open Photo",
          systemImage: "exclamationmark.triangle",
          description: Text(error)
        )
      } else {
        placeholder
      }
    }
    .navigationTitle(photo.name)
    .navigationBarTitleDisplayMode(.inline)
    .task { await load() }
  }

  /// What the library showed, until the photo is there.
  private var placeholder: some View {
    ZStack {
      if let thumbnail = ThumbnailImages.kept(at: thumbnails.lastPath(of: photo)) {
        Image(uiImage: thumbnail).resizable().scaledToFit().accessibilityHidden(true)
      }
      ProgressView()
    }
  }

  private func load() async {
    guard image == nil else { return }
    do {
      // As large as a smart preview gets.
      image = try await PhotoLoader(sync: sync).load(photo, longEdge: 2560).cgImage
    } catch {
      self.error = errorText(error)
    }
  }
}
