import 'package:material_ui/material_ui.dart';

import '../look/app_theme.dart';
import '../src/rust/api.dart';
import 'photo_thumbnail.dart';
import 'thumbnails.dart';

/// A photo in the library: its thumbnail, and a badge when its smart preview is not up to date or
/// there is another version of its edit. One that does not open is a grey tile with its name.
///
/// Give it the [Thumbnails.version] of the photo as a key.
class PhotoTile extends StatefulWidget {
  const PhotoTile({
    super.key,
    required this.photo,
    required this.thumbnails,
    required this.onOpen,
  });

  final Photo photo;
  final Thumbnails thumbnails;
  final VoidCallback onOpen;

  @override
  State<PhotoTile> createState() => _PhotoTileState();
}

class _PhotoTileState extends State<PhotoTile> {
  bool _failed = false;
  bool _pressed = false;

  /// Say why the photo does not open, and what helps.
  void _explain() {
    const onComputer =
        'open the photo in Rohditor on your computer, with “Write smart '
        'previews” on in its settings.';
    final text = switch (widget.photo.smartPreview) {
      SmartPreviewStatus.missing =>
        'This photo has no smart preview yet. To write it, $onComputer',
      SmartPreviewStatus.tooNew =>
        'This smart preview was written by a newer Rohditor. Update this app '
            'to see it.',
      SmartPreviewStatus.tooOld =>
        'This smart preview was written by an older Rohditor. To write it '
            'again, $onComputer',
      _ => 'This smart preview is damaged. To write it again, $onComputer',
    };
    ScaffoldMessenger.of(context)
      ..hideCurrentSnackBar()
      ..showSnackBar(SnackBar(content: Text(text)));
  }

  @override
  Widget build(BuildContext context) {
    final photo = widget.photo;
    final state = _state();
    return Semantics(
      // Also when it is alone in its row, whose node it would merge into.
      container: true,
      label: [photo.name, ?state?.$2].join(', '),
      button: true,
      excludeSemantics: true,
      onTap: _tap,
      child: GestureDetector(
        onTap: _tap,
        onTapDown: (_) => setState(() => _pressed = true),
        onTapUp: (_) => setState(() => _pressed = false),
        onTapCancel: () => setState(() => _pressed = false),
        child: AnimatedScale(
          duration: motion(context),
          curve: motionCurve,
          scale: _pressed ? 0.96 : 1,
          child: ColoredBox(
            color: AppColors.raised,
            child: Stack(
              fit: StackFit.expand,
              children: [
                PhotoThumbnail(
                  photo: photo,
                  thumbnails: widget.thumbnails,
                  fit: BoxFit.cover,
                  empty: _Name(photo.name),
                  onFailed: () => setState(() => _failed = true),
                ),
                if (state != null)
                  Align(alignment: Alignment.topRight, child: _Badge(state.$1)),
              ],
            ),
          ),
        ),
      ),
    );
  }

  void _tap() => canOpen(widget.photo) ? widget.onOpen() : _explain();

  /// What the badge shows and means, if there is something to know about the photo.
  (IconData, String)? _state() {
    const damaged = (Icons.broken_image_outlined, 'Damaged preview');
    if (_failed) return damaged;
    final photo = widget.photo;
    return switch (photo.smartPreview) {
      SmartPreviewStatus.current || SmartPreviewStatus.outOfDate
          when photo.otherVersions > 0 =>
        (Icons.copy_rounded, '${photo.otherVersions + 1} versions'),
      SmartPreviewStatus.current => null,
      SmartPreviewStatus.outOfDate => (Icons.history, 'Out of date'),
      SmartPreviewStatus.inCloud => (
        Icons.cloud_download_outlined,
        'In OneDrive',
      ),
      SmartPreviewStatus.missing => (
        Icons.image_not_supported_outlined,
        'No preview',
      ),
      SmartPreviewStatus.tooOld => (Icons.history, 'Preview too old'),
      SmartPreviewStatus.tooNew => (Icons.system_update, 'Preview too new'),
      SmartPreviewStatus.unreadable => damaged,
    };
  }
}

/// The name of a photo that there is no picture of.
class _Name extends StatelessWidget {
  const _Name(this.name);

  final String name;

  @override
  Widget build(BuildContext context) {
    return Align(
      alignment: Alignment.bottomLeft,
      child: Padding(
        padding: const EdgeInsets.all(8),
        child: Text(
          name,
          maxLines: 2,
          overflow: TextOverflow.ellipsis,
          style: const TextStyle(fontSize: 12, color: AppColors.secondaryText),
        ),
      ),
    );
  }
}

class _Badge extends StatelessWidget {
  const _Badge(this.icon);

  final IconData icon;

  @override
  Widget build(BuildContext context) {
    return Container(
      margin: const EdgeInsets.all(6),
      padding: const EdgeInsets.all(5),
      decoration: BoxDecoration(
        shape: BoxShape.circle,
        color: Colors.black.withValues(alpha: 0.6),
      ),
      child: Icon(icon, size: 14, color: AppColors.text),
    );
  }
}
