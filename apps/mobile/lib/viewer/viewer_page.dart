import 'dart:async';
import 'dart:math';
import 'dart:ui' as ui;

import 'package:material_ui/material_ui.dart';

import '../src/rust/api.dart';
import '../src/rust/open_photo.dart';
import 'photo_transform.dart';

/// Shows one photo with its edits, to zoom with two fingers and move with one.
///
/// It is rendered at the size of the screen first, and at the full size of its smart preview once
/// the user zooms in. The smart preview is in memory only while this page is open.
class ViewerPage extends StatefulWidget {
  const ViewerPage({super.key, required this.photo});

  final Photo photo;

  @override
  State<ViewerPage> createState() => _ViewerPageState();
}

class _ViewerPageState extends State<ViewerPage> with WidgetsBindingObserver {
  final _transform = PhotoTransform();
  OpenPhoto? _open;
  ui.Image? _image;
  String? _error;
  bool _rendering = false;

  /// Long edge that [_image] was asked for, 0 without one.
  int _renderedEdge = 0;

  /// Long edge in device pixels of the photo fitted to the screen.
  int _fittedEdge = 0;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _transform.addListener(_renderIfNeeded);
    unawaited(_load());
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _transform.dispose();
    _image?.dispose();
    // A render that still runs keeps the photo alive in Rust until it is done.
    _open?.dispose();
    super.dispose();
  }

  bool get _zoomed => _transform.scale > 1.01;

  /// Give up the full-size render. The one for the screen comes back with the next frame.
  @override
  void didHaveMemoryPressure() {
    // Zooming back out also drops a full-size render that is still running.
    _transform.value = Matrix4.identity();
    if (_renderedEdge <= _fittedEdge) return;
    setState(() {
      _image?.dispose();
      _image = null;
      _renderedEdge = 0;
    });
  }

  Future<void> _load() async {
    final photo = widget.photo;
    try {
      final open = await openPhoto(rawFile: photo.rawFile, copy: photo.copy);
      if (!mounted) return open.dispose();
      setState(() => _open = open);
    } catch (error) {
      if (mounted) setState(() => _error = '$error');
    }
  }

  /// Render again when the photo is shown larger than its last render.
  Future<void> _renderIfNeeded() async {
    final open = _open;
    if (open == null || _rendering || _error != null || _fittedEdge == 0) {
      return;
    }
    final full = max(open.width, open.height);
    final zoomed = _zoomed;
    final wanted = zoomed ? full : min(_fittedEdge, full);
    if (_renderedEdge >= wanted) return;

    _rendering = true;
    try {
      final watch = Stopwatch()..start();
      final rendered = await open.render(longEdge: wanted);
      final image = await _toImage(rendered);
      debugPrint(
        'viewer: ${rendered.width}x${rendered.height} rendered in '
        '${rendered.renderMicros ~/ 1000} ms, ready in ${watch.elapsedMilliseconds} ms',
      );
      if (!mounted) return image.dispose();
      if (zoomed && !_zoomed) {
        // Rendered for a zoom that is over. Do not keep that many pixels.
        image.dispose();
      } else {
        setState(() {
          _image?.dispose();
          _image = image;
          _renderedEdge = wanted;
        });
      }
    } catch (error) {
      if (mounted) setState(() => _error = '$error');
    } finally {
      _rendering = false;
    }
    // The user may have zoomed in, or turned the phone, meanwhile.
    if (mounted) unawaited(_renderIfNeeded());
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      backgroundColor: Colors.black,
      appBar: AppBar(title: Text(widget.photo.name)),
      body: SafeArea(child: _body(context)),
    );
  }

  Widget _body(BuildContext context) {
    final open = _open;
    final error = _error;
    if (error != null) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(32),
          child: Text(error, textAlign: TextAlign.center),
        ),
      );
    }
    if (open == null) return const Center(child: CircularProgressIndicator());
    final size = Size(open.width.toDouble(), open.height.toDouble());
    final pixelRatio = MediaQuery.devicePixelRatioOf(context);
    return LayoutBuilder(
      builder: (_, constraints) {
        final fitted = applyBoxFit(
          BoxFit.contain,
          size,
          constraints.biggest,
        ).destination;
        _fittedEdge = (fitted.longestSide * pixelRatio).round();
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted) unawaited(_renderIfNeeded());
        });
        // Until a pixel of the smart preview covers three of the screen.
        final maxScale = max(1.0, 3 * size.longestSide / _fittedEdge);
        _transform.layout(constraints.biggest, fitted, maxScale);
        final image = _image;
        return InteractiveViewer(
          transformationController: _transform,
          minScale: 1,
          maxScale: maxScale,
          // The controller keeps the photo in view.
          boundaryMargin: const EdgeInsets.all(double.infinity),
          child: Center(
            child: SizedBox.fromSize(
              size: fitted,
              child: image == null
                  ? const Center(child: CircularProgressIndicator())
                  : RawImage(
                      image: image,
                      fit: BoxFit.fill,
                      filterQuality: FilterQuality.medium,
                    ),
            ),
          ),
        );
      },
    );
  }
}

Future<ui.Image> _toImage(RenderedPhoto photo) {
  final completer = Completer<ui.Image>();
  ui.decodeImageFromPixels(
    photo.rgba,
    photo.width,
    photo.height,
    ui.PixelFormat.rgba8888,
    completer.complete,
  );
  return completer.future;
}
