import RohditorKit
import RohditorPhone
import SwiftUI

/// The controls of the crop tool: the shape of the frame, the dial that straightens the photo, the
/// buttons that turn it, and the way back.
struct CropPanel: View {
  let tool: CropTool
  let crop: CropState
  let isDragging: Bool

  var body: some View {
    VStack(spacing: 10) {
      shapes
      Dial(
        state: crop.straightenAngle,
        onDrag: tool.straighten,
        onDragEnd: tool.endDrag,
        onReset: tool.resetStraighten
      )
      HStack(spacing: 0) {
        button("Rotate Counterclockwise", "rotate.left", action: tool.rotateCounterclockwise)
        button(
          "Mirror",
          "arrow.left.and.right.righttriangle.left.righttriangle.right",
          action: tool.mirror
        )
        Spacer()
        button(
          "Switch Between Landscape and Portrait",
          "rectangle.portrait.rotate",
          action: tool.turn
        )
        .disabled(!tool.aspect.canTurn)
        button("Reset Crop and Rotation", "arrow.counterclockwise", action: tool.reset)
          .disabled(!crop.isChanged)
      }
      .labelStyle(.iconOnly)
      .opacity(isDragging ? 0 : 1)
      .overlay { numbers }
      .padding(.horizontal, Look.margin)
    }
  }

  /// A finger can also tap it beside its small symbol.
  private func button(
    _ name: String,
    _ symbol: String,
    action: @escaping () -> Void
  ) -> some View {
    Button(action: action) {
      Label(name, systemImage: symbol)
        .frame(minWidth: 44, minHeight: 44)
        .contentShape(.rect)
    }
  }

  private var numbers: some View {
    VStack(spacing: 0) {
      Text(crop.straightenAngle.text)
        .font(.title3.weight(.semibold))
      Text(crop.sizeText)
        .font(.caption)
        .foregroundStyle(Look.secondaryText)
    }
    .monospacedDigit()
    // Beyond that it would run into the buttons.
    .dynamicTypeSize(...DynamicTypeSize.xLarge)
    // The dial and the frame say it.
    .accessibilityHidden(true)
  }

  private var shapes: some View {
    ScrollView(.horizontal) {
      HStack(spacing: 6) {
        ForEach(CropAspect.allCases, id: \.self) { aspect in
          let isChosen = aspect == tool.aspect
          Button {
            tool.choose(aspect)
          } label: {
            Text(aspect.name)
              .font(.subheadline.weight(.medium))
              .foregroundStyle(isChosen ? Look.photo : Look.text)
              .padding(.horizontal, 14)
              .frame(minWidth: 44, minHeight: 36)
              .background(isChosen ? Look.text : Look.raised, in: .capsule)
              .frame(minHeight: 44)
              .contentShape(.rect)
          }
          .buttonStyle(.plain)
          .accessibilityAddTraits(isChosen ? .isSelected : [])
        }
      }
      .padding(.horizontal, Look.margin)
    }
    .scrollIndicators(.hidden)
    .scrollBounceBehavior(.basedOnSize)
    // In the middle for as long as they fit.
    .defaultScrollAnchor(.center, for: .alignment)
    .sensoryFeedback(.selection, trigger: tool.aspect)
  }
}
