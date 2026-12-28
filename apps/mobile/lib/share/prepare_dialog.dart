import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../cloud/photo_sync.dart';
import '../library/preview_state.dart';
import '../library/thumbnails.dart';
import '../src/rust/api.dart';

/// What came of preparing photos for another app.
class PreparedPhotos {
  /// The files to share, in the order of the photos.
  final jpegs = <String>[];

  /// The names of the photos that cannot be shared, and why.
  final leftOut = <(String, String)>[];

  /// The names of the photos whose LUT is not on the phone, and that of the LUT. They are shared
  /// without it, and so look different.
  final withoutLut = <(String, String)>[];
}

/// Writes [photos] as JPEGs into [folder], one after the other so that only one is in memory, and
/// shows how far it is. Closes with the [PreparedPhotos], or with nothing when the user cancels.
class PrepareDialog extends StatefulWidget {
  const PrepareDialog({
    super.key,
    required this.photos,
    required this.folder,
    required this.sync,
  });

  final List<Photo> photos;
  final String folder;
  final PhotoSync sync;

  @override
  State<PrepareDialog> createState() => _PrepareDialogState();
}

class _PrepareDialogState extends State<PrepareDialog> {
  final _prepared = PreparedPhotos();

  /// The photo that is being prepared.
  int _index = 0;
  bool _cancelled = false;

  @override
  void initState() {
    super.initState();
    unawaited(_prepare());
  }

  Future<void> _prepare() async {
    for (final (index, photo) in widget.photos.indexed) {
      if (index > 0) setState(() => _index = index);
      try {
        _prepared.jpegs.add(await _write(photo));
      } catch (error) {
        debugPrint('sharing ${photo.name}: $error');
        _prepared.leftOut.add((photo.name, '$error'));
      }
      if (!mounted || _cancelled) return;
    }
    Navigator.of(context).pop(_prepared);
  }

  Future<String> _write(Photo photo) async {
    if (!canOpen(photo)) throw photoState(photo)!.$2;
    // One that is in the cloud is downloaded. Another may have had to make room for it, so this
    // also gets back those that were here.
    await widget.sync.openPreview(photo);
    final open = await openPhoto(rawFile: photo.rawFile, copy: photo.copy);
    try {
      final jpeg = await open.writeJpeg(folder: widget.folder);
      if (open.missingLut case final lut?) {
        _prepared.withoutLut.add((photo.name, lut));
      }
      return jpeg;
    } finally {
      open.dispose();
    }
  }

  @override
  Widget build(BuildContext context) {
    final count = widget.photos.length;
    return PopScope(
      onPopInvokedWithResult: (_, _) => _cancelled = true,
      child: AlertDialog(
        title: const Text('Preparing photos'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: 12,
          children: [
            Text('${_index + 1} of $count'),
            LinearProgressIndicator(value: _index / count),
          ],
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(context).pop(),
            child: const Text('Cancel'),
          ),
        ],
      ),
    );
  }
}
