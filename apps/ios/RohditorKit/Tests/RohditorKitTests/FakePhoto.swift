import Foundation
import RohditorPhone
import Synchronization

@testable import RohditorKit

/// The files of a few photos, whose edit is an exposure, a crop and an angle. Only the exposure is saved.
final class FakeFiles: Sendable {
  struct State {
    var exposure = 0.0
    var otherExposure = 1.0
    var otherVersions: UInt32 = 0
    var smartPreview = SmartPreviewStatus.current
    var lock: EditLock?
    var isBroken = false
    /// The LUT that a paste has to leave out.
    var leftOutLut: String?
    /// The photos that got an edit while they were not open.
    var pasted: [String] = []
    var isEditedSince = false
    /// The photos that were loaded, in this order.
    var opened: [String] = []
    /// What was rendered, in this order.
    var renders: [Render] = []
  }

  struct Render: Equatable {
    let exposure: Double
    let longEdge: UInt32
    var isUncropped = false
  }

  struct Broken: LocalizedError {
    var errorDescription: String? { "broken" }
  }

  let state = Mutex(State())

  /// Renders wait while a test holds this.
  let renderGate = NSLock()

  subscript<Value: Sendable>(key: WritableKeyPath<State, Value> & Sendable) -> Value {
    get { state.withLock { $0[keyPath: key] } }
    set { state.withLock { $0[keyPath: key] = newValue } }
  }

  var files: PhotoFiles {
    PhotoFiles(
      read: { photo in
        self.state.withLock {
          .test(photo.rawFile, $0.smartPreview, otherVersions: $0.otherVersions)
        }
      },
      open: { photo in
        self.state.withLock { $0.opened.append(photo.rawFile) }
        return try self.state.withLock {
          if $0.isBroken { throw Broken() }
          return FakePhoto(self, exposure: $0.exposure, lock: $0.lock)
        }
      },
      useOther: { _ in self.state.withLock { swap(&$0.exposure, &$0.otherExposure) } },
      paste: { _, photo in
        try self.state.withLock {
          if $0.isBroken { throw Broken() }
          $0.pasted.append(photo.rawFile)
          return FakePaste(self, leftOutLut: $0.leftOutLut)
        }
      }
    )
  }
}

/// A photo of 2400 by 1600 pixels.
final class FakePhoto: OpenPhotoProtocol {
  private struct Edit {
    var exposure: Double
    var saved: Double
    var undo: [Double] = []
    var crop = CropRect.whole
    var degrees = 0.0
    var isMirrored = false
  }

  private let disk: FakeFiles
  private let lock: EditLock?
  private let edit: Mutex<Edit>

  init(_ disk: FakeFiles, exposure: Double, lock: EditLock?) {
    self.disk = disk
    self.lock = lock
    edit = Mutex(Edit(exposure: exposure, saved: exposure))
  }

  func width() -> UInt32 { edit.withLock { UInt32(2400 * ($0.crop.right - $0.crop.left)) } }
  func height() -> UInt32 { edit.withLock { UInt32(1600 * ($0.crop.bottom - $0.crop.top)) } }
  func editLock() -> EditLock? { lock }
  func missingLut() -> String? { nil }
  func editState() -> EditState {
    edit.withLock {
      EditState(
        adjustments: [.test(value: $0.exposure)],
        canUndo: !$0.undo.isEmpty,
        canRedo: false
      )
    }
  }
  func dragAdjustment(adjustment: Adjustment, value: Double) {
    edit.withLock { $0.exposure = value }
  }
  func finishDrag() { edit.withLock { $0.undo.append($0.saved) } }
  func resetAdjustment(adjustment: Adjustment) { edit.withLock { $0.exposure = 0 } }
  func resetAdjustments() { edit.withLock { $0.exposure = 0 } }
  func cropState() -> CropState {
    edit.withLock {
      CropState(
        rect: $0.crop,
        canvasWidth: 2400,
        canvasHeight: 1600,
        straightenDegrees: $0.degrees,
        orientation: $0.isMirrored ? 2 : 1,
        isCropped: $0.crop != .whole,
        isChanged: $0.crop != .whole || $0.degrees != 0 || $0.isMirrored
      )
    }
  }
  func dragCrop(rect: CropRect, moveTogether: Bool) { edit.withLock { $0.crop = rect } }
  func setCrop(rect: CropRect) { edit.withLock { $0.crop = rect } }
  func dragStraighten(degrees: Double) { edit.withLock { $0.degrees = degrees } }
  func rotateCounterclockwise() {}
  func mirror() { edit.withLock { $0.isMirrored.toggle() } }
  func resetCrop() { edit.withLock { $0.crop = .whole } }
  func undo() { edit.withLock { $0.exposure = $0.undo.popLast() ?? $0.exposure } }
  func redo() {}
  func hasLook() -> Bool { edit.withLock { $0.exposure != 0 } }
  func copyEdit() -> CopiedEdit { CopiedEdit(noHandle: .init()) }
  /// Whatever was copied, it is 3 EV.
  func paste(edit copied: CopiedEdit) -> String? {
    edit.withLock {
      $0.undo.append($0.exposure)
      $0.exposure = 3
    }
    return disk[\.leftOutLut]
  }

  func render(longEdge: UInt32) throws -> RenderedPhoto {
    render(longEdge: longEdge, isUncropped: false)
  }
  func renderUncropped(longEdge: UInt32) throws -> RenderedPhoto {
    render(longEdge: longEdge, isUncropped: true)
  }
  private func render(longEdge: UInt32, isUncropped: Bool) -> RenderedPhoto {
    let exposure = edit.withLock { $0.exposure }
    disk.state.withLock {
      $0.renders.append(
        FakeFiles.Render(exposure: exposure, longEdge: longEdge, isUncropped: isUncropped)
      )
    }
    return disk.renderGate.withLock {
      RenderedPhoto(width: longEdge, height: longEdge * 2 / 3, rgba: Data(), renderMicros: 1)
    }
  }
  func renderBefore(longEdge: UInt32) throws -> RenderedPhoto {
    RenderedPhoto(width: longEdge, height: longEdge * 2 / 3, rgba: Data(), renderMicros: 2)
  }
  func writeJpeg(folder: String) throws -> String { folder }

  func save() throws {
    let exposure = edit.withLock {
      $0.saved = $0.exposure
      return $0.exposure
    }
    disk[\.exposure] = exposure
  }
  func isOutdated() -> Bool { edit.withLock { $0.saved } != disk[\.exposure] }
  func keepThisVersion(otherVersions: UInt32) throws {
    disk.state.withLock { $0.otherVersions -= otherVersions }
  }
}

final class FakePaste: PastedEditProtocol {
  private let disk: FakeFiles
  private let lut: String?

  init(_ disk: FakeFiles, leftOutLut: String?) {
    self.disk = disk
    lut = leftOutLut
  }

  func leftOutLut() -> String? { lut }
  func undo() throws -> Bool { !disk[\.isEditedSince] }
}

extension CropRect {
  static let whole = CropRect(left: 0, top: 0, right: 1, bottom: 1)
}

extension AdjustmentState {
  static func test(
    _ adjustment: Adjustment = .exposure,
    value: Double = 0,
    _ range: ClosedRange<Double> = -5...5,
    neutral: Double = 0,
    initial: Double = 0
  ) -> AdjustmentState {
    AdjustmentState(
      adjustment: adjustment,
      value: value,
      minimum: range.lowerBound,
      maximum: range.upperBound,
      neutral: neutral,
      initial: initial,
      changed: value != initial
    )
  }
}
