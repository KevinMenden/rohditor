import RohditorKit
import SwiftUI

extension View {
  /// Tells the user when an edit could not be saved, if this is the page on top.
  func saveProblemAlert(isOnTop: Bool = true) -> some View {
    modifier(SaveProblemAlert(isOnTop: isOnTop))
  }
}

private struct SaveProblemAlert: ViewModifier {
  let isOnTop: Bool

  @Environment(SidecarWriter.self) private var writer

  func body(content: Content) -> some View {
    let isPresented = Binding {
      isOnTop && writer.problem != nil
    } set: {
      if !$0 { writer.problem = nil }
    }
    content.alert("Could Not Save the Edit", isPresented: isPresented) {
    } message: {
      Text(writer.problem ?? "")
    }
  }
}
