import RohditorKit
import SwiftUI

/// Room for each photo in the strip.
private nonisolated let slot = 40.0

/// Small thumbnails of all photos, with the open one larger in the middle. It moves along with the
/// photos, and dragging it or tapping a thumbnail goes to another photo.
struct Filmstrip: View {
  let viewer: PhotoViewer
  let progress: PagerProgress

  private static let size = CGSize(width: 36, height: 44)
  private static let openScale = 1.3

  /// How far the others make room for the open one.
  private static let openGap = 8.0

  @Environment(\.accessibilityReduceMotion) private var reducesMotion
  @State private var position: ScrollPosition

  /// Whether the user moves the strip, and not the photo.
  @State private var leads = false

  init(viewer: PhotoViewer, progress: PagerProgress) {
    self.viewer = viewer
    self.progress = progress
    _position = State(initialValue: ScrollPosition(x: Double(viewer.index) * slot))
  }

  var body: some View {
    GeometryReader { room in
      ScrollView(.horizontal) {
        LazyHStack(spacing: 0) {
          ForEach(viewer.photos.indices, id: \.self) { index in
            thumbnail(index)
              .frame(width: slot, height: room.size.height)
              .contentShape(.rect)
              .onTapGesture { viewer.open(index) }
          }
        }
        // So that the first and the last photo can be in the middle.
        .padding(.horizontal, (room.size.width - slot) / 2)
      }
      .scrollTargetBehavior(SlotScrolling())
      .scrollIndicators(.hidden)
      .scrollPosition($position)
      .onScrollPhaseChange { _, phase in
        switch phase {
        case .tracking, .interacting: leads = true
        case .idle, .animating: leads = false
        case .decelerating: break
        @unknown default: break
        }
      }
      .onScrollGeometryChange(for: Int.self) { strip in
        Int((strip.contentOffset.x / slot).rounded())
      } action: { _, index in
        if leads { viewer.open(index) }
      }
      .onChange(of: progress.value) { old, new in
        guard !leads else { return }
        // A tap on a thumbnail or another control, and not a swipe.
        let isJump = abs(new - old) >= 1
        withAnimation(isJump ? Animation.look(reducesMotion: reducesMotion) : nil) {
          position.scrollTo(x: new * slot)
        }
      }
    }
    .frame(height: Self.size.height * Self.openScale)
    .sensoryFeedback(.selection, trigger: viewer.index) { _, _ in leads }
    .accessibilityElement()
    .accessibilityLabel("Photo")
    .accessibilityValue("\(viewer.index + 1) of \(viewer.photos.count)")
    .accessibilityAdjustableAction { direction in
      switch direction {
      case .increment: viewer.open(viewer.index + 1)
      case .decrement: viewer.open(viewer.index - 1)
      @unknown default: break
      }
    }
    .accessibilityIdentifier("filmstrip")
  }

  private func thumbnail(_ index: Int) -> some View {
    let isOpen = index == viewer.index
    let side = Double((index - viewer.index).signum())
    return Look.raised
      .overlay { PhotoThumbnail(photo: viewer.viewed(at: index)?.photo ?? viewer.photos[index]) {} }
      .frame(width: Self.size.width, height: Self.size.height)
      .clipShape(.rect(cornerRadius: 5))
      .scaleEffect(isOpen ? Self.openScale : 1)
      .offset(x: side * Self.openGap)
      .animation(Animation.look(reducesMotion: reducesMotion), value: viewer.index)
  }
}

/// Comes to rest with a photo in the middle.
private nonisolated struct SlotScrolling: ScrollTargetBehavior {
  func updateTarget(_ target: inout ScrollTarget, context: TargetContext) {
    target.rect.origin.x = (target.rect.origin.x / slot).rounded() * slot
  }
}
