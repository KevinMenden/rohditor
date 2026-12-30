import RohditorKit
import RohditorPhone
import SwiftUI

/// The controls of the crop tool: the shape of the frame, its size, and the way back.
struct CropPanel: View {
  let tool: CropTool
  let crop: CropState

  var body: some View {
    VStack(spacing: 10) {
      shapes
      HStack {
        Button(
          "Switch Between Landscape and Portrait",
          systemImage: "rotate.right",
          action: tool.turn
        )
        .frame(minWidth: 44, minHeight: 44)
        .disabled(!tool.aspect.canTurn)
        Spacer()
        Button("Reset Crop", systemImage: "arrow.counterclockwise", action: tool.reset)
          .frame(minWidth: 44, minHeight: 44)
          .disabled(!crop.isChanged)
      }
      .labelStyle(.iconOnly)
      .overlay {
        Text(crop.sizeText)
          .font(.subheadline)
          .monospacedDigit()
          .foregroundStyle(Look.secondaryText)
          // The frame says it.
          .accessibilityHidden(true)
      }
      .padding(.horizontal, Look.margin)
    }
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
