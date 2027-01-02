import RohditorKit
import RohditorPhone
import SwiftUI

/// All of the photo with the crop frame over it. A finger on an edge or a corner resizes the frame, and one
/// inside moves it.
struct CropView: View {
  let picture: PhotoRenderer.Picture
  let crop: CropState
  let tool: CropTool
  let isDragging: Bool

  /// Around the photo, so that a finger can also hold the frame at its edges.
  private static let margin = 24.0

  /// Also ends when iOS takes the finger away, as when a call comes in.
  @GestureState private var isTouched = false

  /// The crop before the photo was last turned or mirrored.
  @State private var cropBeforeTurn: CropState?

  var body: some View {
    GeometryReader { room in
      let size = size(in: room.size)
      ZStack {
        UncroppedPhoto(picture: picture).equatable()
        if let crop = shownCrop {
          CropFrame(frame: crop.rect.frame(in: size), isDragging: isDragging)
        }
      }
      .frame(width: size.width, height: size.height)
      .padding(Self.margin)
      .contentShape(.rect)
      .gesture(
        DragGesture(minimumDistance: 2)
          .updating($isTouched) { _, isTouched, _ in isTouched = true }
          .onChanged {
            let start = CGPoint(
              x: $0.startLocation.x - Self.margin,
              y: $0.startLocation.y - Self.margin
            )
            tool.drag(from: start, by: $0.translation, in: size)
          }
      )
      // Over the gesture and not in it, which would give it the size of all that a finger can touch.
      .overlay {
        voiceOverFrame(crop.rect.frame(in: size)).frame(width: size.width, height: size.height)
      }
      .position(x: room.size.width / 2, y: room.size.height / 2)
    }
    .onChange(of: isTouched) { if !isTouched { tool.endDrag() } }
    .onChange(of: crop) { old, new in
      if old.orientation != new.orientation { cropBeforeTurn = old }
    }
  }

  /// The crop that fits on the picture. A turned one does not until the photo is rendered again.
  private var shownCrop: CropState? {
    [crop, cropBeforeTurn].compactMap(\.self).first { $0.orientation == picture.orientation }
  }

  /// The size of the whole photo on the screen.
  private func size(in room: CGSize) -> CGSize {
    let width = max(room.width - 2 * Self.margin, 1)
    let height = max(room.height - 2 * Self.margin, 1)
    let fitted = min(width, height * picture.aspectRatio)
    return CGSize(width: fitted, height: fitted / picture.aspectRatio)
  }

  private func voiceOverFrame(_ frame: CGRect) -> some View {
    Color.clear
      .frame(width: frame.width, height: frame.height)
      .position(x: frame.midX, y: frame.midY)
      .allowsHitTesting(false)
      .accessibilityElement()
      .accessibilityLabel("Crop Frame")
      .accessibilityValue("\(crop.sizeText) pixels")
      .accessibilityAdjustableAction { direction in
        switch direction {
        case .increment: tool.resize(larger: true)
        case .decrement: tool.resize(larger: false)
        @unknown default: break
        }
      }
      .accessibilityAction(named: "Move Left") { tool.move(right: -1) }
      .accessibilityAction(named: "Move Right") { tool.move(right: 1) }
      .accessibilityAction(named: "Move Up") { tool.move(down: -1) }
      .accessibilityAction(named: "Move Down") { tool.move(down: 1) }
      .accessibilityIdentifier("crop-frame")
  }
}

/// The photo below the frame. Of its own, so that a drag of the frame does not make its image again.
private struct UncroppedPhoto: View, Equatable {
  let picture: PhotoRenderer.Picture

  var body: some View {
    if let image = picture.pixels.cgImage {
      Image(decorative: image, scale: 1).resizable().accessibilityIgnoresInvertColors()
    }
  }

  nonisolated static func == (one: Self, other: Self) -> Bool { one.picture.id == other.picture.id }
}
