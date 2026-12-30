import RohditorKit
import RohditorPhone
import SwiftUI

/// Photos of a folder, and which of them was opened.
struct OpenedPhoto: Hashable {
  let photos: [Photo]
  let index: Int

  /// Quick, unlike one of all photos.
  func hash(into hasher: inout Hasher) {
    hasher.combine(photos[index].id)
  }
}

/// Shows one photo of a folder with its edits. A swipe or the filmstrip goes to the others, a tap hides
/// everything but the photo, and holding it shows the photo without its edits.
///
/// The photo grows out of its tile in the library, and goes back into that of the photo that is open
/// then, also with a swipe down.
struct ViewerPage: View {
  let tiles: Namespace.ID

  /// The open photo, for the library to scroll to its tile.
  @Binding var shown: PhotoID?
  @Binding var isEditing: Bool

  @Environment(PhotoSync.self) private var sync
  @Environment(SidecarWriter.self) private var writer
  @Environment(\.displayScale) private var displayScale
  @Environment(\.verticalSizeClass) private var height
  @Environment(\.accessibilityReduceMotion) private var reducesMotion
  @State private var viewer: PhotoViewer
  @State private var progress: PagerProgress
  @State private var showsBars = true
  @State private var share: ShareJob?

  init(
    viewer: @autoclosure () -> PhotoViewer,
    tiles: Namespace.ID,
    shown: Binding<PhotoID?>,
    isEditing: Binding<Bool>
  ) {
    let viewer = viewer()
    _viewer = State(initialValue: viewer)
    _progress = State(initialValue: PagerProgress(Double(viewer.index)))
    self.tiles = tiles
    _shown = shown
    _isEditing = isEditing
  }

  var body: some View {
    ZStack(alignment: .bottom) {
      PhotoPager(viewer: viewer, progress: progress, isCovered: isEditing) {
        withAnimation(Animation.look(reducesMotion: reducesMotion)) { showsBars.toggle() }
      }
      .onGeometryChange(for: CGSize.self) {
        $0.size
      } action: {
        viewer.screen = PixelSize(width: $0.width * displayScale, height: $0.height * displayScale)
      }
      .background(Look.photo)
      .ignoresSafeArea()
      if showsBars { bottom.transition(.opacity) }
    }
    .navigationTitle(viewer.open.photo.name)
    .navigationSubtitle("\(viewer.index + 1) of \(viewer.photos.count)")
    .navigationBarTitleDisplayMode(.inline)
    .toolbar {
      ToolbarItem(placement: .topBarTrailing) { EditMenu(viewer: viewer) }
      ToolbarItem(placement: .bottomBar) {
        Button("Share", systemImage: "square.and.arrow.up") {
          share = ShareJob(photos: [viewer.open.photo], sync: sync, writer: writer)
        }
        .disabled(!viewer.open.photo.canOpen)
      }
      ToolbarSpacer(.flexible, placement: .bottomBar)
      ToolbarItem(placement: .bottomBar) {
        Button("Edit", systemImage: "slider.horizontal.3") {
          withoutAnimation { isEditing = true }
        }
        .disabled(viewer.open.edit == nil)
      }
    }
    .toolbarVisibility(showsBars ? .visible : .hidden, for: .navigationBar, .bottomBar)
    .statusBarHidden(!showsBars)
    .persistentSystemOverlays(showsBars ? .automatic : .hidden)
    .navigationTransition(.zoom(sourceID: viewer.open.id, in: tiles))
    .fullScreenCover(isPresented: $isEditing, onDismiss: viewer.reportChanges) {
      EditPage(photo: viewer.open) { withoutAnimation { isEditing = false } }
    }
    .shareSheet(for: $share)
    .task { await viewer.follow() }
    .onChange(of: viewer.index, initial: true) { shown = viewer.open.id }
    .onDisappear { viewer.reportChanges() }
    .onReceive(
      NotificationCenter.default.publisher(for: UIApplication.didReceiveMemoryWarningNotification)
    ) { _ in
      viewer.freeMemory()
    }
  }

  /// What there is to know about the open photo, and the way to the others. On its side the phone has no
  /// room for that.
  private var bottom: some View {
    VStack(spacing: 12) {
      NoticeList(photo: viewer.open)
      if height == .regular, viewer.photos.count > 1 {
        Filmstrip(viewer: viewer, progress: progress)
      }
    }
    .padding(.bottom, 8)
  }
}
