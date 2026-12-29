import RohditorPhone

/// The photos that are selected in the library, by tapping them or by dragging over them.
public struct PhotoSelection: Equatable, Sendable {
  public private(set) var ids: Set<PhotoID> = []

  /// A finger that drags over photos: from which one, what it does to them, and what was selected before.
  private struct Drag: Equatable {
    let start: Int
    let selects: Bool
    let before: Set<PhotoID>
  }
  private var drag: Drag?

  public init() {}

  public func contains(_ photo: Photo) -> Bool { ids.contains(photo.id) }

  public mutating func toggle(_ photo: Photo) {
    if ids.remove(photo.id) == nil { ids.insert(photo.id) }
  }

  /// A finger is on the photo at `index` of `photos`. All from the first one it touched up to here become
  /// the opposite of what that one was. The finger can go back to leave some as they were.
  public mutating func drag(to index: Int, of photos: [Photo]) {
    let drag =
      drag ?? Drag(start: index, selects: !ids.contains(photos[index].id), before: ids)
    self.drag = drag
    let range = min(drag.start, index)...max(drag.start, index)
    let touched = photos[range.clamped(to: 0...(photos.count - 1))].map(\.id)
    ids = drag.selects ? drag.before.union(touched) : drag.before.subtracting(touched)
  }

  public mutating func endDrag() {
    drag = nil
  }

  /// Those of `photos` that are selected, in their order.
  public func selected(of photos: [Photo]) -> [Photo] { photos.filter(contains) }
}
