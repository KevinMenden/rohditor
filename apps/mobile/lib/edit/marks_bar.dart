import 'package:material_ui/material_ui.dart';

import '../label_color.dart';
import '../src/rust/api.dart';

const _maxRating = 5;

/// Five stars and five color labels to tap. Tapping the current one takes it away.
class MarksBar extends StatelessWidget {
  const MarksBar({
    super.key,
    required this.rating,
    required this.label,
    required this.onRating,
    required this.onLabel,
  });

  final int rating;
  final PhotoLabel? label;
  final void Function(int rating) onRating;
  final void Function(PhotoLabel? label) onLabel;

  @override
  Widget build(BuildContext context) {
    return SizedBox(
      height: 48,
      child: Row(
        children: [
          for (var stars = 1; stars <= _maxRating; stars++)
            _Mark(
              name: stars == 1 ? '1 star' : '$stars stars',
              selected: stars == rating,
              icon: Icon(stars <= rating ? Icons.star : Icons.star_border),
              onTap: () => onRating(stars == rating ? 0 : stars),
            ),
          for (final color in PhotoLabel.values)
            _Mark(
              name: '${color.name} label',
              selected: color == label,
              icon: Icon(
                color == label ? Icons.check_circle : Icons.circle,
                color: labelColor(color),
                size: color == label ? 26 : 18,
              ),
              onTap: () => onLabel(color == label ? null : color),
            ),
        ],
      ),
    );
  }
}

class _Mark extends StatelessWidget {
  const _Mark({
    required this.name,
    required this.selected,
    required this.icon,
    required this.onTap,
  });

  final String name;
  final bool selected;
  final Widget icon;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    // Ten of them share the width of the smallest phones.
    return Expanded(
      child: Semantics(
        label: name,
        button: true,
        selected: selected,
        child: InkResponse(
          onTap: onTap,
          child: Center(child: icon),
        ),
      ),
    );
  }
}
