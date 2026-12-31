import RohditorKit
import SwiftUI

/// How far a paste to several photos is, then how it went, with a button to undo it.
struct PasteCard: View {
  let job: PasteJob

  @Environment(EditClipboard.self) private var clipboard

  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      HStack {
        Text(job.title).font(.subheadline.weight(.semibold))
        Spacer()
        if job.isPasting {
          Button("Stop", action: job.stop)
        } else {
          Button("Undo") { Task { await clipboard.undoPaste() } }.disabled(!job.canUndo)
          Button("Close", systemImage: "xmark", action: clipboard.closePaste)
            .labelStyle(.iconOnly)
            .disabled(job.isBusy)
        }
      }
      .buttonStyle(.bordered)
      if job.isPasting {
        ProgressView(value: Double(job.done), total: Double(job.photos.count))
          .tint(Look.accent)
          .accessibilityLabel("\(job.done) of \(job.photos.count)")
      } else if !job.problems.isEmpty {
        problems
      }
    }
    .padding(14)
    .background(Look.raised, in: .rect(cornerRadius: 16))
    .padding(.horizontal, Look.margin)
    .padding(.bottom, 8)
  }

  /// As high as its text, but a long list scrolls.
  private var problems: some View {
    ViewThatFits(in: .vertical) {
      problemList
      ScrollView { problemList }
    }
    .frame(maxHeight: 180)
  }

  private var problemList: some View {
    VStack(alignment: .leading, spacing: 8) {
      ForEach(job.problems, id: \.self) { problem in
        VStack(alignment: .leading, spacing: 2) {
          Text(problem.photo).font(.footnote.weight(.semibold))
          Text(problem.reason).font(.footnote).foregroundStyle(Look.secondaryText)
        }
        .accessibilityElement(children: .combine)
      }
    }
    .frame(maxWidth: .infinity, alignment: .leading)
  }
}
