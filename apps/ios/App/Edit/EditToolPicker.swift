import RohditorKit
import SwiftUI

/// What the edit page can do with a photo. Each has a folder here.
enum EditTool: Hashable {
  /// With the sliders of one section.
  case adjust(AdjustmentSection)
  case crop

  static let all = AdjustmentSection.allCases.map(Self.adjust) + [.crop]

  var name: String {
    switch self {
    case .adjust(let section): section.name
    case .crop: "Crop"
    }
  }
}

/// The bar at the bottom of the edit page that chooses the tool.
struct EditToolPicker: View {
  @Binding var tool: EditTool

  var body: some View {
    Picker("Tool", selection: $tool) {
      ForEach(EditTool.all, id: \.self) { Text($0.name) }
    }
    .pickerStyle(.segmented)
    .controlSize(.large)
    .frame(maxWidth: 400)
    .padding(.horizontal, Look.margin)
  }
}
