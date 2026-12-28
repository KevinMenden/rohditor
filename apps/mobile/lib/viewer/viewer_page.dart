import 'dart:async';
import 'dart:math';
import 'dart:ui' as ui;

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../cloud/photo_sync.dart';
import '../edit/edit_panel.dart';
import '../look/app_theme.dart';
import '../look/collapsible.dart';
import '../src/rust/api.dart';
import '../src/rust/open_photo.dart';
import 'hold_detector.dart';
import 'original_photo.dart';
import 'photo_notices.dart';
import 'photo_transform.dart';
import 'rendered_image.dart';
import 'share_photo.dart';
import 'viewer_bars.dart';

/// Long edge of the renders while the dial is dragged: small enough to follow the finger.
const dragLongEdge = 720;

/// Shows one photo with its edits, to zoom with two fingers and move with one, and to edit it.
/// A tap on the photo hides everything else, and holding it shows it without its edits.
///
/// It is rendered at the size of the screen first, at the full size of its smart preview once the
/// user zooms in, and smaller while the dial moves. The smart preview is in memory only while this
/// page is open. Changes are saved as soon as they are made. When a sync brings another edit of the
/// photo, that one is shown.
class ViewerPage extends StatefulWidget {
  const ViewerPage({
    super.key,
    required this.photo,
    required this.sync,
    required this.onChanged,
  });

  final Photo photo;
  final PhotoSync sync;

  /// Called after the page closed and everything is saved, if the photo was changed.
  final VoidCallback onChanged;

  @override
  State<ViewerPage> createState() => _ViewerPageState();
}

class _ViewerPageState extends State<ViewerPage> with WidgetsBindingObserver {
  final _transform = PhotoTransform();
  final _original = OriginalPhoto();
  OpenPhoto? _open;
  ui.Image? _image;
  String? _error;
  bool _rendering = false;

  /// Long edge that [_image] was asked for, 0 without one.
  int _renderedEdge = 0;

  /// Counts the changes to the edit, and which of them [_image] shows; -1 before the first render.
  int _revision = 0;
  int _renderedRevision = -1;
  bool _dragging = false;
  bool _editing = false;

  /// Whether the bars around the photo are shown while it is not edited.
  bool _showsBars = true;

  /// The adjustment that the dial changes.
  Adjustment _adjustment = Adjustment.exposure;

  /// Whether the photo is being written for another app, or the share sheet is open.
  bool _sharing = false;

  /// The photo as it was read last.
  late Photo _photo = widget.photo;

  /// The version of the photos on the phone that [_photo] is from.
  late int _photosVersion;

  /// Completes when everything is written to the sidecar. Writes run one after the other, so that
  /// the last change wins.
  Future<void> _written = Future.value();
  bool _changed = false;

  /// Outlives the page, so that a change that fails to be saved after it closed is reported too.
  late ScaffoldMessengerState _messenger;

  /// Whether the other version was asked for and is not open yet.
  bool _switching = false;

  /// Completes when the photo is read again. One runs after the other, so that the last one shows
  /// what is on disk.
  Future<void> _refreshed = Future.value();

  /// Long edge in device pixels of the photo fitted to the whole screen. Bars that come and go change
  /// the size of the photo, but not that of its render.
  int _fittedEdge = 0;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _transform.addListener(_renderIfNeeded);
    _photosVersion = widget.sync.photosVersion;
    widget.sync.addListener(_syncChanged);
    unawaited(_load());
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _messenger = ScaffoldMessenger.of(context);
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    widget.sync.removeListener(_syncChanged);
    _transform.dispose();
    _original.dispose();
    _image?.dispose();
    // The page can close in the middle of a drag. Everything else is on its way already.
    if (_dragging) _save();
    final open = _open;
    final onChanged = widget.onChanged;
    unawaited(
      _written.then((_) {
        // A render that still runs keeps the photo alive in Rust until it is done.
        open?.dispose();
        if (_changed) onChanged();
      }),
    );
    super.dispose();
  }

  bool get _zoomed => _transform.scale > 1.01;

  /// Give up the original and the full-size render. The one for the screen comes back with the next
  /// frame.
  @override
  void didHaveMemoryPressure() {
    _original.forget();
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
      if (photo.smartPreview == SmartPreviewStatus.inCloud) {
        await widget.sync.openPreview(photo);
        // The library has a photo to show now.
        _changed = true;
        if (!mounted) return widget.onChanged();
        await _readPhoto();
      } else {
        unawaited(
          widget.sync.openPreview(photo).catchError((Object error) {
            debugPrint('viewer: noting the use of ${photo.name}: $error');
          }),
        );
      }
      final open = await openPhoto(rawFile: photo.rawFile, copy: photo.copy);
      if (!mounted) return open.dispose();
      setState(() => _open = open);
      // A sync may have changed the photo meanwhile, which [_syncChanged] skips until now.
      unawaited(_refresh());
    } catch (error) {
      if (mounted) setState(() => _error = '$error');
    }
  }

  void _syncChanged() {
    final version = widget.sync.photosVersion;
    if (version == _photosVersion) return;
    _photosVersion = version;
    if (_open != null) unawaited(_refresh());
  }

  /// Read the photo again, unless it is written to meanwhile.
  Future<void> _readPhoto() async {
    await _written;
    final written = _written;
    final photo = await readPhoto(
      rawFile: widget.photo.rawFile,
      copy: widget.photo.copy,
    );
    if (!mounted || written != _written) return;
    setState(() => _photo = photo);
  }

  /// Show the photo as it is on disk now. A change that the user makes meanwhile goes first; saving
  /// it keeps the other edit as a snapshot.
  Future<void> _refresh() => _refreshed = _refreshed.then((_) => _reopen());

  Future<void> _reopen() async {
    try {
      await _readPhoto();
      final before = _open;
      final revision = _revision;
      if (!mounted || before == null || !await before.isOutdated()) return;
      final photo = widget.photo;
      final open = await openPhoto(rawFile: photo.rawFile, copy: photo.copy);
      // A dial that is held still has a value that only [before] knows, in the same revision.
      if (!mounted || _dragging || revision != _revision || before != _open) {
        return open.dispose();
      }
      setState(() {
        _open = open;
        _error = null;
        _revision++;
      });
      _original.forget();
      // A render that still runs keeps the old one alive in Rust until it is done.
      before.dispose();
      unawaited(_renderIfNeeded());
    } catch (error) {
      debugPrint('viewer: reading ${widget.photo.name} again: $error');
      // What is shown may not be the version on disk, so do not let the user keep it.
      if (mounted && _switching) setState(() => _error = '$error');
    }
  }

  void _useOtherVersion() {
    final photo = widget.photo;
    _changed = true;
    setState(() => _switching = true);
    _write(
      () => useOtherVersion(
        rawFile: photo.rawFile,
        copy: photo.copy,
        device: deviceName,
      ),
    );
    unawaited(
      _refresh().then((_) {
        if (mounted) setState(() => _switching = false);
      }),
    );
  }

  void _keepThisVersion() {
    final open = _open!;
    final others = _photo.otherVersions;
    _changed = true;
    _write(() async {
      // Rust keeps only what is still on disk, and here only what is still on the screen.
      if (mounted && open != _open) return;
      await open.keepThisVersion(otherVersions: others);
    });
    unawaited(_refresh());
  }

  /// Write to the sidecar after the writes before, and say so when it fails.
  void _write(Future<void> Function() write) {
    _written = _written.then((_) async {
      try {
        await write();
      } catch (error) {
        debugPrint('viewer: saving ${widget.photo.name}: $error');
        if (!_messenger.mounted) return;
        _messenger.showSnackBar(
          SnackBar(content: Text('Could not save: $error')),
        );
      }
    });
  }

  void _save() {
    final open = _open!;
    _write(open.save);
  }

  /// Make a [change] to the edit and show it.
  void _edit(void Function(OpenPhoto open) change, {bool dragging = false}) {
    setState(() {
      change(_open!);
      _dragging = dragging;
      _changed = true;
      _revision++;
    });
    if (!dragging) _save();
    unawaited(_renderIfNeeded());
  }

  /// Hand the photo as it is edited now to another app.
  Future<void> _share() async {
    setState(() => _sharing = true);
    try {
      await sharePhoto(_open!);
    } catch (error) {
      debugPrint('viewer: sharing ${widget.photo.name}: $error');
      if (_messenger.mounted) {
        _messenger.showSnackBar(
          SnackBar(content: Text('Could not share: $error')),
        );
      }
    } finally {
      if (mounted) setState(() => _sharing = false);
    }
  }

  /// Render again when the edit changed, or the photo is shown larger than its last render.
  Future<void> _renderIfNeeded() async {
    final open = _open;
    if (open == null || _rendering || _error != null || _fittedEdge == 0) {
      return;
    }
    final full = max(open.width, open.height);
    final fitted = min(_fittedEdge, full);
    final inFull = _zoomed && !_dragging;
    final wanted = _dragging
        ? min(dragLongEdge, fitted)
        : inFull
        ? full
        : fitted;
    final revision = _revision;
    if (_renderedRevision == revision && _renderedEdge >= wanted) return;

    _rendering = true;
    try {
      final watch = Stopwatch()..start();
      final rendered = await open.render(longEdge: wanted);
      final image = await toImage(rendered);
      debugPrint(
        'viewer: ${rendered.width}x${rendered.height} rendered in '
        '${rendered.renderMicros ~/ 1000} ms, ready in ${watch.elapsedMilliseconds} ms',
      );
      if (!mounted) return image.dispose();
      if (inFull && !_zoomed) {
        // Rendered for a zoom that is over. Do not keep that many pixels.
        image.dispose();
      } else {
        setState(() {
          _image?.dispose();
          _image = image;
          _renderedEdge = wanted;
          _renderedRevision = revision;
        });
      }
    } catch (error) {
      if (mounted) setState(() => _error = '$error');
    } finally {
      _rendering = false;
    }
    // The user may have zoomed in, turned the phone or moved the dial meanwhile.
    if (mounted) unawaited(_renderIfNeeded());
  }

  @override
  Widget build(BuildContext context) {
    final open = _error == null ? _open : null;
    final lock = open?.editLock;
    final edit = open != null && lock == null ? open.editState : null;
    final editing = _editing && edit != null;
    final sideways = MediaQuery.orientationOf(context) == Orientation.landscape;
    final showsBars = editing ? !_dragging : _showsBars;
    return PopScope(
      // Back ends the editing first.
      canPop: !editing,
      onPopInvokedWithResult: (popped, _) {
        if (!popped) _stopEditing();
      },
      child: AnnotatedRegion(
        value: SystemUiOverlayStyle.light,
        child: Scaffold(
          backgroundColor: AppColors.photo,
          body: SafeArea(
            child: Column(
              children: [
                Collapsible(
                  visible: showsBars,
                  child: editing
                      ? _editTopBar(edit)
                      : ViewerTopBar(
                          name: widget.photo.name,
                          // There is no room below the photo then.
                          trailing: sideways && open != null
                              ? _actions(edit, small: true)
                              : null,
                        ),
                ),
                Expanded(
                  child: Flex(
                    direction: sideways ? Axis.horizontal : Axis.vertical,
                    children: [
                      Expanded(child: _touchable(_picture(context), editing)),
                      if (editing)
                        SizedBox(
                          width: sideways ? 340 : null,
                          // At the bottom, so that the dial stays under the finger when the
                          // rest makes room.
                          child: Align(
                            alignment: Alignment.bottomCenter,
                            heightFactor: sideways ? null : 1,
                            child: _panel(edit),
                          ),
                        ),
                    ],
                  ),
                ),
                if (open != null && !editing)
                  Collapsible(
                    visible: showsBars,
                    child: _bottom(open, edit, sideways),
                  ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  void _startEditing() => setState(() => _editing = true);

  void _stopEditing() => setState(() {
    _editing = false;
    _showsBars = true;
  });

  /// Lets a tap on the [photo] hide and show the bars, and holding it show the original.
  Widget _touchable(Widget photo, bool editing) => HoldDetector(
    onTap: editing ? null : () => setState(() => _showsBars = !_showsBars),
    onHold: _showOriginal,
    onRelease: _original.hide,
    child: OriginalLabel(original: _original, child: photo),
  );

  void _showOriginal() {
    final open = _open;
    if (open == null || _image == null || _error != null) return;
    final full = max(open.width, open.height);
    unawaited(_original.show(open, min(_fittedEdge, full)));
  }

  /// What can be done with the open photo: only to share it without an [edit], as when it is locked.
  Widget _actions(EditState? edit, {bool small = false}) => ViewerActions(
    onShare: _sharing ? null : _share,
    onEdit: edit == null ? null : _startEditing,
    small: small,
  );

  Widget _editTopBar(EditState edit) => EditTopBar(
    edit: edit,
    chosen: _adjustment,
    onUndo: () => _edit((open) => open.undo()),
    onRedo: () => _edit((open) => open.redo()),
    onReset: _reset,
    onResetAll: () => _edit((open) => open.resetAdjustments()),
    onDone: _stopEditing,
  );

  /// What there is to know about the open photo, and what can be done with it.
  Widget _bottom(OpenPhoto open, EditState? edit, bool sideways) => Column(
    children: [
      PhotoNotices(
        photo: _photo,
        lock: open.editLock,
        missingLut: open.missingLut,
        // Only about the version that is on the screen.
        enabled: !_switching && _renderedRevision == _revision,
        onUseOther: _useOtherVersion,
        onKeep: _keepThisVersion,
      ),
      if (!sideways)
        Padding(
          padding: const EdgeInsets.symmetric(vertical: 12),
          child: _actions(edit),
        ),
    ],
  );

  Widget _panel(EditState edit) => EditPanel(
    adjustments: edit.adjustments,
    chosen: _adjustment,
    dragging: _dragging,
    onChoose: (adjustment) => setState(() => _adjustment = adjustment),
    onDrag: (value) => _edit(
      (open) => open.dragAdjustment(adjustment: _adjustment, value: value),
      dragging: true,
    ),
    onDragEnd: () => _edit((open) => open.finishDrag()),
    onReset: _reset,
  );

  void _reset() =>
      _edit((open) => open.resetAdjustment(adjustment: _adjustment));

  Widget _picture(BuildContext context) {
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
    if (open == null) {
      return const Center(child: CircularProgressIndicator.adaptive());
    }
    final size = Size(open.width.toDouble(), open.height.toDouble());
    final screen = applyBoxFit(
      BoxFit.contain,
      size,
      MediaQuery.sizeOf(context),
    ).destination;
    final pixelRatio = MediaQuery.devicePixelRatioOf(context);
    _fittedEdge = (screen.longestSide * pixelRatio).round();
    return LayoutBuilder(
      builder: (_, constraints) {
        final fitted = applyBoxFit(
          BoxFit.contain,
          size,
          constraints.biggest,
        ).destination;
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted) unawaited(_renderIfNeeded());
        });
        // Until a pixel of the smart preview covers three of the screen.
        final maxScale = max(
          1.0,
          3 * size.longestSide / (fitted.longestSide * pixelRatio),
        );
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
                  ? const Center(child: CircularProgressIndicator.adaptive())
                  : ListenableBuilder(
                      listenable: _original,
                      builder: (_, _) => RawImage(
                        image: _original.shown ?? image,
                        fit: BoxFit.fill,
                        filterQuality: FilterQuality.medium,
                      ),
                    ),
            ),
          ),
        );
      },
    );
  }
}
