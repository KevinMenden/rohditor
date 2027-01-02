import Observation
import RohditorPhone

/// One photo of the viewer: it is loaded, rendered, edited and saved.
///
/// Its smart preview is in memory for as long as this object is. A change is saved as soon as it is made.
/// When a sync brings another edit of the photo, ``refresh()`` shows that one.
@MainActor
@Observable
public final class ViewedPhoto: Identifiable {
  /// The photo as it was read last.
  public private(set) var photo: Photo

  /// What can be changed. `nil` until the photo is loaded, and when its edit is locked.
  public private(set) var edit: EditState?

  /// The crop, `nil` when ``edit`` is.
  public private(set) var crop: CropState?

  /// What the user should know about the photo.
  public private(set) var notices: [ViewerNotice] = []

  /// Whether an adjustment or the crop is being dragged.
  public private(set) var isDragging = false

  public let renderer: PhotoRenderer

  public nonisolated let id: PhotoID

  private let writer: SidecarWriter
  private let files: PhotoFiles
  private var source: (any OpenPhotoProtocol)?
  private var loadError: String?

  /// The LUT that the last change, a paste, had to leave out.
  private var leftOutLut: String?

  /// Whether the other version was asked for and is not open yet.
  private var isSwitching = false

  /// Counts the changes to the edit.
  @ObservationIgnored private var revision = 0
  @ObservationIgnored private var loading: Task<Void, Never>?
  @ObservationIgnored private var refreshing: Task<Void, Never>?
  @ObservationIgnored private var isPreviewKept = false

  init(_ photo: Photo, screen: PixelSize, writer: SidecarWriter, files: PhotoFiles) {
    self.photo = photo
    id = photo.id
    renderer = PhotoRenderer(screen: screen)
    self.writer = writer
    self.files = files
  }

  /// Why the photo cannot be shown, as text to show.
  public var error: String? {
    if source == nil, let explanation = PhotoNotice(photo)?.explanation { return explanation }
    return loadError ?? renderer.error
  }

  /// Width by height, as far as it is known.
  public var aspectRatio: Double? {
    guard let source else { return photo.aspectRatio }
    return Double(source.width()) / Double(source.height())
  }

  /// Whether one of the versions can be chosen: only when the one on disk is on the screen.
  public var canChooseVersion: Bool { !isSwitching && renderer.isCurrent && error == nil }

  /// Whether the edit changes how the photo looks, so that there is something to copy.
  public var canCopyEdit: Bool { edit != nil && source?.hasLook() == true }

  // MARK: - Loading

  /// Load the photo and begin to render it, unless that is done or its smart preview is not here.
  func load() async {
    // One after the other, so that the second one finds it done and takes no memory.
    let load = Task { [loading] in
      await loading?.value
      await openIfNeeded()
    }
    loading = load
    await load.value
  }

  private func openIfNeeded() async {
    guard source == nil, loadError == nil else { return }
    await writer.finish()
    // The list of photos may be from before the last sync or edit.
    update(await read())
    guard photo.hasSmartPreview else { return }
    let (files, photo) = (files, photo)
    do {
      let source = try await RustQueue.run { try files.open(photo) }
      if self.source == nil { show(source) }
    } catch {
      loadError = errorText(error)
    }
  }

  /// Download the smart preview if it is not here, and note that it is used, so that it is kept longer
  /// than those of photos that are not looked at.
  func keepPreview(with sync: PhotoSync) async {
    guard !isPreviewKept else { return }
    isPreviewKept = true
    loadError = nil
    do {
      try await sync.fetchPreview(of: photo)
      if source == nil { update(await read()) }
    } catch {
      loadError = errorText(error)
      // Try again when the user comes back to it.
      isPreviewKept = false
    }
  }

  /// Show the photo as it is on disk now. A change that the user makes meanwhile goes first: saving it
  /// keeps the other edit as a snapshot.
  func refresh() async {
    // One after the other, so that the last one shows what is on disk.
    let refresh = Task { [refreshing] in
      await refreshing?.value
      await reopenIfOutdated()
    }
    refreshing = refresh
    await refresh.value
  }

  private func reopenIfOutdated() async {
    await writer.finish()
    let revision = revision
    let photo = await read()
    guard revision == self.revision else { return }
    let isMissing = !self.photo.hasSmartPreview
    update(photo)
    guard let source else {
      // A sync brought what a download could not.
      if photo.hasSmartPreview, isMissing { loadError = nil }
      return
    }
    updateNotices()
    do {
      let files = files
      let new = try await RustQueue.run { source.isOutdated() ? try files.open(photo) : nil }
      // A slider that is held still has a value that only the old one knows, in the same revision.
      if let new, revision == self.revision, !isDragging { show(new) }
    } catch {
      Log.failure("opening a photo again", error)
      // What is on the screen may not be what is on disk, so do not let the user keep it.
      if isSwitching { loadError = errorText(error) }
    }
  }

  private func update(_ photo: Photo) {
    // Reading a photo does not tell whether the cloud has its smart preview.
    if self.photo.smartPreview == .inCloud, photo.smartPreview == .missing { return }
    self.photo = photo
  }

  private func read() async -> Photo {
    let (files, photo) = (files, photo)
    return await RustQueue.run { files.read(photo) }
  }

  private func show(_ source: any OpenPhotoProtocol) {
    self.source = source
    loadError = nil
    leftOutLut = nil
    updateEdit()
    updateNotices()
    renderer.show(source)
  }

  private func updateEdit() {
    edit = source.flatMap { $0.editLock() == nil ? $0.editState() : nil }
    crop = edit == nil ? nil : source?.cropState()
  }

  private func updateNotices() {
    guard let source else { return }
    notices = ViewerNotice.all(
      of: photo,
      lock: source.editLock(),
      missingLut: source.missingLut(),
      leftOutLut: leftOutLut
    )
  }

  // MARK: - Editing

  /// Show `value` while the slider is dragged. ``finishDrag()`` follows.
  public func drag(_ adjustment: Adjustment, to value: Double) {
    change(isDragging: true) { $0.dragAdjustment(adjustment: adjustment, value: value) }
  }

  public func finishDrag() {
    if isDragging { change { $0.finishDrag() } }
  }

  /// As one undo step.
  public func reset(_ adjustments: [Adjustment]) {
    change { $0.resetAdjustments(adjustments: adjustments) }
  }

  public func resetAll() {
    change { $0.resetAllAdjustments() }
  }

  /// Set the light to what suits the photo, as one undo step.
  public func autoTone() async {
    guard let source, edit != nil else { return }
    // Already now, as for a paste.
    revision += 1
    var isChanged = false
    do {
      // It renders the photo to measure it.
      isChanged = try await RustQueue.run { try source.autoTone() }
    } catch {
      Log.failure("setting the light", error)
    }
    // A refresh that ran meanwhile gave way to this.
    guard isChanged else { return await refresh() }
    guard source === self.source else { return }
    // A slider may be dragged already.
    changed(source, isDragging: isDragging)
  }

  public func setBlackAndWhite(_ enabled: Bool) {
    change { $0.setBlackAndWhite(enabled: enabled) }
  }

  /// Crop the photo to `rect`, as far as it goes, while a finger drags the frame. ``finishDrag()`` follows.
  /// With `moveTogether` all edges stop once one of them has to.
  func dragCrop(to rect: CropRect, moveTogether: Bool) {
    change(isDragging: true) { $0.dragCrop(rect: rect, moveTogether: moveTogether) }
  }

  /// Crop the photo to `rect`, moved inside the photo, and with the same aspect only as large as that.
  func setCrop(_ rect: CropRect) {
    change { $0.setCrop(rect: rect) }
  }

  /// Turn the photo by so many degrees clockwise while the dial turns. ``finishDrag()`` follows.
  func dragStraighten(to degrees: Double) {
    change(isDragging: true) { $0.dragStraighten(degrees: degrees) }
  }

  func rotateCounterclockwise() {
    change { $0.rotateCounterclockwise() }
  }

  func mirror() {
    change { $0.mirror() }
  }

  /// Show all of the photo as the camera took it.
  func resetCrop() {
    change { $0.resetCrop() }
  }

  public func undo() {
    change { $0.undo() }
  }

  public func redo() {
    change { $0.redo() }
  }

  func copyEdit() -> CopiedEdit? {
    canCopyEdit ? source?.copyEdit() : nil
  }

  /// Give the photo the look of `copied`, as one undo step.
  public func paste(_ copied: CopiedEdit) async {
    guard let source, edit != nil else { return }
    // Already now, so that a sync that is looked at meanwhile does not replace the photo.
    revision += 1
    // It may read a LUT.
    let leftOutLut = await RustQueue.run { source.paste(edit: copied) }
    // Another edit came just before. That one stays.
    guard source === self.source else { return }
    changed(source, leftOutLut: leftOutLut)
  }

  /// Make a change and show it. It is saved unless more follows.
  private func change(isDragging: Bool = false, _ change: (any OpenPhotoProtocol) -> Void) {
    guard let source, let edit, let crop else { return }
    change(source)
    changed(source, isDragging: isDragging, before: (edit, crop))
  }

  private func changed(
    _ source: any OpenPhotoProtocol,
    isDragging: Bool = false,
    leftOutLut: String? = nil,
    before: (edit: EditState, crop: CropState)? = nil
  ) {
    revision += 1
    self.isDragging = isDragging
    self.leftOutLut = leftOutLut
    updateEdit()
    // A paste or its undo changes the LUT.
    if !isDragging { updateNotices() }
    if !renderer.showsUncropped || !looksTheSameUncropped(as: before) {
      renderer.editChanged(isDragging: isDragging)
    } else if !isDragging {
      renderer.dragEnded()
    }
    if !isDragging { writer.write { try source.save() } }
  }

  /// Whether all of the photo looks as it did `before`, so that only its crop changed.
  private func looksTheSameUncropped(as before: (edit: EditState, crop: CropState)?) -> Bool {
    guard let before, let edit, let crop else { return false }
    return edit.adjustments == before.edit.adjustments
      && edit.blackAndWhite == before.edit.blackAndWhite
      && crop.looksTheSameUncropped(as: before.crop)
  }

  // MARK: - Versions

  /// Show the other version of the edit in place of this one.
  public func useOtherVersion() async {
    let (files, photo) = (files, photo)
    isSwitching = true
    writer.write { try files.useOther(photo) }
    await refresh()
    isSwitching = false
  }

  /// Delete the other versions of the edit, unless something changed on disk that the user has not seen.
  public func keepThisVersion() async {
    guard let source else { return }
    let others = photo.otherVersions
    writer.write { try source.keepThisVersion(otherVersions: others) }
    await refresh()
  }
}
