import 'dart:async';
import 'dart:math';

import 'package:flutter/rendering.dart';
import 'package:material_ui/material_ui.dart';

import '../look/app_theme.dart';

/// How far a finger moves the photo until nothing but the photo is left of the viewer.
const _fullDrag = 300.0;

/// How small the photo gets on that way.
const _smallest = 0.6;

/// Letting go after this distance closes the photo, and before it, a flick faster than this many
/// logical pixels per second.
const _closeDistance = 100.0;
const _flickSpeed = 500.0;

/// Where the open photo is while the viewer opens and closes: on the way from or to its tile in the
/// library, or under the finger that drags it away.
class PhotoFlight extends ChangeNotifier {
  PhotoFlight({
    required Animation<double> route,
    required TickerProvider vsync,
    this.tile,
  }) : _route = CurvedAnimation(
         parent: route,
         curve: motionCurve,
         reverseCurve: motionCurve.flipped,
       ),
       _back = AnimationController(vsync: vsync, value: 1) {
    _route.addListener(notifyListeners);
    _back.addListener(notifyListeners);
  }

  final CurvedAnimation _route;

  /// The way back of a photo that was not dragged far enough, from 0 to 1.
  final AnimationController _back;

  /// The photo's place in the library, on the screen. Without one the whole viewer fades.
  Rect? tile;

  /// Where the finger began to drag, and how far it is from there.
  Offset _start = Offset.zero;
  Offset _way = Offset.zero;

  /// From 0 for the library to 1 for the viewer.
  double get opened => _route.value;

  /// How visible the viewer is as a whole.
  double get opacity => tile == null ? opened : 1;

  /// How visible the black behind the photo is.
  double get backdrop =>
      (tile == null ? 1 : opened) * (1 - _dragged / _fullDrag);

  /// How visible the bars around the photo are. They are gone half way, before it covers them.
  double get bars => max(0, 2 * backdrop - 1);

  double get _dragged => min(_offset.distance, _fullDrag);

  Offset get _offset => _way * (1 - _back.value);

  void startDrag(Offset at) {
    _start = at;
    _way = Offset.zero;
    _back.value = 0;
  }

  void drag(Offset delta) {
    _way += delta;
    notifyListeners();
  }

  /// Whether letting go of the photo with this [velocity] closes it. [direction] is that of the
  /// gesture, of length 1.
  bool closes(Offset velocity, Offset direction) {
    double along(Offset offset) =>
        offset.dx * direction.dx + offset.dy * direction.dy;
    final speed = along(velocity);
    if (speed.abs() > _flickSpeed) return speed > 0;
    return along(_way) > _closeDistance;
  }

  /// Bring the photo back into the viewer. Completes when it is there, unless it is dragged again.
  Future<void> cancelDrag(Duration duration) => duration == Duration.zero
      ? Future(() => _back.value = 1)
      : _back.animateTo(1, duration: duration, curve: motionCurve);

  /// Where a photo is that lies at [place] in the open viewer.
  Rect at(Rect place) {
    if (opened == 1 && _offset == Offset.zero) return place;
    final scale = 1 - (1 - _smallest) * _dragged / _fullDrag;
    final origin = _start + _offset + (place.topLeft - _start) * scale;
    final dragged = origin & place.size * scale;
    return Rect.lerp(tile ?? dragged, dragged, opened)!;
  }

  @override
  void dispose() {
    _route.dispose();
    _back.dispose();
    super.dispose();
  }
}

/// Draws [child], in which a photo of this [aspectRatio] is centered and as large as it fits, so that the
/// photo is where the [flight] has it.
class FlyingPhoto extends SingleChildRenderObjectWidget {
  const FlyingPhoto({
    super.key,
    required this.flight,
    required this.aspectRatio,
    required super.child,
  });

  final PhotoFlight flight;

  /// Width by height, `null` for a photo that is not known.
  final double? aspectRatio;

  @override
  RenderObject createRenderObject(BuildContext context) =>
      _RenderFlyingPhoto(flight, aspectRatio);

  @override
  void updateRenderObject(
    BuildContext context,
    // ignore: library_private_types_in_public_api
    _RenderFlyingPhoto renderObject,
  ) => renderObject
    ..flight = flight
    ..aspectRatio = aspectRatio;
}

class _RenderFlyingPhoto extends RenderProxyBox {
  _RenderFlyingPhoto(this._flight, this._aspectRatio);

  PhotoFlight _flight;
  set flight(PhotoFlight flight) {
    if (flight == _flight) return;
    if (attached) {
      _flight.removeListener(markNeedsPaint);
      flight.addListener(markNeedsPaint);
    }
    _flight = flight;
    markNeedsPaint();
  }

  double? _aspectRatio;
  set aspectRatio(double? aspectRatio) {
    if (aspectRatio == _aspectRatio) return;
    _aspectRatio = aspectRatio;
    markNeedsPaint();
  }

  @override
  void attach(PipelineOwner owner) {
    super.attach(owner);
    _flight.addListener(markNeedsPaint);
  }

  @override
  void detach() {
    _flight.removeListener(markNeedsPaint);
    super.detach();
  }

  /// Moves the photo from its place in [child] to that of the flight.
  Matrix4 get _transform {
    final photo = applyBoxFit(
      BoxFit.contain,
      Size(_aspectRatio ?? size.aspectRatio, 1),
      size,
    ).destination;
    final place = Alignment.center.inscribe(photo, Offset.zero & size);
    if (place.isEmpty) return Matrix4.identity();
    // The flight is on the screen, which this is not turned or scaled against.
    final origin = localToGlobal(Offset.zero);
    final onScreen = place.shift(origin);
    final flying = _flight.at(onScreen);
    if (flying == onScreen) return Matrix4.identity();
    final target = flying.shift(-origin);
    final (x, y) = (target.width / place.width, target.height / place.height);
    return Matrix4.translationValues(
      target.left - place.left * x,
      target.top - place.top * y,
      0,
    )..scaleByDouble(x, y, 1, 1);
  }

  @override
  bool hitTestChildren(BoxHitTestResult result, {required Offset position}) =>
      result.addWithPaintTransform(
        transform: _transform,
        position: position,
        hitTest: (result, position) =>
            super.hitTestChildren(result, position: position),
      );

  @override
  void applyPaintTransform(RenderBox child, Matrix4 transform) =>
      transform.multiply(_transform);

  @override
  void paint(PaintingContext context, Offset offset) {
    layer = context.pushTransform(
      needsCompositing,
      offset,
      _transform,
      super.paint,
      oldLayer: layer as TransformLayer?,
    );
  }
}
