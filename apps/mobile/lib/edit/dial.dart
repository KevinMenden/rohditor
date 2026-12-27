import 'dart:math';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../look/app_theme.dart';
import '../src/rust/api.dart';
import 'adjustment_format.dart';

/// Between two ticks on the screen.
const _tickSpacing = 10.0;

/// How far the finger moves, in ticks, before the value leaves the one that a reset gives.
const _catch = 0.8;

/// A ruler that moves under a fixed mark in the middle, to change one adjustment.
///
/// Dragging anywhere on it changes the value relative to where it is. It ticks for every line that
/// passes the mark, and catches at the value that a reset gives. A double tap goes back there.
class Dial extends StatefulWidget {
  const Dial({
    super.key,
    required this.state,
    required this.onDrag,
    required this.onDragEnd,
    required this.onReset,
  });

  final AdjustmentState state;

  /// Called with every value the dial passes. [onDragEnd] follows.
  final ValueChanged<double> onDrag;
  final VoidCallback onDragEnd;
  final VoidCallback onReset;

  @override
  State<Dial> createState() => _DialState();
}

class _DialState extends State<Dial> {
  /// Where the finger moved the ruler to, in ticks from the value that a reset gives, with the
  /// catch around that value as part of the way.
  double _finger = 0;

  /// The ticks that the value had last.
  double _ticks = 0;
  bool _moved = false;

  double get _lowest => widget.state.ticksOf(widget.state.minimum);
  double get _highest => widget.state.ticksOf(widget.state.maximum);

  void _start(DragStartDetails _) {
    _ticks = widget.state.ticksOf(widget.state.value);
    // Too close to tell apart from no change at all.
    _finger = _ticks.abs() < 1e-3 ? 0 : _ticks + _ticks.sign * _catch;
    _moved = false;
  }

  void _update(DragUpdateDetails details) {
    // The ruler goes with the finger, so to the left there is more.
    _finger = (_finger - details.delta.dx / _tickSpacing).clamp(
      _lowest - _catch,
      _highest + _catch,
    );
    final ticks = _finger.abs() <= _catch
        ? 0.0
        : _finger - _finger.sign * _catch;
    if (ticks == _ticks) return;
    _feel(_ticks, ticks);
    _ticks = ticks;
    _moved = true;
    widget.onDrag(ticks == 0 ? widget.state.initial : _valueAt(ticks));
  }

  void _end(DragEndDetails _) {
    if (_moved) widget.onDragEnd();
  }

  double _valueAt(double ticks) => widget.state.valueAt(ticks);

  void _feel(double before, double now) {
    if (now == 0 || before.sign * now.sign < 0) {
      HapticFeedback.mediumImpact();
    } else if (before.floor() != now.floor()) {
      HapticFeedback.selectionClick();
    }
  }

  /// Move by one line, for a screen reader.
  void _step(int ticks) {
    final state = widget.state;
    widget.onDrag(_valueAt(state.ticksOf(state.value) + ticks));
    widget.onDragEnd();
  }

  @override
  Widget build(BuildContext context) {
    final state = widget.state;
    final ticks = state.ticksOf(state.value);
    return Semantics(
      slider: true,
      label: state.name,
      value: state.text,
      increasedValue: state.textOf(_valueAt(ticks + 1)),
      decreasedValue: state.textOf(_valueAt(ticks - 1)),
      onIncrease: () => _step(1),
      onDecrease: () => _step(-1),
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        excludeFromSemantics: true,
        onHorizontalDragStart: _start,
        onHorizontalDragUpdate: _update,
        onHorizontalDragEnd: _end,
        onDoubleTap: () {
          if (!state.changed) return;
          HapticFeedback.mediumImpact();
          widget.onReset();
        },
        child: SizedBox(
          height: 64,
          width: double.infinity,
          child: CustomPaint(
            painter: _RulerPainter(
              ticks: ticks,
              lowest: _lowest,
              highest: _highest,
            ),
          ),
        ),
      ),
    );
  }
}

/// Draws the lines around the value, those between it and the reset value in violet, and a dot
/// above the reset value.
class _RulerPainter extends CustomPainter {
  const _RulerPainter({
    required this.ticks,
    required this.lowest,
    required this.highest,
  });

  final double ticks;
  final double lowest;
  final double highest;

  @override
  void paint(Canvas canvas, Size size) {
    final middle = size.width / 2;
    final base = size.height - 14;
    final reach = middle / _tickSpacing;
    final line = Paint()
      ..strokeWidth = 1.5
      ..strokeCap = StrokeCap.round;

    double xOf(num tick) => middle + (tick - ticks) * _tickSpacing;
    // Lines fade out towards the edges.
    double fade(double x) => 1 - pow((x - middle).abs() / middle, 2).toDouble();

    final first = max(lowest - 1e-6, ticks - reach).ceil();
    final last = min(highest + 1e-6, ticks + reach).floor();
    for (var tick = first; tick <= last; tick++) {
      final x = xOf(tick);
      final long = tick % 10 == 0;
      final changed = tick * ticks > 0 && tick.abs() <= ticks.abs();
      line.color = (changed ? AppColors.accent : AppColors.text).withValues(
        alpha: fade(x) * (changed || long ? 0.9 : 0.4),
      );
      final height = long ? 22.0 : (tick % 5 == 0 ? 16.0 : 11.0);
      canvas.drawLine(Offset(x, base - height), Offset(x, base), line);
    }

    final origin = xOf(0);
    if (origin > 0 && origin < size.width) {
      canvas.drawCircle(
        Offset(origin, base - 31),
        2.5,
        Paint()..color = AppColors.text.withValues(alpha: fade(origin)),
      );
    }
    canvas.drawRRect(
      RRect.fromLTRBR(
        middle - 1.5,
        base - 34,
        middle + 1.5,
        base + 6,
        const Radius.circular(1.5),
      ),
      Paint()..color = AppColors.accent,
    );
  }

  @override
  bool shouldRepaint(_RulerPainter old) =>
      old.ticks != ticks || old.lowest != lowest || old.highest != highest;
}
