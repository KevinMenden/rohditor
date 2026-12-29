import SwiftUI

/// Draws the lines of the dial around its value, those between it and the reset value in the accent color,
/// and a dot above the reset value.
struct DialRuler: View {
  /// Between two lines on the screen.
  static let spacing = 10.0

  /// Where the mark is, in lines from the reset value.
  let ticks: Double

  /// The lines that there are.
  let range: ClosedRange<Double>

  var body: some View {
    Canvas { canvas, size in
      drawLines(in: canvas, size)
      drawOrigin(in: canvas, size)
      let mark = CGRect(x: size.width / 2 - 1.5, y: base(size) - 34, width: 3, height: 40)
      canvas.fill(Capsule().path(in: mark), with: .color(Look.accent))
    }
  }

  private func drawLines(in canvas: GraphicsContext, _ size: CGSize) {
    let reach = size.width / 2 / Self.spacing
    let first = Int(max(range.lowerBound - 1e-6, ticks - reach).rounded(.up))
    let last = Int(min(range.upperBound + 1e-6, ticks + reach).rounded(.down))
    guard first <= last else { return }
    for line in first...last {
      let isLong = line.isMultiple(of: 10)
      let isPassed = Double(line) * ticks > 0 && Double(line.magnitude) <= abs(ticks)
      let height = isLong ? 22.0 : line.isMultiple(of: 5) ? 16 : 11
      let x = place(of: Double(line), size)
      let color = (isPassed ? Look.accent : Look.text)
        .opacity(fade(x, size) * (isPassed || isLong ? 0.9 : 0.4))
      let path = Path { path in
        path.move(to: CGPoint(x: x, y: base(size) - height))
        path.addLine(to: CGPoint(x: x, y: base(size)))
      }
      canvas.stroke(path, with: .color(color), style: StrokeStyle(lineWidth: 1.5, lineCap: .round))
    }
  }

  private func drawOrigin(in canvas: GraphicsContext, _ size: CGSize) {
    let x = place(of: 0, size)
    guard (0...size.width).contains(x) else { return }
    let dot = CGRect(x: x - 2.5, y: base(size) - 33.5, width: 5, height: 5)
    canvas.fill(Circle().path(in: dot), with: .color(Look.text.opacity(fade(x, size))))
  }

  private func place(of line: Double, _ size: CGSize) -> Double {
    size.width / 2 + (line - ticks) * Self.spacing
  }

  /// The lower end of the lines.
  private func base(_ size: CGSize) -> Double { size.height - 14 }

  /// Lines fade out towards the edges.
  private func fade(_ x: Double, _ size: CGSize) -> Double {
    let fromMiddle = (x - size.width / 2) / (size.width / 2)
    return max(1 - fromMiddle * fromMiddle, 0)
  }
}
