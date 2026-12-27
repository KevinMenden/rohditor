import 'package:material_ui/material_ui.dart';

import '../look/app_theme.dart';
import '../look/collapsible.dart';
import '../src/rust/api.dart';
import 'adjustment_buttons.dart';
import 'adjustment_format.dart';
import 'dial.dart';

/// Edits a photo one adjustment at a time: buttons to choose it, its value, and the [Dial] that
/// changes it. While the dial moves, the buttons make room for the photo.
class EditPanel extends StatelessWidget {
  const EditPanel({
    super.key,
    required this.adjustments,
    required this.chosen,
    required this.dragging,
    required this.onChoose,
    required this.onDrag,
    required this.onDragEnd,
    required this.onReset,
  });

  final List<AdjustmentState> adjustments;
  final Adjustment chosen;

  /// Whether the dial moves.
  final bool dragging;
  final ValueChanged<Adjustment> onChoose;

  /// Called with every value the dial passes. [onDragEnd] follows.
  final ValueChanged<double> onDrag;
  final VoidCallback onDragEnd;
  final VoidCallback onReset;

  @override
  Widget build(BuildContext context) {
    final state = adjustments.firstWhere((state) => state.adjustment == chosen);
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        Collapsible(
          visible: !dragging,
          child: AdjustmentButtons(
            adjustments: adjustments,
            chosen: chosen,
            onChoose: onChoose,
          ),
        ),
        // The dial says it to screen readers.
        ExcludeSemantics(child: _value(context, state)),
        // Of its own for each adjustment, so that a drag never goes on with another one.
        Dial(
          key: ValueKey(chosen),
          state: state,
          onDrag: onDrag,
          onDragEnd: onDragEnd,
          onReset: onReset,
        ),
      ],
    );
  }

  Widget _value(BuildContext context, AdjustmentState state) {
    return SizedBox(
      height: 48,
      child: FittedBox(
        fit: BoxFit.scaleDown,
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.baseline,
          textBaseline: TextBaseline.alphabetic,
          children: [
            Text(
              state.name,
              style: const TextStyle(
                fontSize: 15,
                color: AppColors.secondaryText,
              ),
            ),
            const SizedBox(width: 10),
            AnimatedDefaultTextStyle(
              duration: motion(context),
              curve: motionCurve,
              style: DefaultTextStyle.of(context).style.copyWith(
                fontSize: dragging ? 34 : 22,
                fontWeight: FontWeight.w600,
                fontFeatures: const [FontFeature.tabularFigures()],
              ),
              child: Text(state.text),
            ),
          ],
        ),
      ),
    );
  }
}
