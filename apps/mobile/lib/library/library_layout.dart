import 'dart:math';

import 'package:flutter/painting.dart';

import '../src/rust/api.dart';
import 'photo_rows.dart';

/// The space between photos, in a row and between rows.
const photoGap = 3.0;

/// About how high the rows are.
const _rowHeight = 130.0;

/// For a photo whose shape is not known yet, because its smart preview is not here.
const _usualAspectRatio = 3 / 2;

/// How large the tiles of the subfolders are, which are above the photos.
class FolderLayout {
  FolderLayout(this._count, double width)
    : columns = max(2, (width / _largestTile).ceil()) {
    final tiles = width - padding.horizontal - gap * (columns - 1);
    // The cover is as wide as most photos.
    tileHeight = tiles / columns / _usualAspectRatio + textHeight;
  }

  static const gap = 12.0;
  static const padding = EdgeInsets.fromLTRB(16, 4, 16, 16);

  /// The name and the number of photos below the cover.
  static const textHeight = 50.0;
  static const _largestTile = 240.0;

  final int _count;
  final int columns;
  late final double tileHeight;

  /// How high all of it is.
  double get height {
    if (_count == 0) return 0;
    final rows = (_count / columns).ceil();
    return padding.vertical + rows * (tileHeight + gap) - gap;
  }
}

/// Where each photo of a folder in the library is, below its subfolders. It is known without the tiles, of which only the visible ones
/// are built.
class LibraryLayout {
  LibraryLayout(FolderContents contents, double width)
    : folders = FolderLayout(contents.subfolders.length, width),
      rows = photoRows(
        aspectRatios: [
          for (final photo in contents.photos)
            photo.aspectRatio ?? _usualAspectRatio,
        ],
        width: width,
        targetHeight: _rowHeight,
        gap: photoGap,
      );

  final FolderLayout folders;
  final List<PhotoRow> rows;

  /// How high the subfolders and all rows are together.
  double get height =>
      rows.fold(folders.height, (sum, row) => sum + row.height + photoGap);

  /// The place of the photo at [index], from the top left of what is below the header.
  Rect tile(int index) {
    var top = folders.height;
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
