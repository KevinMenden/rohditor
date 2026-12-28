import 'dart:io';

import 'package:material_ui/material_ui.dart';

import '../look/app_theme.dart';
import '../src/rust/api.dart';
import 'thumbnail_queue.dart';
import 'thumbnails.dart';

/// The thumbnail of a photo, or [empty] when there is none.
///
/// It keeps to the version of the photo that it was first built with, so give it or a parent the
/// [Thumbnails.version] as a key.
class PhotoThumbnail extends StatefulWidget {
  const PhotoThumbnail({
    super.key,
    required this.photo,
    required this.thumbnails,
    required this.fit,
    this.empty,
    this.onFailed,
  });

  final Photo photo;
  final Thumbnails thumbnails;
  final BoxFit fit;
  final Widget? empty;

  /// Called when the photo has a smart preview that cannot be read.
  final VoidCallback? onFailed;

  @override
  State<PhotoThumbnail> createState() => _PhotoThumbnailState();
}

class _PhotoThumbnailState extends State<PhotoThumbnail> {
  ThumbnailRequest? _request;
  String? _path;
  bool _failed = false;

  @override
  void initState() {
    super.initState();
    if (!hasSmartPreview(widget.photo)) {
      _path = widget.photo.keptThumbnail;
      return;
    }
    _path = widget.thumbnails.path(widget.photo);
    _request = widget.thumbnails.request(widget.photo);
    if (_request case final request?) _show(request);
  }

  @override
  void dispose() {
    _request?.cancel();
    super.dispose();
  }

  Future<void> _show(ThumbnailRequest request) async {
    try {
      final path = await request.path;
      if (mounted) setState(() => _path = path);
    } catch (error) {
      debugPrint('thumbnail of ${widget.photo.name}: $error');
      if (!mounted) return;
      setState(() => _failed = true);
      widget.onFailed?.call();
    }
  }

  @override
  Widget build(BuildContext context) {
    final path = _path;
    if (path != null && !_failed) {
      return Image.file(
        File(path),
        fit: widget.fit,
        gaplessPlayback: true,
        frameBuilder: _fadeIn,
      );
    }
    final pending = hasSmartPreview(widget.photo) && !_failed;
    return pending
        ? const SizedBox.shrink()
        : widget.empty ?? const SizedBox.shrink();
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
