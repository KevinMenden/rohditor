import 'dart:async';

import 'package:flutter/gestures.dart';
import 'package:material_ui/material_ui.dart';

/// How long a finger has to stay still to hold. Shorter than a long press, as it only shows
/// something for as long as it lasts.
const holdDelay = Duration(milliseconds: 300);

/// Tells when one finger is held still on [child], and when that ends: when it is lifted or moves,
/// or a second one comes down.
///
/// It only watches the fingers and does not compete for them as a long press would, so [child]
/// can still be moved and zoomed by a finger that held it. The end of a hold is not a tap.
class HoldDetector extends StatefulWidget {
  const HoldDetector({
    super.key,
    this.onTap,
    required this.onHold,
    required this.onRelease,
    required this.child,
  });

  final VoidCallback? onTap;
  final VoidCallback onHold;

  /// Called once after each [onHold].
  final VoidCallback onRelease;
  final Widget child;

  @override
  State<HoldDetector> createState() => _HoldDetectorState();
}

class _HoldDetectorState extends State<HoldDetector> {
  final _fingers = <int>{};
  Offset _start = Offset.zero;

  /// Runs until the finger counts as held.
  Timer? _delay;
  bool _holding = false;

  /// Whether the fingers held since the first of them came down, so that lifting them is no tap.
  bool _held = false;

  void _down(PointerDownEvent event) {
    _fingers.add(event.pointer);
    if (_fingers.length > 1) return _end();
    _start = event.position;
    _held = false;
    _delay = Timer(holdDelay, () {
      _holding = _held = true;
      widget.onHold();
    });
  }

  void _move(PointerMoveEvent event) {
    if ((event.position - _start).distance > kTouchSlop) _end();
  }

  void _up(PointerEvent event) {
    _fingers.remove(event.pointer);
    _end();
  }

  /// End the hold, or do not let it begin before all fingers were lifted.
  void _end() {
    _delay?.cancel();
    if (!_holding) return;
    _holding = false;
    widget.onRelease();
  }

  @override
  void dispose() {
    _delay?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final onTap = widget.onTap;
    return Listener(
      onPointerDown: _down,
      onPointerMove: _move,
      onPointerUp: _up,
      onPointerCancel: _up,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: onTap == null
            ? null
            : () {
                if (!_held) onTap();
              },
        child: widget.child,
      ),
    );
  }
}
