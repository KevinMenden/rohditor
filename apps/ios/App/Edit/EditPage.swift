import RohditorKit
import SwiftUI

/// Edits the open photo. The photo stays as large as the controls around it allow, and shows every
/// change as it is made.
///
/// It opens and closes without an animation of iOS: the photo first is where the viewer has it, and then
/// makes room for the controls.
struct EditPage: View {
  let photo: ViewedPhoto
  let close: () -> Void

  @Environment(\.accessibilityReduceMotion) private var reducesMotion
  @Environment(\.verticalSizeClass) private var height
  @Environment(SpeedMeter.self) private var speed
  @AppStorage(SpeedMeter.isShownKey) private var showsSpeed = false
  @State private var showsControls = false

  /// The places of everything on the screen, to know where there is room for the photo.
  @State private var screen = CGRect.zero
  @State private var topBar = CGRect.zero
  @State private var panel = CGRect.zero

  /// Whether the phone is on its side, with the controls beside the photo.
  private var isSideways: Bool { height == .compact }

  var body: some View {
    ZStack {
      PhotoView(photo: photo.photo, viewed: photo, isOpen: true)
        .padding(showsControls ? room : EdgeInsets())
        .onGeometryChange(for: CGRect.self) {
          $0.frame(in: .global)
        } action: {
          screen = $0
        }
        .background(Look.photo)
        .ignoresSafeArea()
      if let edit = photo.edit {
        VStack(alignment: .trailing, spacing: 0) {
          EditTopBar(photo: photo, edit: edit, close: finish)
            .opacity(photo.isDragging ? 0 : 1)
            .onGeometryChange(for: CGRect.self) {
              $0.frame(in: .global)
            } action: {
              topBar = $0
            }
          if showsSpeed { SpeedLabel().padding(.top, 4) }
          Spacer(minLength: 0)
          AdjustPanel(photo: photo, adjustments: edit.adjustments)
            .frame(maxWidth: isSideways ? 340 : .infinity)
            .onGeometryChange(for: CGRect.self) {
              $0.frame(in: .global)
            } action: {
              panel = $0
            }
        }
        .opacity(showsControls ? 1 : 0)
        .animation(Animation.look(reducesMotion: reducesMotion), value: photo.isDragging)
      }
    }
    .saveProblemAlert()
    .onChange(of: photo.isDragging && showsSpeed) { _, isMeasuring in
      isMeasuring ? speed.start() : speed.stop()
    }
    .onAppear {
      withAnimation(Animation.look(reducesMotion: reducesMotion)) { showsControls = true }
    }
    // A sync brought an edit that this app cannot change.
    .onChange(of: photo.edit == nil) { if photo.edit == nil { close() } }
  }

  /// What the controls take of the screen.
  private var room: EdgeInsets {
    EdgeInsets(
      top: max(topBar.maxY + 8, 0),
      leading: 0,
      bottom: isSideways ? 0 : max(screen.maxY - panel.minY + 8, 0),
      trailing: isSideways ? max(screen.maxX - panel.minX, 0) : 0
    )
  }

  private func finish() {
    withAnimation(Animation.look(reducesMotion: reducesMotion)) {
      showsControls = false
    } completion: {
      close()
    }
  }
}
