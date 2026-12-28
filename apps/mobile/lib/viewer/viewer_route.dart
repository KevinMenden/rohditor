import 'package:material_ui/material_ui.dart';

/// Opens the viewer over the library. The viewer itself moves its photo and fades in with the
/// animation of this route.
class ViewerRoute extends PageRoute<void> {
  ViewerRoute({required this.builder});

  final WidgetBuilder builder;

  @override
  Duration get transitionDuration => const Duration(milliseconds: 300);

  /// The page fades where motion is reduced, and that takes its time too.
  @override
  AnimationController createAnimationController() => AnimationController(
    duration: transitionDuration,
    animationBehavior: AnimationBehavior.preserve,
    vsync: navigator!,
  );

  @override
  bool get maintainState => true;

  @override
  Color? get barrierColor => null;

  @override
  String? get barrierLabel => null;

  @override
  Widget buildPage(
    BuildContext context,
    Animation<double> animation,
    Animation<double> secondaryAnimation,
  ) => builder(context);
}

/// Let the page below the one of [context] be seen through it, or save drawing it.
void showPageBelow(BuildContext context, {required bool shown}) =>
    ModalRoute.of(context)!.overlayEntries.first.opaque = !shown;
