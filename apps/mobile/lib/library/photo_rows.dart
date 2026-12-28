/// Photos next to each other in the library, all as high as the row.
class PhotoRow {
  const PhotoRow({
    required this.first,
    required this.widths,
    required this.height,
  });

  /// The index of its first photo.
  final int first;
  final List<double> widths;
  final double height;
}

/// Lay out photos with these [aspectRatios] (width by height) in rows that are [width] wide with
/// [gap] between the photos, so that every photo is shown whole.
///
/// A row takes photos until it would be lower than [targetHeight] at the full width. The last one
/// gets no higher than that, so it may end before the right edge.
List<PhotoRow> photoRows({
  required List<double> aspectRatios,
  required double width,
  required double targetHeight,
  required double gap,
}) {
  final rows = <PhotoRow>[];
  var first = 0;
  var sum = 0.0;

  void finish(int end, double height) {
    rows.add(
      PhotoRow(
        first: first,
        widths: [
          for (final aspect in aspectRatios.getRange(first, end))
            aspect * height,
        ],
        height: height,
      ),
    );
    first = end;
    sum = 0;
  }

  // The height at which `count` photos whose ratios add up to `sum` fill the width.
  double filling(int count, double sum) => (width - gap * (count - 1)) / sum;

  for (var index = 0; index < aspectRatios.length; index++) {
    final aspect = aspectRatios[index];
    final before = index - first;
    final height = filling(before + 1, sum + aspect);
    if (height > targetHeight) {
      sum += aspect;
      continue;
    }
    // End the row before or after this photo, whichever comes closer to the target. A panorama
    // then does not press the photos before it flat.
    if (before > 0 &&
        filling(before, sum) / targetHeight < targetHeight / height) {
      finish(index, filling(before, sum));
      sum = aspect;
      if (filling(1, aspect) <= targetHeight) {
        finish(index + 1, filling(1, aspect));
      }
    } else {
      finish(index + 1, height);
    }
  }
  if (first < aspectRatios.length) finish(aspectRatios.length, targetHeight);
  return rows;
}
