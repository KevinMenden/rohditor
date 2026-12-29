import Foundation
import RohditorPhone

extension PhotoSync {
  /// How far the sync is, in a few words.
  public var summary: String {
    if isSyncing { return "Syncing…" }
    switch status?.pending.count ?? 0 {
    case 0: return error == nil ? lastSyncText : "Could not sync"
    case 1: return "1 photo waiting to sync"
    case let count: return "\(count) photos waiting to sync"
    }
  }

  /// When the last sync was.
  public var lastSyncText: String {
    guard let seconds = status?.lastSuccess else { return "Not synced yet" }
    return syncedText(at: Date(timeIntervalSince1970: TimeInterval(seconds)), now: Date())
  }
}

extension BackgroundSync {
  /// How often iOS ran the regular sync, for the user to see whether it does.
  public var summary: String {
    switch runs.count {
    case 0: "No background sync in the last 24 hours"
    case 1: "Background sync: once in the last 24 hours"
    case let count: "Background sync: \(count) times in the last 24 hours"
    }
  }
}

/// The time if `date` is today, or else the date.
func syncedText(at date: Date, now: Date, calendar: Calendar = .current) -> String {
  let text =
    calendar.isDate(date, inSameDayAs: now)
    ? date.formatted(date: .omitted, time: .shortened)
    : date.formatted(date: .abbreviated, time: .omitted)
  return "Last synced \(text)"
}

extension SkippedSidecar {
  /// Why it was not synced.
  public var explanation: String {
    switch reason {
    case .damagedInCloud: "The file in OneDrive cannot be read"
    case .damagedHere: "The file on this phone cannot be read"
    case .tooManyChanges: "Another device keeps changing it. The next sync tries again."
    }
  }
}
