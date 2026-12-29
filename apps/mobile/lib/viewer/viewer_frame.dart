import 'package:material_ui/material_ui.dart';

import '../look/app_theme.dart';
import 'photo_flight.dart';

/// The page of the viewer on its black background, which lets the library shine through while the
/// photo flies.
class ViewerFrame extends StatelessWidget {
  const ViewerFrame({super.key, required this.flight, required this.child});

  final PhotoFlight flight;
  final Widget child;

  @override
  Widget build(BuildContext context) {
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
            body: SafeArea(child: child),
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
