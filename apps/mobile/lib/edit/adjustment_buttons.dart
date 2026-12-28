import 'dart:math';

import 'package:material_ui/material_ui.dart';

import '../look/app_theme.dart';
import '../src/rust/api.dart';
import 'adjustment_format.dart';

const _largestButton = 48.0;

/// A round button for each adjustment with its value below. The ring around it shows how far the
/// value is from the one that a reset gives.
class AdjustmentButtons extends StatelessWidget {
  const AdjustmentButtons({
    super.key,
    required this.adjustments,
    required this.chosen,
    required this.onChoose,
  });

  final List<AdjustmentState> adjustments;
  final Adjustment chosen;
  final ValueChanged<Adjustment> onChoose;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 6),
      child: Row(
        children: [
          for (final state in adjustments)
            Expanded(
              child: _Button(
                state: state,
                chosen: state.adjustment == chosen,
                onTap: () => onChoose(state.adjustment),
              ),
            ),
        ],
      ),
    );
  }
}

class _Button extends StatelessWidget {
  const _Button({
    required this.state,
    required this.chosen,
    required this.onTap,
  });

  final AdjustmentState state;
  final bool chosen;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return Semantics(
      label: state.name,
      value: state.text,
      button: true,
      selected: chosen,
      excludeSemantics: true,
      onTap: onTap,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: onTap,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 2, vertical: 6),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: _largestButton),
                child: AspectRatio(
                  aspectRatio: 1,
                  child: CustomPaint(
                    painter: _RingPainter(state.changed ? state.distance : 0),
                    child: AnimatedContainer(
                      duration: motion(context),
                      margin: const EdgeInsets.all(4),
                      decoration: BoxDecoration(
                        shape: BoxShape.circle,
                        color: chosen ? AppColors.text : AppColors.page,
                      ),
                      child: _icon(),
                    ),
                  ),
                ),
              ),
              const SizedBox(height: 6),
              SizedBox(
                height: 16,
                child: FittedBox(
                  fit: BoxFit.scaleDown,
                  child: Text(
                    state.shortText,
                    style: TextStyle(
                      fontSize: 12,
                      fontWeight: FontWeight.w500,
                      fontFeatures: const [FontFeature.tabularFigures()],
                      color: chosen ? AppColors.text : AppColors.secondaryText,
                    ),
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _icon() {
    // The bright or the dark half of the same circle for three of them.
    final (icon, quarterTurns) = switch (state.adjustment) {
      Adjustment.exposure => (Icons.wb_sunny_outlined, 0),
      Adjustment.contrast => (Icons.contrast, 0),
      Adjustment.highlights => (Icons.contrast, 1),
      Adjustment.shadows => (Icons.contrast, 3),
      Adjustment.temperature => (Icons.thermostat, 0),
      Adjustment.tint => (Icons.water_drop_outlined, 0),
      Adjustment.saturation => (Icons.palette_outlined, 0),
    };
    return RotatedBox(
      quarterTurns: quarterTurns,
      child: Icon(
        icon,
        size: 20,
        color: chosen ? AppColors.photo : AppColors.text,
      ),
    );
  }
}

/// An arc from the top, clockwise for more and the other way for less. [distance] is from -1 to 1.
class _RingPainter extends CustomPainter {
  const _RingPainter(this.distance);

  final double distance;

  @override
  void paint(Canvas canvas, Size size) {
    const width = 2.0;
    final circle = (Offset.zero & size).deflate(width / 2);
    final paint = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = width
      ..strokeCap = StrokeCap.round;
    canvas.drawOval(circle, paint..color = AppColors.raised);
    if (distance == 0) return;
    canvas.drawArc(
      circle,
      -pi / 2,
      2 * pi * distance,
      false,
      paint..color = AppColors.accent,
    );
  }

  @override
  bool shouldRepaint(_RingPainter old) => old.distance != distance;
}
