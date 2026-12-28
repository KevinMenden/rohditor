import 'dart:async';
import 'dart:math';
import 'dart:ui' as ui;

import 'package:flutter/widgets.dart';

import '../cloud/photo_sync.dart';
import '../src/rust/api.dart';
import '../src/rust/open_photo.dart';
import 'before_photo.dart';
import 'photo_transform.dart';
import 'rendered_image.dart';

/// Long edge of the renders while the dial is dragged: small enough to follow the finger.
const dragLongEdge = 720;

/// One photo of the viewer: it is loaded, rendered, edited, saved, and kept as it is on disk.
///
/// It is rendered at the size of the screen first, at the full size of its smart preview once the
/// user zooms in, and smaller while the dial moves. The smart preview is in memory from [load] until
/// [close]. Changes are saved as soon as they are made. When a sync brings another edit of the
/// photo, that one is shown.
class ViewedPhoto extends ChangeNotifier {
  ViewedPhoto({
    required this._photo,
    required this._sync,
    required this._screen,
    required this._say,
    required this._onChanged,
    Future<void>? saved,
  }) : _photosVersion = _sync.photosVersion,
       _written = saved ?? Future.value() {
    transform.addListener(_renderIfNeeded);
    _sync.addListener(_syncChanged);
    // The list of photos may be from before it was downloaded.
    if (_inCloud) unawaited(_readArrived());
  }

  final PhotoSync _sync;

  /// Tells the user something, also after this is closed.
  final ValueChanged<String> _say;

  /// Called once everything is saved, by [report] or after this is closed, if there was a change.
  final VoidCallback _onChanged;

  /// How the photo is zoomed and moved.
  final transform = PhotoTransform();

  /// The photo without its edits.
  final before = BeforePhoto();

  /// The photo as it was read last.
  Photo get photo => _photo;
  Photo _photo;

  /// The photo in Rust, `null` until it is loaded.
  OpenPhoto? get open => _open;
  OpenPhoto? _open;

  /// The last render.
  ui.Image? get image => _image;
  ui.Image? _image;

  /// Why the photo cannot be shown.
  String? get error => _error;
  String? _error;

  /// Whether an adjustment is being dragged.
  bool get dragging => _dragging;
  bool _dragging = false;

  /// Whether the version of the edit on disk is the one on the screen, and not about to change.
  bool get showsVersion => !_switching && _renderedRevision == _revision;

  /// Size of the screen in device pixels. Bars that come and go change the size of the photo, but
  /// not that of its render.
  Size _screen;
  set screen(Size size) {
    if (size == _screen) return;
    _screen = size;
    unawaited(_renderIfNeeded());
  }

  /// Completes when all changes so far are saved.
  Future<void> get saved => _written;

  bool _closed = false;
  bool _loadStarted = false;
  bool _previewKept = false;
  bool _rendering = false;

  /// Long edge that [_image] was asked for, 0 without one.
  int _renderedEdge = 0;

  /// Counts the changes to the edit, and which of them [_image] shows; -1 before the first render.
  int _revision = 0;
  int _renderedRevision = -1;

  /// The version of the photos on the phone that [_photo] is from.
  int _photosVersion;

  /// Completes when everything is written to the sidecar. Writes run one after the other, so that
  /// the last change wins. Begins with those of the last time that the photo was open.
  Future<void> _written;
  bool _changed = false;

  /// Whether the other version was asked for and is not open yet.
  bool _switching = false;

  /// Completes when the photo is read again. One runs after the other, so that the last one shows
  /// what is on disk.
  Future<void> _refreshed = Future.value();

  /// Give up what is in memory, once everything is saved. Widgets that still show this need no more
  /// than that until [dispose].
  void close() {
    // The page can close in the middle of a drag. Everything else is on its way already.
    if (_dragging) _save();
    _closed = true;
    _sync.removeListener(_syncChanged);
    _image?.dispose();
    _image = null;
    before.forget();
    final open = _open;
    _open = null;
    // A render that still runs keeps the photo alive in Rust until it is done.
    unawaited(_written.then((_) => open?.dispose()));
    report();
  }

  @override
  void dispose() {
    if (!_closed) close();
    transform.dispose();
    before.dispose();
    super.dispose();
  }

  /// Say that the photo was changed, once everything is saved.
  void report() {
    unawaited(
      _written.then((_) {
        if (!_changed) return;
        _changed = false;
        _onChanged();
      }),
    );
  }

  /// Zoom out and give up the full-size render.
  void zoomOut() {
    // This also drops a full-size render that is still running.
    transform.value = Matrix4.identity();
    if (_open == null || _renderedEdge <= _fittedEdge(_open!)) return;
    _image?.dispose();
    _image = null;
    _renderedEdge = 0;
    notifyListeners();
    unawaited(_renderIfNeeded());
  }

  bool get _inCloud => _photo.smartPreview == SmartPreviewStatus.inCloud;

  /// Whether [load] has something to do: not before a smart preview in the cloud is here. It also
  /// says why one that is here cannot be shown.
  bool get canLoad => !_loadStarted && !_inCloud;

  /// Decode the smart preview and render it. Completes when the photo can be shown.
  Future<void> load() async {
    _loadStarted = true;
    try {
      await _written;
      if (_closed) return;
      final open = await openPhoto(rawFile: _photo.rawFile, copy: _photo.copy);
      if (_closed) return open.dispose();
      _open = open;
      notifyListeners();
      // A sync may have changed the photo meanwhile, which [_syncChanged] skips until now.
      unawaited(_refresh());
      await _renderIfNeeded();
    } catch (error) {
      _fail(error);
    }
  }

  /// Download the smart preview if it is not here, and keep it longer than those of photos that are
  /// not looked at.
  Future<void> keepPreview() async {
    if (_previewKept) return;
    _previewKept = true;
    final photo = _photo;
    if (!_inCloud) {
      try {
        await _sync.openPreview(photo);
        if (_closed || _open != null || _error == null) return;
        // It made room for other photos after the library was read, and is here again now.
        _error = null;
        _loadStarted = false;
        notifyListeners();
      } catch (error) {
        // Try again when the user comes back to it.
        _previewKept = false;
        debugPrint('viewer: noting the use of ${photo.name}: $error');
      }
      return;
    }
    if (_error != null) {
      _error = null;
      notifyListeners();
    }
    try {
      await _sync.openPreview(photo);
      // The library has a photo to show now.
      _changed = true;
      if (_closed) return report();
      await _readPhoto();
    } catch (error) {
      // Try again when the user comes back to it.
      _previewKept = false;
      _fail(error);
    }
  }

  /// Notice that a sync has downloaded the smart preview.
  Future<void> _readArrived() async {
    try {
      final photo = await readPhoto(rawFile: _photo.rawFile, copy: _photo.copy);
      if (_closed || !_inCloud) return;
      // Reading it does not tell whether the cloud has one.
      if (photo.smartPreview
          case SmartPreviewStatus.missing || SmartPreviewStatus.inCloud) {
        return;
      }
      _photo = photo;
      _error = null;
      notifyListeners();
    } catch (error) {
      debugPrint('viewer: reading ${_photo.name}: $error');
    }
  }

  void _fail(Object error) {
    if (_closed) return;
    _error = '$error';
    notifyListeners();
  }

  void _syncChanged() {
    final version = _sync.photosVersion;
    if (version == _photosVersion) return;
    _photosVersion = version;
    if (_open != null) {
      unawaited(_refresh());
    } else if (_inCloud) {
      unawaited(_readArrived());
    }
  }

  /// Read the photo again, unless it is written to meanwhile.
  Future<void> _readPhoto() async {
    await _written;
    final written = _written;
    final photo = await readPhoto(rawFile: _photo.rawFile, copy: _photo.copy);
    if (_closed || written != _written) return;
    _photo = photo;
    notifyListeners();
  }

  /// Show the photo as it is on disk now. A change that the user makes meanwhile goes first; saving
  /// it keeps the other edit as a snapshot.
  Future<void> _refresh() => _refreshed = _refreshed.then((_) => _reopen());

  Future<void> _reopen() async {
    if (_closed) return;
    try {
      await _readPhoto();
      final before = _open;
      final revision = _revision;
      if (_closed || before == null || !await before.isOutdated()) return;
      final open = await openPhoto(rawFile: _photo.rawFile, copy: _photo.copy);
      // A dial that is held still has a value that only [before] knows, in the same revision.
      if (_closed || _dragging || revision != _revision || before != _open) {
        return open.dispose();
      }
      _open = open;
      _error = null;
      _revision++;
      this.before.forget();
      notifyListeners();
      // A render that still runs keeps the old one alive in Rust until it is done.
      before.dispose();
      unawaited(_renderIfNeeded());
    } catch (error) {
      debugPrint('viewer: reading ${_photo.name} again: $error');
      // What is shown may not be the version on disk, so do not let the user keep it.
      if (_switching) _fail(error);
    }
  }

  /// Show the other version of the edit in place of this one.
  void useOther() {
    final photo = _photo;
    _changed = true;
    _switching = true;
    notifyListeners();
    _write(
      () => useOtherVersion(
        rawFile: photo.rawFile,
        copy: photo.copy,
        device: deviceName,
      ),
    );
    unawaited(
      _refresh().then((_) {
        _switching = false;
        if (!_closed) notifyListeners();
      }),
    );
  }

  /// Delete the other versions of the edit.
  void keepThis() {
    final open = _open!;
    final others = _photo.otherVersions;
    _changed = true;
    _write(() async {
      // Rust keeps only what is still on disk, and here only what is still on the screen.
      if (!_closed && open != _open) return;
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
        debugPrint('viewer: saving ${_photo.name}: $error');
        _say('Could not save: $error');
      }
    });
  }

  void _save() => _write(_open!.save);

  /// Make a [change] to the edit and show it. It is saved unless more follows, as while the dial is
  /// [dragging].
  void edit(void Function(OpenPhoto open) change, {bool dragging = false}) {
    change(_open!);
    _dragging = dragging;
    _changed = true;
    _revision++;
    notifyListeners();
    if (!dragging) _save();
    unawaited(_renderIfNeeded());
  }

  /// Show [before] until it is hidden, if the photo itself is shown.
  void showBefore() {
    final open = _open;
    if (open == null || _image == null || _error != null) return;
    unawaited(before.show(open, _fittedEdge(open)));
  }

  /// Long edge of [open] fitted to the whole screen, or all of it if that is less.
  int _fittedEdge(OpenPhoto open) => min(
    max(open.width, open.height),
    applyBoxFit(
      BoxFit.contain,
      Size(open.width.toDouble(), open.height.toDouble()),
      _screen,
    ).destination.longestSide.round(),
  );

  /// Render again when the edit changed, or the photo is shown larger than its last render.
  Future<void> _renderIfNeeded() async {
    final open = _open;
    if (open == null || _rendering || _error != null) return;
    final full = max(open.width, open.height);
    final fitted = _fittedEdge(open);
    final inFull = transform.zoomed && !_dragging;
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
      if (_closed) return image.dispose();
      if (inFull && !transform.zoomed) {
        // Rendered for a zoom that is over. Do not keep that many pixels.
        image.dispose();
      } else {
        _image?.dispose();
        _image = image;
        _renderedEdge = wanted;
        _renderedRevision = revision;
        notifyListeners();
      }
    } catch (error) {
      _fail(error);
    } finally {
      _rendering = false;
    }
    // The user may have zoomed in, turned the phone or moved the dial meanwhile.
    if (!_closed) unawaited(_renderIfNeeded());
  }
}
