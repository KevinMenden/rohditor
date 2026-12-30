import SwiftUI

/// What the edit page can do with a photo. Each has a folder here.
enum EditTool: CaseIterable {
  case adjust
  case crop

  var name: String {
    switch self {
    case .adjust: "Adjust"
    case .crop: "Crop"
    }
  }
}

/// The bar at the bottom of the edit page that chooses the tool.
struct EditToolPicker: View {
  @Binding var tool: EditTool

  var body: some View {
    Picker("Tool", selection: $tool) {
      ForEach(EditTool.allCases, id: \.self) { Text($0.name) }
    }
    .pickerStyle(.segmented)
    .controlSize(.large)
    .frame(maxWidth: 260)
    .padding(.horizontal, Look.margin)
  }
}
