import SwiftUI

/// Draws the crop frame over the photo with its corners, and everything outside darker. While a finger
/// drags it, lines divide it into thirds.
struct CropFrame: View {
  let frame: CGRect
  let isDragging: Bool

  private static let cornerLength = 20.0
  private static let cornerWidth = 4.0

  var body: some View {
    Canvas { canvas, size in
      // The corners reach that far beyond the photo.
      canvas.translateBy(x: Self.cornerWidth, y: Self.cornerWidth)
      let photo = CGSize(
        width: size.width - 2 * Self.cornerWidth,
        height: size.height - 2 * Self.cornerWidth
      )
      var outside = Path(CGRect(origin: .zero, size: photo))
      outside.addRect(frame)
      canvas.fill(
        outside,
        with: .color(.black.opacity(isDragging ? 0.5 : 0.65)),
        style: FillStyle(eoFill: true)
      )
      if isDragging {
        canvas.stroke(thirds, with: .color(Look.text.opacity(0.6)), lineWidth: 0.5)
      }
      canvas.stroke(Path(frame), with: .color(Look.text), lineWidth: 1)
      // Outside the frame, so that they hide nothing of the photo.
      canvas.stroke(
        corners,
        with: .color(Look.text),
        style: StrokeStyle(lineWidth: Self.cornerWidth, lineJoin: .miter)
      )
    }
    .padding(-Self.cornerWidth)
    .allowsHitTesting(false)
    .accessibilityHidden(true)
  }

  private var thirds: Path {
    Path { path in
      for third in [1.0 / 3, 2.0 / 3] {
        let x = frame.minX + frame.width * third
        path.move(to: CGPoint(x: x, y: frame.minY))
        path.addLine(to: CGPoint(x: x, y: frame.maxY))
        let y = frame.minY + frame.height * third
        path.move(to: CGPoint(x: frame.minX, y: y))
        path.addLine(to: CGPoint(x: frame.maxX, y: y))
      }
    }
  }

  private var corners: Path {
    let edge = frame.insetBy(dx: -Self.cornerWidth / 2, dy: -Self.cornerWidth / 2)
    let (width, height) = (
      min(Self.cornerLength, edge.width / 3), min(Self.cornerLength, edge.height / 3)
    )
    return Path { path in
      for (x, inX) in [(edge.minX, width), (edge.maxX, -width)] {
        for (y, inY) in [(edge.minY, height), (edge.maxY, -height)] {
          path.move(to: CGPoint(x: x + inX, y: y))
          path.addLine(to: CGPoint(x: x, y: y))
          path.addLine(to: CGPoint(x: x, y: y + inY))
        }
      }
    }
  }
}
