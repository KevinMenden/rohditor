import 'package:material_ui/material_ui.dart';

import '../src/rust/api.dart';

const damagedPreview = (Icons.broken_image_outlined, 'Damaged preview');

/// What there is to know about the smart preview and the edit of [photo], as an icon and in words.
/// `null` when all is well.
(IconData, String)? photoState(Photo photo) => switch (photo.smartPreview) {
  SmartPreviewStatus.current || SmartPreviewStatus.outOfDate
      when photo.otherVersions > 0 =>
    (Icons.copy_rounded, '${photo.otherVersions + 1} versions'),
  SmartPreviewStatus.current => null,
  SmartPreviewStatus.outOfDate => (Icons.history, 'Out of date'),
  SmartPreviewStatus.inCloud => (Icons.cloud_download_outlined, 'In OneDrive'),
  SmartPreviewStatus.missing => (
    Icons.image_not_supported_outlined,
    'No preview',
  ),
  SmartPreviewStatus.tooOld => (Icons.history, 'Preview too old'),
  SmartPreviewStatus.tooNew => (Icons.system_update, 'Preview too new'),
  SmartPreviewStatus.unreadable => damagedPreview,
};
