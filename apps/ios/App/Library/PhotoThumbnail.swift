import RohditorKit
import RohditorPhone
import SwiftUI

/// The thumbnail of a photo, which fills the space it gets, or `empty` when there is none.
struct PhotoThumbnail<Empty: View>: View {
  let photo: Photo

  /// Becomes `true` when the photo has a smart preview that cannot be read.
  @Binding var isDamaged: Bool
  @ViewBuilder let empty: Empty

  @Environment(Thumbnails.self) private var thumbnails
  @Environment(\.accessibilityReduceMotion) private var reducesMotion
  @State private var image: UIImage?

  init(photo: Photo, isDamaged: Binding<Bool> = .constant(false), @ViewBuilder empty: () -> Empty) {
    self.photo = photo
    _isDamaged = isDamaged
    self.empty = empty()
  }

  var body: some View {
    ZStack {
      if let image = image ?? ThumbnailImages.kept(at: thumbnails.lastPath(of: photo)) {
        Image(uiImage: image)
          .resizable()
          .scaledToFill()
          .transition(.opacity)
      } else if isDamaged || !photo.hasSmartPreview {
        empty
      }
    }
    .animation(reducesMotion ? nil : .easeOut(duration: 0.2), value: image == nil)
    .task(id: thumbnails.version(of: photo)) { await load() }
  }

  private func load() async {
    if image == nil, let path = thumbnails.lastPath(of: photo) {
      image = await ThumbnailImages.image(at: path)
    }
    do {
      guard let path = try await thumbnails.path(of: photo) else {
        // Without a smart preview, the status of the photo says what is wrong.
        isDamaged = false
        return
      }
      image = await ThumbnailImages.image(at: path)
      isDamaged = false
    } catch is CancellationError {
      // The tile left the screen.
    } catch {
      isDamaged = true
    }
  }
}
