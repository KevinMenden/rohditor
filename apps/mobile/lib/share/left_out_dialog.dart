import 'package:material_ui/material_ui.dart';

import '../look/app_theme.dart';
import 'prepare_dialog.dart';

/// Names the photos that cannot be shared, and asks whether to share the others. Closes with `true`
/// to do so.
class LeftOutDialog extends StatelessWidget {
  const LeftOutDialog(this.prepared, {super.key});

  final PreparedPhotos prepared;

  @override
  Widget build(BuildContext context) {
    final leftOut = prepared.leftOut;
    final rest = prepared.jpegs.length;
    return AlertDialog(
      title: Text(
        leftOut.length == 1
            ? '1 photo can’t be shared'
            : '${leftOut.length} photos can’t be shared',
      ),
      content: SingleChildScrollView(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            for (final (name, reason) in leftOut) ...[
              Text(name),
              Padding(
                padding: const EdgeInsets.only(bottom: 8),
                child: Text(
                  reason,
                  style: const TextStyle(
                    fontSize: 13,
                    color: AppColors.secondaryText,
                  ),
                ),
              ),
            ],
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).pop(false),
          child: Text(rest == 0 ? 'Close' : 'Cancel'),
        ),
        if (rest > 0)
          TextButton(
            onPressed: () => Navigator.of(context).pop(true),
            child: Text(
              rest == 1 ? 'Share the other' : 'Share the other $rest',
            ),
          ),
      ],
    );
  }
}
