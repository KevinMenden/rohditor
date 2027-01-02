import RohditorKit
import SwiftUI

/// The licenses of the app and of the libraries in it.
struct LicensesPage: View {
  @State private var licenses: [License] = []
  @State private var error: String?

  /// The switch for this is hidden until the user holds the text at the top.
  @AppStorage(SpeedMeter.isShownKey) private var showsSpeed = false
  @State private var showsSwitch = false

  var body: some View {
    List {
      Section {
        ForEach(licenses) { license in
          NavigationLink(license.title) { LicensePage(license: license) }
            .lineLimit(3)
        }
      } header: {
        Text(
          """
          This app is free software under the Mozilla Public License 2.0. Source code: \
          https://github.com/KevinMenden/rohditor
          """
        )
        .textCase(nil)
        .onLongPressGesture { showsSwitch = true }
      }
      if let error { Text(error) }
      if showsSwitch || showsSpeed {
        Toggle("Show the speed of the sliders", isOn: $showsSpeed)
          .tint(Look.accent)
      }
    }
    .navigationTitle("Licenses")
    .task {
      do {
        licenses = try Licenses.load()
      } catch {
        self.error = errorText(error)
      }
    }
  }
}

private struct LicensePage: View {
  let license: License

  var body: some View {
    ScrollView {
      Text(license.text)
        .font(.footnote)
        .textSelection(.enabled)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(Look.margin)
    }
    .navigationTitle(license.title)
    .navigationBarTitleDisplayMode(.inline)
  }
}
