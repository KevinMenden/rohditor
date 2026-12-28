import 'dart:math';
import 'dart:ui';

import '../src/rust/api.dart';
import 'photo_rows.dart';

/// The space between photos, in a row and between rows.
const photoGap = 3.0;

/// About how high the rows are.
const _rowHeight = 130.0;

/// For a photo whose shape is not known yet, because its smart preview is not here.
const _usualAspectRatio = 3 / 2;

/// Where each photo of the library is. It is known without the tiles, of which only the visible ones
/// are built.
class LibraryLayout {
  LibraryLayout(List<Photo> photos, double width)
    : rows = photoRows(
        aspectRatios: [
          for (final photo in photos) photo.aspectRatio ?? _usualAspectRatio,
        ],
        width: width,
        targetHeight: _rowHeight,
        gap: photoGap,
      );

  final List<PhotoRow> rows;

  /// How high all rows are together.
  double get height => rows.fold(0, (sum, row) => sum + row.height + photoGap);

  /// The place of the tile at [index], from the top left of the first one.
  Rect tile(int index) {
    var top = 0.0;
    for (final row in rows) {
      final place = index - row.first;
      if (place < row.widths.length) {
        final left = row.widths
            .take(place)
            .fold(0.0, (sum, width) => sum + width + photoGap);
        return Rect.fromLTWH(left, top, row.widths[place], row.height);
      }
      top += row.height + photoGap;
    }
    throw RangeError.index(index, rows);
  }
}

/// How far to scroll from [offset] so that what lies from [top] to [bottom] is in a view that shows
/// what lies from [viewTop] to [viewBottom] when it is not scrolled. As little as possible, and at
/// most [end].
double scrollToShow({
  required double offset,
  required double top,
  required double bottom,
  required double viewTop,
  required double viewBottom,
  required double end,
}) {
  final latest = top - viewTop;
  final earliest = min(bottom - viewBottom, latest);
  return offset.clamp(earliest, latest).clamp(0, max(0, end)).toDouble();
}
