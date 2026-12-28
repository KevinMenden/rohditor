import 'dart:math';

import 'package:material_ui/material_ui.dart';

import '../look/app_theme.dart';
import 'photo_flight.dart';

/// How wide the left edge is from which a swipe goes back on iOS, as on its other pages.
const _edgeWidth = 20.0;

/// The page of the viewer on its black background, which lets the library shine through while the
/// photo flies.
class ViewerFrame extends StatefulWidget {
  const ViewerFrame({
    super.key,
    required this.flight,
    required this.onSwipeBack,
    required this.onSwipeBackEnd,
    required this.child,
  });

  final PhotoFlight flight;

  /// Called with where the finger went down and how far it moved since the last call, while it
  /// swipes from the left edge, since that goes back on iOS. `null` turns that off.
  final void Function(Offset start, Offset delta)? onSwipeBack;

  /// Called with the velocity of the finger at the end of such a swipe.
  final ValueChanged<Offset> onSwipeBackEnd;
  final Widget child;

  @override
  State<ViewerFrame> createState() => _ViewerFrameState();
}

class _ViewerFrameState extends State<ViewerFrame> {
  Offset _start = Offset.zero;

  @override
  Widget build(BuildContext context) {
    final flight = widget.flight;
    return ListenableBuilder(
      listenable: flight,
      builder: (_, page) => Opacity(opacity: flight.opacity, child: page),
      child: Stack(
        children: [
          Positioned.fill(
            child: ListenableBuilder(
              listenable: flight,
              builder: (_, _) => ColoredBox(
                color: AppColors.photo.withValues(alpha: flight.backdrop),
              ),
            ),
          ),
          Scaffold(
            backgroundColor: Colors.transparent,
            body: SafeArea(child: widget.child),
          ),
          if (widget.onSwipeBack != null &&
              Theme.of(context).platform == TargetPlatform.iOS)
            Positioned(
              left: 0,
              top: 0,
              bottom: 0,
              width: max(MediaQuery.paddingOf(context).left, _edgeWidth),
              child: GestureDetector(
                behavior: HitTestBehavior.translucent,
                excludeFromSemantics: true,
                onHorizontalDragDown: (details) =>
                    _start = details.globalPosition,
                onHorizontalDragUpdate: (details) =>
                    widget.onSwipeBack!(_start, details.delta),
                onHorizontalDragEnd: (details) =>
                    widget.onSwipeBackEnd(details.velocity.pixelsPerSecond),
              ),
            ),
        ],
      ),
    );
  }
}

/// A bar around the photo, which goes while the photo flies.
class AroundPhoto extends StatelessWidget {
  const AroundPhoto({super.key, required this.flight, required this.child});

  final PhotoFlight flight;
  final Widget child;

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: flight,
    builder: (_, child) => Opacity(opacity: flight.bars, child: child),
    child: child,
  );
}
