import 'dart:ui';

import 'package:material_ui/material_ui.dart';

import '../look/app_theme.dart';
import '../look/glass.dart';
import '../look/round_button.dart';

const _barHeight = 52.0;
const _largeHeight = 100.0;
const _smallTitle = 18.0;
const _largeTitle = 34.0;

/// How high the header is below the status bar before the library is scrolled.
double libraryHeaderHeight(BuildContext context) =>
    MediaQuery.paddingOf(context).top + _largeHeight;

/// The large title of the library, which shrinks into a bar when the library is scrolled. The photos
/// shine through that bar.
class LibraryHeader extends StatelessWidget {
  const LibraryHeader({
    super.key,
    required this.status,
    required this.cloudIcon,
    required this.onOpenCloud,
  });

  /// The line below the title.
  final String status;

  /// How the sync is going, as an icon.
  final IconData cloudIcon;
  final VoidCallback onOpenCloud;

  @override
  Widget build(BuildContext context) {
    final padding = MediaQuery.paddingOf(context);
    return SliverPersistentHeader(
      pinned: true,
      delegate: _HeaderDelegate(
        padding: EdgeInsets.only(
          left: padding.left + 16,
          top: padding.top,
          right: padding.right + 16,
        ),
        status: status,
        cloudIcon: cloudIcon,
        onOpenCloud: onOpenCloud,
      ),
    );
  }
}

class _HeaderDelegate extends SliverPersistentHeaderDelegate {
  const _HeaderDelegate({
    required this.padding,
    required this.status,
    required this.cloudIcon,
    required this.onOpenCloud,
  });

  final EdgeInsets padding;
  final String status;
  final IconData cloudIcon;
  final VoidCallback onOpenCloud;

  @override
  double get maxExtent => padding.top + _largeHeight;

  @override
  double get minExtent => padding.top + _barHeight;

  @override
  Widget build(BuildContext context, double shrinkOffset, bool _) {
    // From 0 for the large title to 1 for the bar.
    final shrunk = (shrinkOffset / (maxExtent - minExtent)).clamp(0.0, 1.0);
    return Glass(
      color: AppColors.page,
      opacity: 0.7 * shrunk,
      child: Padding(
        padding: padding,
        // The header has a fixed height, so its text can only grow a little.
        child: MediaQuery.withClampedTextScaling(
          maxScaleFactor: 1.2,
          child: Row(
            children: [
              Expanded(child: _title(shrunk)),
              const SizedBox(width: 12),
              RoundButton(
                icon: Icon(cloudIcon),
                tooltip: 'OneDrive',
                onPressed: onOpenCloud,
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _title(double shrunk) {
    return Column(
      mainAxisAlignment: MainAxisAlignment.center,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Semantics(
          header: true,
          child: Text(
            'Library',
            maxLines: 1,
            style: TextStyle(
              fontSize: lerpDouble(_largeTitle, _smallTitle, shrunk),
              fontWeight: FontWeight.w700,
              letterSpacing: -0.4,
              height: 1.2,
            ),
          ),
        ),
        // Gone half way, and its space with the rest of the way.
        ClipRect(
          child: Align(
            alignment: Alignment.topLeft,
            heightFactor: 1 - shrunk,
            child: Opacity(
              opacity: (1 - 2 * shrunk).clamp(0, 1),
              child: Text(
                status,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: const TextStyle(
                  fontSize: 14,
                  color: AppColors.secondaryText,
                ),
              ),
            ),
          ),
        ),
      ],
    );
  }

  @override
  bool shouldRebuild(_HeaderDelegate old) =>
      old.padding != padding ||
      old.status != status ||
      old.cloudIcon != cloudIcon;
}
