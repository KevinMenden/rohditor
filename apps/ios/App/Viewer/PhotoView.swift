import RohditorKit
import RohditorPhone
import SwiftUI

/// One photo of the viewer: its render, before that its thumbnail, or why it cannot be shown.
struct PhotoView: View {
  let photo: Photo

  /// `nil` while the photo is not in memory.
  let viewed: ViewedPhoto?
  let isOpen: Bool

  /// Whether another page shows the photo, so that changes to it do not matter here.
  var isCovered = false
  var onTap: () -> Void = {}

  @Environment(Thumbnails.self) private var thumbnails
  @Environment(SpeedMeter.self) private var speed
  @State private var thumbnail: UIImage?

  private var renderer: PhotoRenderer? { viewed?.renderer }

  var body: some View {
    ZStack {
      if let error = viewed?.error {
        ContentUnavailableView(
          "Cannot Show Photo",
          systemImage: "photo.badge.exclamationmark",
          description: Text(error)
        )
        .contentShape(.rect)
        .onTapGesture(perform: onTap)
        .accessibilityIdentifier("error")
      } else {
        ZoomablePhoto(
          name: photo.name,
          image: isCovered ? nil : image,
          aspectRatio: rendered?.aspectRatio ?? viewed?.aspectRatio ?? photo.aspectRatio,
          isOpen: isOpen && !isCovered,
          onTap: onTap,
          onHold: { isHeld in
            if isHeld { renderer?.showBefore() } else { renderer?.hideBefore() }
          },
          onZoom: { renderer?.isZoomed = $0 },
          onShow: { if case .rendered(let picture) = $0 { speed.show(picture) } }
        )
        if isOpen, renderer?.picture == nil { ProgressView().controlSize(.large) }
      }
    }
    .overlay(alignment: .top) {
      if renderer?.before != nil {
        Text("Original")
          .font(.footnote.weight(.semibold))
          .padding(.horizontal, 12)
          .padding(.vertical, 6)
          .background(.black.opacity(0.6), in: .capsule)
          // Below the bar with the name.
          .padding(.top, 120)
      }
    }
    .task { await loadThumbnail() }
  }

  private var rendered: PhotoRenderer.Picture? { renderer?.before ?? renderer?.picture }

  private var image: PhotoImage? {
    if let rendered { return .rendered(rendered) }
    let kept = thumbnail ?? ThumbnailImages.kept(at: thumbnails.lastPath(of: photo))
    return kept.map { .thumbnail($0) }
  }

  private func loadThumbnail() async {
    guard renderer?.picture == nil, let path = thumbnails.lastPath(of: photo) else { return }
    thumbnail = await ThumbnailImages.image(at: path)
  }
}
