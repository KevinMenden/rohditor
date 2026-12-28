import 'dart:io';

import 'package:material_ui/material_ui.dart';

import '../look/app_theme.dart';
import '../src/rust/api.dart';
import 'thumbnail_cache.dart';
import 'thumbnail_queue.dart';

/// Long edge of a thumbnail in pixels: sharp in a row of a dense phone screen.
const thumbnailLongEdge = 512;

/// A photo in the library: its thumbnail, and a badge when its smart preview is not up to date or
/// there is another version of its edit. One that does not open is a grey tile with its name.
class PhotoTile extends StatefulWidget {
  const PhotoTile({
    super.key,
    required this.photo,
    required this.version,
    required this.queue,
    required this.thumbnails,
    required this.thumbnailFolder,
    required this.onOpen,
  });

  final Photo photo;

  /// Another one for each state of the photo that needs a new thumbnail.
  final Object version;
  final ThumbnailQueue queue;
  final ThumbnailCache thumbnails;
  final String thumbnailFolder;
  final VoidCallback onOpen;

  @override
  State<PhotoTile> createState() => _PhotoTileState();
}

class _PhotoTileState extends State<PhotoTile> {
  ThumbnailRequest? _request;
  String? _path;
  bool _failed = false;
  bool _pressed = false;

  PhotoId get _id => (widget.photo.rawFile, widget.photo.copy);

  bool get _hasSmartPreview => switch (widget.photo.smartPreview) {
    SmartPreviewStatus.current || SmartPreviewStatus.outOfDate => true,
    SmartPreviewStatus.inCloud ||
    SmartPreviewStatus.missing ||
    SmartPreviewStatus.tooOld ||
    SmartPreviewStatus.tooNew ||
    SmartPreviewStatus.unreadable => false,
  };

  /// Opening one that is in the cloud downloads it.
  bool get _opens =>
      _hasSmartPreview ||
      widget.photo.smartPreview == SmartPreviewStatus.inCloud;

  @override
  void initState() {
    super.initState();
    if (!_hasSmartPreview) return;
    _path = widget.thumbnails.path(_id);
    if (!widget.thumbnails.isCurrent(_id, widget.version)) _load();
  }

  @override
  void dispose() {
    _request?.cancel();
    super.dispose();
  }

  Future<void> _load() async {
    final photo = widget.photo;
    final request = widget.queue.add(
      () => thumbnail(
        rawFile: photo.rawFile,
        copy: photo.copy,
        longEdge: thumbnailLongEdge,
        cacheFolder: widget.thumbnailFolder,
      ),
    );
    _request = request;
    try {
      final path = await request.path;
      widget.thumbnails.add(_id, widget.version, path);
      if (mounted) setState(() => _path = path);
    } catch (error) {
      debugPrint('thumbnail of ${photo.name}: $error');
      if (mounted) setState(() => _failed = true);
    }
  }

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
    final path = _path;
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
                if (path != null && !_failed)
                  Image.file(
                    File(path),
                    fit: BoxFit.cover,
                    gaplessPlayback: true,
                    frameBuilder: _fadeIn,
                  )
                else if (!_hasSmartPreview || _failed)
                  _Name(photo.name),
                if (state != null)
                  Align(alignment: Alignment.topRight, child: _Badge(state.$1)),
              ],
            ),
          ),
        ),
      ),
    );
  }

  void _tap() => _opens ? widget.onOpen() : _explain();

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

  Widget _fadeIn(BuildContext context, Widget image, int? frame, bool atOnce) {
    if (atOnce) return image;
    return AnimatedOpacity(
      duration: motion(context),
      opacity: frame == null ? 0 : 1,
      child: image,
    );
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
