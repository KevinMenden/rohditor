import RohditorKit
import RohditorPhone
import SwiftUI

/// A photo in the library: its thumbnail, and a badge when there is something to know about it. One
/// without a picture is a gray tile with its name. A tap opens it, or says why it does not open. While the
/// user selects photos, it selects it instead.
struct PhotoTile: View {
  let photo: Photo

  /// `nil` while the user does not select any.
  let isSelected: Bool?
  let onTap: () -> Void

  /// Whether its smart preview turned out to be damaged.
  @State private var isDamaged = false
  @State private var isExplaining = false

  private var notice: PhotoNotice? { isDamaged ? .damaged : PhotoNotice(photo) }

  var body: some View {
    Button {
      if photo.canOpen || isSelected != nil { onTap() } else { isExplaining = true }
    } label: {
      Look.raised
        .overlay {
          PhotoThumbnail(photo: photo, isDamaged: $isDamaged) { name }
        }
        .clipped()
        .overlay { if isSelected == true { Color.black.opacity(0.35) } }
        .overlay(alignment: .topTrailing) { badge }
        .overlay(alignment: .bottomTrailing) { checkmark }
        .contentShape(.rect)
    }
    .buttonStyle(.plain)
    .accessibilityLabel([photo.name, notice?.text].compactMap(\.self).joined(separator: ", "))
    .accessibilityAddTraits(isSelected == true ? .isSelected : [])
    .alert(notice?.text ?? "", isPresented: $isExplaining) {
    } message: {
      Text(notice?.explanation ?? "")
    }
  }

  @ViewBuilder private var checkmark: some View {
    if let isSelected {
      Image(systemName: isSelected ? "checkmark.circle.fill" : "circle")
        .font(.title3)
        .symbolRenderingMode(.palette)
        .foregroundStyle(isSelected ? .black : .white, Look.accent)
        .shadow(radius: 2)
        .padding(6)
    }
  }

  private var name: some View {
    Text(photo.name)
      .font(.caption)
      .foregroundStyle(Look.secondaryText)
      .lineLimit(2)
      .padding(8)
      .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
  }

  @ViewBuilder private var badge: some View {
    if let notice {
      Image(systemName: notice.symbol)
        .font(.caption)
        .padding(5)
        .background(.black.opacity(0.6), in: .circle)
        .padding(6)
    }
  }
}

extension PhotoNotice {
  fileprivate var symbol: String {
    switch self {
    case .versions: "square.on.square"
    case .outOfDate, .tooOld: "clock.arrow.circlepath"
    case .inCloud: "icloud.and.arrow.down"
    case .missing: "photo.badge.exclamationmark"
    case .tooNew: "arrow.down.app"
    case .damaged: "exclamationmark.triangle"
    }
  }
}
