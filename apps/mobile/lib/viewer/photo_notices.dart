import 'package:material_ui/material_ui.dart';

import '../look/app_theme.dart';
import '../src/rust/api.dart';

/// What the user should know about the open photo, below it; nothing for most photos.
class PhotoNotices extends StatelessWidget {
  const PhotoNotices({
    super.key,
    required this.photo,
    required this.lock,
    required this.missingLut,
    required this.enabled,
    required this.onUseOther,
    required this.onKeep,
  });

  final Photo photo;
  final EditLock? lock;

  /// The name of the LUT that the photo is shown without.
  final String? missingLut;

  /// Whether the versions can be changed now.
  final bool enabled;

  /// Shows the other version of the edit in place of this one.
  final VoidCallback onUseOther;

  /// Deletes the other version.
  final VoidCallback onKeep;

  @override
  Widget build(BuildContext context) {
    final lock = this.lock;
    final missingLut = this.missingLut;
    // The desktop develops the preview for the edit of the original.
    final copyHint = photo.copy == null
        ? ''
        : ' If that does not help, this copy may have other lens, detail or highlight '
              'reconstruction settings than its original, whose preview it shares.';
    return Column(
      children: [
        if (lock != null)
          _Notice(switch (lock) {
            EditLock.newerVersion => 'This photo was edited in a newer Rohditor. Update the app to change it.',
            EditLock.unreadable => 'The edits of this photo cannot be read, so it cannot be changed here.',
          })
        else if (photo.otherVersions > 0)
          _versions(photo.otherVersions),
        if (missingLut != null)
          _Notice(
            'The LUT "$missingLut" is not on this phone, so the photo looks different on the '
            'computer. Open the photo there to send the LUT.',
          ),
        if (photo.smartPreview == SmartPreviewStatus.outOfDate)
          _Notice(
            'This preview is out of date, so the photo may look different on the computer. To '
            'update it, open its folder in Rohditor there, with “Write smart previews” on in '
            'the settings.'
            '$copyHint',
          ),
      ],
    );
  }

  Widget _versions(int others) {
    return Column(
      children: [
        _Notice(
          others == 1
              ? 'Edited on two devices. Compare the versions and keep one; the other is deleted.'
              : 'There are ${others + 1} versions of this edit. Compare them and keep one; the '
                    'others are deleted.',
        ),
        Wrap(
          spacing: 8,
          children: [
            TextButton(
              onPressed: enabled ? onUseOther : null,
              child: const Text('Use the other version'),
            ),
            TextButton(
              onPressed: enabled ? onKeep : null,
              child: const Text('Keep this version'),
            ),
          ],
        ),
      ],
    );
  }
}

class _Notice extends StatelessWidget {
  const _Notice(this.text);

  final String text;

  @override
  Widget build(BuildContext context) {
    return Container(
      width: double.infinity,
      margin: const EdgeInsets.fromLTRB(16, 8, 16, 0),
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
      decoration: BoxDecoration(
        color: AppColors.page,
        borderRadius: BorderRadius.circular(14),
      ),
      child: Text(
        text,
        style: const TextStyle(fontSize: 13, color: AppColors.secondaryText),
      ),
    );
  }
}
