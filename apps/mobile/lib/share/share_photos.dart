import 'package:material_ui/material_ui.dart';

import '../cloud/photo_sync.dart';
import '../src/rust/api.dart';
import 'prepare_dialog.dart';
import 'problems_dialog.dart';
import 'share_sheet.dart';

/// Let the user send [photos] with their saved edits to another app, all at once and in this order.
/// Shows the progress while they are prepared, and names those that cannot be shared, or
/// only without their LUT, before the system's share sheet opens. Returns whether an app was chosen.
Future<bool> sharePhotos(
  BuildContext context,
  List<Photo> photos,
  PhotoSync sync,
) async {
  final folder = await newShareFolder();
  if (!context.mounted) return false;
  final prepared = await showDialog<PreparedPhotos>(
    context: context,
    barrierDismissible: false,
    builder: (_) => PrepareDialog(photos: photos, folder: folder, sync: sync),
  );
  if (prepared == null || !context.mounted) return false;
  if (prepared.leftOut.isNotEmpty || prepared.withoutLut.isNotEmpty) {
    final goesOn = await showDialog<bool>(
      context: context,
      builder: (_) => ProblemsDialog(prepared),
    );
    if (goesOn != true) return false;
  }
  return openShareSheet(prepared.jpegs);
}
