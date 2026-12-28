import 'package:material_ui/material_ui.dart';

import 'library_layout.dart';

/// The tiles of the library where its [layout] has them. Only the visible ones are built.
class PhotoGrid extends StatelessWidget {
  const PhotoGrid({super.key, required this.layout, required this.tile});

  final LibraryLayout layout;

  /// Builds the tile of the photo at an index.
  final Widget Function(int index) tile;

  @override
  Widget build(BuildContext context) {
    final rows = layout.rows;
    return SliverVariedExtentList.builder(
      itemCount: rows.length,
      // Known before the row is built, so that only the visible ones are.
      itemExtentBuilder: (index, _) =>
          index < rows.length ? rows[index].height + photoGap : null,
      itemBuilder: (_, index) {
        final row = rows[index];
        return Padding(
          padding: const EdgeInsets.only(bottom: photoGap),
          child: Row(
            spacing: photoGap,
            children: [
              for (final (place, width) in row.widths.indexed)
                // By its share of the row, since rounding may make them a hair too wide together.
                Flexible(
                  flex: (width * 100).round(),
                  child: SizedBox(
                    width: width,
                    height: row.height,
                    child: tile(row.first + place),
                  ),
                ),
            ],
          ),
        );
      },
    );
  }
}
