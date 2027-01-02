import RohditorKit
import RohditorPhone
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
  @State private var tool = EditTool.adjust(.light)

  /// Of its own for each time that the user crops. `nil` before the first.
  @State private var cropTool: CropTool?

  /// The places of everything on the screen, to know where there is room for the photo.
  @State private var screen = CGRect.zero
  @State private var topBar = CGRect.zero
  @State private var panelFrame = CGRect.zero

  /// Whether the phone is on its side, with the controls beside the photo.
  private var isSideways: Bool { height == .compact }

  var body: some View {
    ZStack {
      shownPhoto
        .animation(Animation.look(reducesMotion: reducesMotion), value: isUncropped)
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
          panel(edit)
            // Before the space above it.
            .layoutPriority(1)
            .frame(maxWidth: isSideways ? 340 : .infinity)
            .onGeometryChange(for: CGRect.self) {
              $0.frame(in: .global)
            } action: {
              panelFrame = $0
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
    .onChange(of: tool) { old, tool in
      // The sections of the adjustments show the photo in the same way.
      guard old == .crop || tool == .crop else { return }
      if tool == .crop { cropTool = CropTool(photo: photo) }
      photo.renderer.isZoomed = false
      photo.renderer.showsUncropped = tool == .crop
    }
    .onDisappear { photo.renderer.showsUncropped = false }
    .onAppear {
      withAnimation(Animation.look(reducesMotion: reducesMotion)) { showsControls = true }
    }
    // A sync brought an edit that this app cannot change.
    .onChange(of: photo.edit == nil) { if photo.edit == nil { close() } }
  }

  private var isUncropped: Bool { photo.renderer.picture?.isUncropped == true }

  /// All of the photo with the crop frame as soon as it is rendered, and until the cropped one is.
  @ViewBuilder private var shownPhoto: some View {
    if isUncropped, let picture = photo.renderer.picture, let cropTool, let crop = photo.crop {
      CropView(picture: picture, crop: crop, tool: cropTool, isDragging: photo.isDragging)
        .allowsHitTesting(tool == .crop)
        .transition(.opacity)
    } else {
      PhotoView(photo: photo.photo, viewed: photo, isOpen: true)
        .transition(.opacity)
    }
  }

  private func panel(_ edit: EditState) -> some View {
    VStack(spacing: 10) {
      switch tool {
      case .adjust(let section):
        AdjustPanel(
          photo: photo,
          adjustments: edit.adjustments,
          blackAndWhite: edit.blackAndWhite,
          section: section
        )
      case .crop:
        if let cropTool, let crop = photo.crop {
          CropPanel(tool: cropTool, crop: crop, isDragging: photo.isDragging)
        }
      }
      EditToolPicker(tool: $tool)
        .opacity(photo.isDragging ? 0 : 1)
        .padding(.bottom, isSideways ? 0 : 8)
    }
  }

  /// What the controls take of the screen.
  private var room: EdgeInsets {
    EdgeInsets(
      top: max(topBar.maxY + 8, 0),
      leading: 0,
      bottom: isSideways ? 0 : max(screen.maxY - panelFrame.minY + 8, 0),
      trailing: isSideways ? max(screen.maxX - panelFrame.minX, 0) : 0
    )
  }

  private func finish() {
    // The viewer shows the cropped photo.
    photo.renderer.showsUncropped = false
    withAnimation(Animation.look(reducesMotion: reducesMotion)) {
      showsControls = false
    } completion: {
      close()
    }
  }
}
