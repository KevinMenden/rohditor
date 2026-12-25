import 'dart:io';

import 'package:material_ui/material_ui.dart';

import '../label_color.dart';
import '../src/rust/api.dart';
import 'thumbnail_queue.dart';

/// Long edge of a thumbnail in pixels: sharp in a grid cell of a dense phone screen.
const thumbnailLongEdge = 512;

/// A photo in the grid: its thumbnail with rating, color label and a badge when its smart preview
/// is not up to date or there is another version of its edit.
class PhotoTile extends StatefulWidget {
  const PhotoTile({
    super.key,
    required this.photo,
    required this.queue,
    required this.thumbnailFolder,
    required this.onOpen,
  });

  final Photo photo;
  final ThumbnailQueue queue;
  final String thumbnailFolder;
  final VoidCallback onOpen;

  @override
  State<PhotoTile> createState() => _PhotoTileState();
}

class _PhotoTileState extends State<PhotoTile> {
  ThumbnailRequest? _request;
  String? _path;
  bool _failed = false;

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
    if (_hasSmartPreview) _load();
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
    final badge = _failed
        ? 'Damaged preview'
        : switch (photo.smartPreview) {
            SmartPreviewStatus.current || SmartPreviewStatus.outOfDate
                when photo.otherVersions > 0 =>
              '${photo.otherVersions + 1} versions',
            SmartPreviewStatus.current => null,
            SmartPreviewStatus.outOfDate => 'Out of date',
            SmartPreviewStatus.inCloud => 'In OneDrive',
            SmartPreviewStatus.missing => 'No preview',
            SmartPreviewStatus.tooOld => 'Preview too old',
            SmartPreviewStatus.tooNew => 'Preview too new',
            SmartPreviewStatus.unreadable => 'Damaged preview',
          };
    return Semantics(
      label: photo.name,
      button: true,
      child: InkWell(
        onTap: _opens ? widget.onOpen : _explain,
        child: Column(
          children: [
            Expanded(
              child: Stack(
                fit: StackFit.expand,
                children: [
                  if (path != null)
                    Image.file(File(path), fit: BoxFit.contain)
                  else if (_hasSmartPreview && !_failed)
                    const ColoredBox(color: Colors.white10)
                  else if (photo.smartPreview == SmartPreviewStatus.inCloud)
                    const Icon(Icons.cloud_download_outlined)
                  else
                    const Icon(Icons.image_not_supported_outlined),
                  if (badge != null)
                    Align(alignment: Alignment.topLeft, child: _Badge(badge)),
                ],
              ),
            ),
            _Marks(photo),
          ],
        ),
      ),
    );
  }
}

class _Badge extends StatelessWidget {
  const _Badge(this.text);

  final String text;

  @override
  Widget build(BuildContext context) {
    return Container(
      margin: const EdgeInsets.all(4),
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
      color: Colors.black87,
      child: Text(text, style: Theme.of(context).textTheme.labelSmall),
    );
  }
}

/// The rating and color label below a thumbnail; as high without them, so that rows line up.
class _Marks extends StatelessWidget {
  const _Marks(this.photo);

  final Photo photo;

  @override
  Widget build(BuildContext context) {
    final label = photo.label;
    return SizedBox(
      height: 20,
      child: Row(
        mainAxisAlignment: MainAxisAlignment.center,
        children: [
          if (label != null)
            Padding(
              padding: const EdgeInsets.only(right: 4),
              child: Icon(
                Icons.circle,
                size: 10,
                color: labelColor(label),
                semanticLabel: '${label.name} label',
              ),
            ),
          if (photo.rating > 0)
            Semantics(
              label: '${photo.rating} stars',
              child: Row(
                children: [
                  for (var star = 0; star < photo.rating; star++)
                    const Icon(Icons.star, size: 12),
                ],
              ),
            ),
        ],
      ),
    );
  }
}
