import 'dart:async';
import 'dart:math';

import 'package:flutter/gestures.dart';
import 'package:material_ui/material_ui.dart';

import '../look/app_theme.dart';
import 'before_photo.dart';
import 'hold_detector.dart';
import 'photo_pager.dart';
import 'viewed_photo.dart';

/// How far a double tap zooms in.
const _doubleTapScale = 2.5;

/// How far a finger moves before the photo follows, halved as Flutter doubles it for movements in
/// any direction. Its default of 36 on iOS feels stuck. It has to stay above the 18 of the swipe
/// from the edge that goes back, which would lose to this one.
const _gestureSettings = DeviceGestureSettings(touchSlop: 10);

/// The picture of a photo, to zoom with two fingers or a double tap and to move with one. A finger
/// that cannot move the photo itself, because its edge is in view, swipes to the next one or, downwards,
/// drags the photo away. One that is held still shows the photo without its edits.
class PhotoView extends StatefulWidget {
  const PhotoView({
    super.key,
    required this.viewed,
    required this.placeholder,
    required this.showsProgress,
    required this.onTap,
    required this.index,
    required this.pager,
    required this.onDragAway,
    required this.onDragAwayEnd,
  });

  final ViewedPhoto viewed;

  /// Shown until the photo is rendered.
  final Widget placeholder;

  /// Whether to show that the photo is loading, where [placeholder] leaves room.
  final bool showsProgress;
  final VoidCallback? onTap;

  /// The place of the photo in the [pager].
  final int index;

  /// Moves with the swipes to another photo. `null` turns them off.
  final PhotoPagerState? pager;

  /// Called with where the finger went down and how far it moved since the last call, for each
  /// movement that drags the photo away. `null` turns that off.
  final void Function(Offset start, Offset delta)? onDragAway;

  /// Called with the velocity of the finger when it lets go of a photo it dragged away.
  final ValueChanged<Offset> onDragAwayEnd;

  @override
  State<PhotoView> createState() => _PhotoViewState();
}

/// What one finger on the photo does.
enum _Drag { undecided, moves, swipes, dragsAway }

class _PhotoViewState extends State<PhotoView>
    with SingleTickerProviderStateMixin {
  late final _zoom = AnimationController(vsync: this)..addListener(_zoomStep);
  Matrix4Tween? _zoomWay;
  double _maxScale = 1;
  Offset _doubleTap = Offset.zero;

  /// The fingers on the photo, and where the first one went down.
  int _fingers = 0;
  Offset _down = Offset.zero;
  _Drag _drag = _Drag.moves;

  /// Whether the edges of the photo were in view when the finger started to move.
  bool _showedLeft = false;
  bool _showedRight = false;

  @override
  void dispose() {
    _zoom.dispose();
    super.dispose();
  }

  void _zoomStep() =>
      widget.viewed.transform.value = _zoomWay!.transform(_zoom.value);

  /// Zoom in at the spot of the double tap, or out again.
  void _toggleZoom() {
    final transform = widget.viewed.transform;
    final target = transform.zoomed
        ? Matrix4.identity()
        : transform.zoomedAt(_doubleTap, min(_doubleTapScale, _maxScale));
    final duration = motion(context);
    if (duration == Duration.zero) {
      transform.value = target;
      return;
    }
    _zoomWay = Matrix4Tween(begin: transform.value.clone(), end: target);
    _zoom.value = 0;
    unawaited(_zoom.animateTo(1, duration: duration, curve: motionCurve));
  }

  void _pointerDown(PointerDownEvent event) {
    _fingers++;
    if (_fingers > 1) return;
    _down = event.position;
    _drag = _Drag.undecided;
  }

  void _start(ScaleStartDetails details) {
    _zoom.stop();
    // Also for the finger that is left of two.
    if (details.pointerCount > 1) _drag = _Drag.moves;
    _showedLeft = widget.viewed.transform.showsLeftEdge;
    _showedRight = widget.viewed.transform.showsRightEdge;
  }

  void _update(ScaleUpdateDetails details) {
    if (_drag == _Drag.undecided) _decide(details.focalPoint - _down);
    if (_drag == _Drag.swipes) {
      widget.pager?.swipe(widget.index, details.focalPointDelta.dx);
    }
    if (_drag == _Drag.dragsAway) {
      widget.onDragAway?.call(_down, details.focalPointDelta);
    }
  }

  void _decide(Offset way) {
    final swipes =
        widget.pager != null &&
        way.dx.abs() > way.dy.abs() &&
        (way.dx > 0 ? _showedLeft : _showedRight);
    if (swipes) widget.pager!.startSwipe();
    // Rebuild, so that the photo itself stays where it is.
    final dragsAway =
        widget.onDragAway != null &&
        !widget.viewed.transform.zoomed &&
        way.dy > way.dx.abs();
    setState(
      () => _drag = swipes
          ? _Drag.swipes
          : dragsAway
          ? _Drag.dragsAway
          : _Drag.moves,
    );
  }

  void _end(ScaleEndDetails details) {
    final velocity = details.velocity.pixelsPerSecond;
    switch (_drag) {
      case _Drag.swipes:
        widget.pager?.endSwipe(velocity.dx);
      case _Drag.dragsAway:
        widget.onDragAwayEnd(velocity);
      case _Drag.undecided || _Drag.moves:
        return;
    }
    setState(() => _drag = _Drag.moves);
  }

  @override
  Widget build(BuildContext context) {
    return Listener(
      onPointerDown: _pointerDown,
      onPointerUp: (_) => _fingers--,
      onPointerCancel: (_) => _fingers--,
      child: GestureDetector(
        onDoubleTapDown: (details) => _doubleTap = details.localPosition,
        onDoubleTap: _toggleZoom,
        child: HoldDetector(
          onTap: widget.onTap,
          onHold: widget.viewed.showBefore,
          onRelease: widget.viewed.before.hide,
          child: BeforeLabel(
            before: widget.viewed.before,
            child: MediaQuery(
              data: MediaQuery.of(context)
                  .copyWith(gestureSettings: _gestureSettings),
              child: ListenableBuilder(
                listenable: widget.viewed,
                builder: (context, _) =>
                    LayoutBuilder(builder: (_, room) => _viewer(room.biggest)),
              ),
            ),
          ),
        ),
      ),
    );
  }

  Widget _viewer(Size room) {
    final open = widget.viewed.error == null ? widget.viewed.open : null;
    var fitted = room;
    _maxScale = 1;
    if (open != null) {
      final size = Size(open.width.toDouble(), open.height.toDouble());
      fitted = applyBoxFit(BoxFit.contain, size, room).destination;
      // Until a pixel of the smart preview covers three of the screen.
      final pixelRatio = MediaQuery.devicePixelRatioOf(context);
      _maxScale = max(
        1,
        3 * size.longestSide / (fitted.longestSide * pixelRatio),
      );
    }
    final transform = widget.viewed.transform;
    transform.layout(room, fitted, _maxScale);
    return InteractiveViewer(
      transformationController: transform,
      panEnabled: _drag == _Drag.undecided || _drag == _Drag.moves,
      minScale: 1,
      maxScale: _maxScale,
      onInteractionStart: _start,
      onInteractionUpdate: _update,
      onInteractionEnd: _end,
      // The controller keeps the photo in view.
      boundaryMargin: const EdgeInsets.all(double.infinity),
      child: Center(
        child: SizedBox.fromSize(size: fitted, child: _picture()),
      ),
    );
  }

  Widget _picture() {
    if (widget.viewed.error case final error?) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(32),
          child: Text(error, textAlign: TextAlign.center),
        ),
      );
    }
    if (widget.viewed.image case final image?) {
      final before = widget.viewed.before;
      return ListenableBuilder(
        listenable: before,
        builder: (_, _) => RawImage(
          image: before.shown ?? image,
          fit: BoxFit.fill,
          filterQuality: FilterQuality.medium,
        ),
      );
    }
    return Stack(
      fit: StackFit.expand,
      children: [
        if (widget.showsProgress)
          const Center(child: CircularProgressIndicator.adaptive()),
        widget.placeholder,
      ],
    );
  }
}
