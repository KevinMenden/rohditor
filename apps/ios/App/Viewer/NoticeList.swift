import RohditorKit
import SwiftUI

/// What the user should know about the open photo, and the choice between two versions of its edit.
struct NoticeList: View {
  let photo: ViewedPhoto

  var body: some View {
    VStack(spacing: 8) {
      ForEach(photo.notices, id: \.self) { notice in
        VStack(alignment: .leading, spacing: 10) {
          Text(notice.text)
            .font(.footnote)
            .fixedSize(horizontal: false, vertical: true)
          if case .versions = notice { choice }
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Look.raised, in: .rect(cornerRadius: 16))
      }
    }
    .padding(.horizontal, Look.margin)
  }

  /// Only about the version that is on the screen.
  private var choice: some View {
    HStack {
      Button("Use the Other") { Task { await photo.useOtherVersion() } }
      Button("Keep This One") { Task { await photo.keepThisVersion() } }
    }
    .buttonStyle(.bordered)
    .font(.footnote.weight(.semibold))
    .disabled(!photo.canChooseVersion)
  }
}
