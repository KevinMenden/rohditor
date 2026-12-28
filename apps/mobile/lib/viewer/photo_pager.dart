import 'dart:async';
import 'dart:math';

import 'package:flutter/physics.dart';
import 'package:material_ui/material_ui.dart';

import '../look/app_theme.dart';

/// Between two photos while they are swiped.
const _gap = 16.0;

/// A flick faster than this many logical pixels per second changes the photo, however short.
const _flickSpeed = 300.0;

/// Critically damped, so that a photo does not swing past its place.
final _spring = SpringDescription.withDampingRatio(mass: 1, stiffness: 350);

/// Which photo is in the middle of a [PhotoPager]: a whole number when it rests on one, and a
/// fraction on the way to the next.
class PagerPosition extends AnimationController {
  PagerPosition({required int first, required this.count, required super.vsync})
    : super.unbounded(value: first.toDouble());

  final int count;

  /// The photo closest to the middle.
  int get nearest => value.round().clamp(0, count - 1);
}

/// Moves a row of photos under the finger, and lets it come to rest on one of them.
///
/// The photos pass their swipes on to its state, because only they know whether a finger moves a
/// zoomed photo or the row. A `PageView` cannot be used for that: it ignores touches while it
/// moves, which would lose the second of two quick swipes.
class PhotoPager extends StatefulWidget {
  const PhotoPager({
    super.key,
    required this.position,
    required this.beside,
    required this.builder,
    required this.onSettled,
  });

  final PagerPosition position;

  /// How many photos to build on each side of the nearest one.
  final int beside;

  /// Builds a photo, which passes its swipes on to the state.
  final Widget Function(PhotoPagerState pager, int index) builder;

  /// Called when a swipe has come to rest.
  final VoidCallback onSettled;

  @override
  State<PhotoPager> createState() => PhotoPagerState();
}

class PhotoPagerState extends State<PhotoPager> {
  double _width = 1;

  /// The photo that the row was at or on its way to when the finger began to swipe, and where the
  /// row was then.
  int _from = 0;
  double _start = 0;

  /// Where the row comes to rest after the last swipe.
  int _target = 0;

  /// Let a finger move the row. One that still comes to rest is caught where it is.
  void startSwipe() {
    final position = widget.position;
    _from = position.isAnimating ? _target : position.nearest;
    _start = position.value;
  }

  /// Move the row with a finger that is on photo [touched].
  void swipe(int touched, double dx) {
    final position = widget.position;
    final last = position.count - 1;
    final now = position.value;
    var step = -dx / (_width + _gap);
    // There is nothing beyond the ends, so the photo resists.
    if ((now <= 0 && step < 0) || (now >= last && step > 0)) step /= 3;
    // The photo under the finger stays beside the nearest one, since it would be closed otherwise.
    position.value = (now + step).clamp(touched - 1.49, touched + 1.49);
  }

  /// Let go of the row with this [velocity] in logical pixels per second. It goes on by one photo at
  /// most.
  void endSwipe(double velocity) {
    final position = widget.position;
    final now = position.value;
    final flick = velocity.abs() < _flickSpeed ? 0 : -velocity.sign.toInt();
    final next = flick == 0
        ? now.round()
        : (now - _start) * flick > 0
        ? _from + flick
        // Flicked back to where the swipe came from.
        : flick > 0
        ? now.ceil()
        : now.floor();
    _target = next.clamp(max(0, _from - 1), min(position.count - 1, _from + 1));
    final target = _target.toDouble();
    if (motion(context) == Duration.zero) {
      position.value = target;
      widget.onSettled();
      return;
    }
    final settled = position.animateWith(
      SpringSimulation(
        _spring,
        now,
        target,
        -velocity / (_width + _gap),
        snapToEnd: true,
      ),
    );
    // Does not complete if another finger catches the row.
    unawaited(settled.then((_) => widget.onSettled()));
  }

  @override
  Widget build(BuildContext context) {
    final position = widget.position;
    final nearest = position.nearest;
    return LayoutBuilder(
      builder: (context, constraints) {
        _width = constraints.maxWidth;
        return ClipRect(
          child: Stack(
            fit: StackFit.expand,
            children: [
              for (
                var index = max(0, nearest - widget.beside);
                index <= min(position.count - 1, nearest + widget.beside);
                index++
              )
                AnimatedBuilder(
                  key: ValueKey(index),
                  animation: position,
                  builder: (_, photo) => Transform.translate(
                    offset: Offset(
                      (index - position.value) * (_width + _gap),
                      0,
                    ),
                    child: photo,
                  ),
                  child: ExcludeSemantics(
                    excluding: index != nearest,
                    child: widget.builder(this, index),
                  ),
                ),
            ],
          ),
        );
      },
    );
  }
}
