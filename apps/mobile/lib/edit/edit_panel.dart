import 'package:material_ui/material_ui.dart';

import '../src/rust/api.dart';
import 'adjustment_format.dart';

/// The sliders of a photo, one at a time to leave room for the photo: a row of names to choose
/// from, and the slider of the chosen one.
class EditPanel extends StatefulWidget {
  const EditPanel({
    super.key,
    required this.adjustments,
    required this.onDrag,
    required this.onDragEnd,
    required this.onReset,
    required this.onResetAll,
  });

  final List<AdjustmentState> adjustments;

  /// Called with every value a slider passes. [onDragEnd] follows.
  final void Function(Adjustment adjustment, double value) onDrag;
  final VoidCallback onDragEnd;
  final void Function(Adjustment adjustment) onReset;
  final VoidCallback onResetAll;

  @override
  State<EditPanel> createState() => _EditPanelState();
}

class _EditPanelState extends State<EditPanel> {
  int _chosen = 0;

  @override
  Widget build(BuildContext context) {
    final chosen = widget.adjustments[_chosen];
    final anyChanged = widget.adjustments.any((state) => state.changed);
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        Padding(
          padding: const EdgeInsets.only(left: 16, right: 8),
          child: Row(
            children: [
              Expanded(
                child: Text('${chosen.name}  ${chosen.text}', maxLines: 1),
              ),
              IconButton(
                icon: const Icon(Icons.restart_alt),
                tooltip: 'Reset ${chosen.name}',
                onPressed: chosen.changed
                    ? () => widget.onReset(chosen.adjustment)
                    : null,
              ),
              TextButton(
                onPressed: anyChanged ? widget.onResetAll : null,
                child: const Text('Reset all'),
              ),
            ],
          ),
        ),
        Slider(
          value: chosen.position.clamp(0, 1),
          semanticFormatterCallback: (position) =>
              '${chosen.name} ${chosen.textOf(chosen.valueAt(position))}',
          onChanged: (position) =>
              widget.onDrag(chosen.adjustment, chosen.valueAt(position)),
          onChangeEnd: (_) => widget.onDragEnd(),
        ),
        SizedBox(
          height: 48,
          child: ListView.separated(
            scrollDirection: Axis.horizontal,
            padding: const EdgeInsets.symmetric(horizontal: 12),
            itemCount: widget.adjustments.length,
            separatorBuilder: (_, _) => const SizedBox(width: 8),
            itemBuilder: (_, index) {
              final state = widget.adjustments[index];
              return ChoiceChip(
                label: Text(state.changed ? '${state.name} •' : state.name),
                selected: index == _chosen,
                showCheckmark: false,
                onSelected: (_) => setState(() => _chosen = index),
              );
            },
          ),
        ),
      ],
    );
  }
}
