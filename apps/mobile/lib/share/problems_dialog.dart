import 'package:material_ui/material_ui.dart';

import '../look/app_theme.dart';
import 'prepare_dialog.dart';

/// Names the photos that cannot be shared and those that would go out without their LUT, and asks
/// whether to share what there is. Closes with `true` to do so.
class ProblemsDialog extends StatelessWidget {
  const ProblemsDialog(this.prepared, {super.key});

  final PreparedPhotos prepared;

  @override
  Widget build(BuildContext context) {
    final problems = [
      ...prepared.leftOut,
      for (final (name, lut) in prepared.withoutLut)
        (name, 'Shared without the LUT “$lut”, which is not on the phone yet'),
    ];
    final rest = prepared.jpegs.length;
    return AlertDialog(
      title: Text(_title),
      content: SingleChildScrollView(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            for (final (name, reason) in problems) ...[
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
              prepared.leftOut.isEmpty
                  ? 'Share anyway'
                  : rest == 1
                  ? 'Share the other'
                  : 'Share the other $rest',
            ),
          ),
      ],
    );
  }

  String get _title {
    String photos(int count) => count == 1 ? '1 photo' : '$count photos';
    final leftOut = prepared.leftOut.length;
    if (leftOut > 0) return '${photos(leftOut)} can’t be shared';
    return '${photos(prepared.withoutLut.length)} will look different';
  }
}
