import RohditorKit
import SwiftUI

extension View {
  /// Prepares the photos of `job` and hands them to the app that the user chooses.
  ///
  /// - Parameter onShared: Called when the user has chosen an app, and not when they changed their mind.
  func shareSheet(for job: Binding<ShareJob?>, onShared: @escaping () -> Void = {}) -> some View {
    sheet(item: job) { job in ShareSheet(job: job, onShared: onShared) }
  }
}

/// How far the photos are, what is wrong with some of them, and then the share sheet of iOS.
private struct ShareSheet: View {
  let job: ShareJob
  let onShared: () -> Void

  @Environment(\.dismiss) private var dismiss

  /// Whether the user knows of the problems.
  @State private var goesOn = false

  var body: some View {
    // Not a `Group`: that would start the task again for each of the views.
    ZStack {
      if let result = job.result {
        if !result.files.isEmpty, goesOn || result.problems.isEmpty {
          ActivityView(files: result.files) { isShared in
            if isShared { onShared() }
            dismiss()
          }
          .ignoresSafeArea()
        } else {
          problems(result)
        }
      } else {
        progress
      }
    }
    .presentationDetents([.medium, .large])
    .task { await job.run() }
  }

  private var progress: some View {
    VStack(spacing: 16) {
      ProgressView(value: Double(job.done), total: Double(job.photos.count)) {
        Text(job.photos.count == 1 ? "Preparing the photo" : "Preparing the photos")
      } currentValueLabel: {
        if job.photos.count > 1 { Text("\(job.done) of \(job.photos.count)") }
      }
      .tint(Look.accent)
      Button("Cancel") { dismiss() }
        .buttonStyle(.glass)
        .controlSize(.large)
    }
    .padding(Look.margin * 2)
    .frame(maxHeight: .infinity)
  }

  private func problems(_ result: PreparedPhotos) -> some View {
    NavigationStack {
      List(result.problems, id: \.self) { problem in
        VStack(alignment: .leading, spacing: 4) {
          Text(problem.photo)
          Text(problem.reason).font(.footnote).foregroundStyle(Look.secondaryText)
        }
        .accessibilityElement(children: .combine)
      }
      .safeAreaBar(edge: .bottom) {
        if !result.files.isEmpty {
          Button(result.shareText) { goesOn = true }
            .mainAction()
            .padding()
        }
      }
      .navigationTitle(result.title)
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          Button("Close", systemImage: "xmark") { dismiss() }
        }
      }
    }
  }
}

/// The share sheet of iOS. SwiftUI's `ShareLink` does not tell whether an app was chosen.
private struct ActivityView: UIViewControllerRepresentable {
  let files: [URL]
  let onEnd: (_ isShared: Bool) -> Void

  func makeUIViewController(context: Context) -> UIActivityViewController {
    let controller = UIActivityViewController(activityItems: files, applicationActivities: nil)
    controller.completionWithItemsHandler = { app, isCompleted, _, _ in
      // Who backs out of an app can still choose another one. Without an app, the sheet was closed.
      if isCompleted || app == nil { onEnd(isCompleted) }
    }
    return controller
  }

  func updateUIViewController(_ controller: UIActivityViewController, context: Context) {}
}
