import RohditorKit
import SwiftUI

/// Where the row of photos is while it moves: 1.5 is halfway between the second and the third photo. Of
/// its own, so that only what follows the row is drawn again with every frame.
@Observable
final class PagerProgress {
  var value: Double

  init(_ value: Double) {
    self.value = value
  }
}

/// The photos in a row, one at a time on the screen. A swipe goes to the next one.
struct PhotoPager: View {
  let viewer: PhotoViewer
  let progress: PagerProgress
  let isCovered: Bool
  let onTap: () -> Void

  /// Between two photos.
  private static let gap = 20.0

  @State private var position: ScrollPosition
  @State private var isMoving = false

  init(
    viewer: PhotoViewer,
    progress: PagerProgress,
    isCovered: Bool,
    onTap: @escaping () -> Void
  ) {
    self.viewer = viewer
    self.progress = progress
    self.isCovered = isCovered
    self.onTap = onTap
    _position = State(initialValue: ScrollPosition(id: viewer.index, anchor: .center))
  }

  var body: some View {
    GeometryReader { room in
      ScrollView(.horizontal) {
        LazyHStack(spacing: 0) {
          ForEach(viewer.photos.indices, id: \.self) { index in
            PhotoView(
              photo: viewer.photos[index],
              viewed: viewer.viewed(at: index),
              isOpen: index == viewer.index,
              isCovered: isCovered,
              onTap: onTap
            )
            .frame(width: room.size.width, height: room.size.height)
            .padding(.horizontal, Self.gap / 2)
            .accessibilityHidden(index != viewer.index)
          }
        }
        .scrollTargetLayout()
      }
      .scrollTargetBehavior(.paging)
      .scrollIndicators(.hidden)
      .scrollPosition($position)
      .onScrollPhaseChange { _, phase in isMoving = phase != .idle }
      .onScrollGeometryChange(for: Double.self) { row in
        row.containerSize.width > 0 ? row.contentOffset.x / row.containerSize.width : 0
      } action: { _, new in
        // The row also moves when the phone is turned.
        guard isMoving else { return }
        progress.value = new
        viewer.open(Int(new.rounded()))
      }
      // The pages are wider than the screen, by the space between two photos.
      .padding(.horizontal, -Self.gap / 2)
      .onChange(of: viewer.index) { if !isMoving { showOpenPhoto() } }
      .onChange(of: room.size.width) { showOpenPhoto() }
    }
  }

  private func showOpenPhoto() {
    position.scrollTo(id: viewer.index, anchor: .center)
    progress.value = Double(viewer.index)
  }
}
