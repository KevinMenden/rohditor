import 'dart:ui';

import 'package:material_ui/material_ui.dart';

import '../look/app_theme.dart';
import '../look/glass.dart';

const _barHeight = 52.0;
const _largeHeight = 100.0;
const _smallTitle = 18.0;
const _largeTitle = 34.0;

/// How high the header is below the status bar before the library is scrolled.
double libraryHeaderHeight(BuildContext context) =>
    MediaQuery.paddingOf(context).top + _largeHeight;

/// How high it still is after that.
double libraryBarHeight(BuildContext context) =>
    MediaQuery.paddingOf(context).top + _barHeight;

/// The large title of the library, which shrinks into a bar when the library is scrolled. The photos
/// shine through that bar. While photos are selected, their number is the title.
class LibraryHeader extends StatelessWidget {
  const LibraryHeader({
    super.key,
    required this.title,
    required this.status,
    required this.actions,
    this.leading,
  });

  /// The button before the title.
  final Widget? leading;
  final String title;

  /// The line below the title.
  final String status;

  /// The buttons at the end.
  final List<Widget> actions;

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
        title: title,
        status: status,
        actions: actions,
        leading: leading,
      ),
    );
  }
}

class _HeaderDelegate extends SliverPersistentHeaderDelegate {
  const _HeaderDelegate({
    required this.padding,
    required this.title,
    required this.status,
    required this.actions,
    required this.leading,
  });

  final EdgeInsets padding;
  final String title;
  final String status;
  final List<Widget> actions;
  final Widget? leading;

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
              if (leading case final leading?) ...[
                leading,
                const SizedBox(width: 12),
              ],
              Expanded(child: _title(shrunk)),
              for (final action in actions) ...[
                const SizedBox(width: 12),
                action,
              ],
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
            title,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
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
      old.title != title ||
      old.status != status ||
      old.actions != actions ||
      old.leading != leading;
}
