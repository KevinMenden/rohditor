import RohditorKit
import UIKit

/// What is shown of a photo: a render, or its thumbnail until there is one.
enum PhotoImage: Equatable {
  case rendered(PhotoRenderer.Picture)
  case thumbnail(UIImage)

  var image: UIImage? {
    switch self {
    case .rendered(let picture): picture.pixels.cgImage.map { UIImage(cgImage: $0) }
    case .thumbnail(let image): image
    }
  }

  /// Compares no pixels. The pictures of one photo have different ids.
  static func == (one: PhotoImage, other: PhotoImage) -> Bool {
    switch (one, other) {
    case (.rendered(let one), .rendered(let other)): one.id == other.id
    case (.thumbnail(let one), .thumbnail(let other)): one === other
    case (.rendered, .thumbnail), (.thumbnail, .rendered): false
    }
  }
}
