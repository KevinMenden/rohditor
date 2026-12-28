import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../cloud/photo_sync.dart';
import '../edit/edit_panel.dart';
import '../library/photo_thumbnail.dart';
import '../library/thumbnails.dart';
import '../look/app_theme.dart';
import '../look/collapsible.dart';
import '../src/rust/api.dart';
import '../src/rust/open_photo.dart';
import 'filmstrip.dart';
import 'photo_notices.dart';
import 'photo_pager.dart';
import 'photo_view.dart';
import 'share_photo.dart';
import 'viewed_photo.dart';
import 'viewer_bars.dart';

/// How long a photo stays open before its smart preview is downloaded, so that swiping past it does
/// not.
const _stayDuration = Duration(milliseconds: 400);

/// Shows one of the [photos] with its edits, to look at closely and to edit it. A swipe or the
/// filmstrip goes to the others, a tap on the photo hides everything around it, and holding it shows it
/// without its edits.
///
/// Only the open photo and the ones beside it are in memory, each as a [ViewedPhoto].
class ViewerPage extends StatefulWidget {
  const ViewerPage({
    super.key,
    required this.photos,
    required this.first,
    required this.sync,
    required this.thumbnails,
    required this.onChanged,
  });

  final List<Photo> photos;

  /// The index of the photo to open first.
  final int first;
  final PhotoSync sync;
  final Thumbnails thumbnails;

  /// Called for a photo that was changed, when it is left or its editing ends, and everything is
  /// saved. That can be after the page closed.
  final ValueChanged<Photo> onChanged;

  @override
  State<ViewerPage> createState() => _ViewerPageState();
}

class _ViewerPageState extends State<ViewerPage>
    with WidgetsBindingObserver, SingleTickerProviderStateMixin {
  late final _position = PagerPosition(
    first: widget.first,
    count: widget.photos.length,
    vsync: this,
  );

  /// The photos as they were read last.
  late final _photos = [...widget.photos];

  /// The open photo and those beside it, by their index.
  final _viewed = <int, ViewedPhoto>{};
  late int _index = widget.first;

  /// When everything is saved of the photos that were closed, by their index.
  final _saved = <int, Future<void>>{};

  /// Whether the photos beside the open one are loaded too. Not when memory runs low, until the user
  /// goes to another photo.
  bool _loadsNeighbors = true;
  bool _loading = false;

  /// Runs until the open photo has stayed open for a moment.
  Timer? _stay;

  /// Size of the screen in device pixels.
  Size _screen = Size.zero;
  bool _editing = false;

  /// Whether the bars around the photo are shown while it is not edited.
  bool _showsBars = true;

  /// The adjustment that the dial changes.
  Adjustment _adjustment = Adjustment.exposure;

  /// Whether the photo is being written for another app, or the share sheet is open.
  bool _sharing = false;

  /// Outlives the page, so that a change that fails to be saved after it closed is reported too.
  late ScaffoldMessengerState _messenger;

  ViewedPhoto get _current => _viewed[_index]!;

  Photo _photoAt(int index) => _viewed[index]?.photo ?? _photos[index];

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _position.addListener(_moved);
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _messenger = ScaffoldMessenger.of(context);
    _screen =
        MediaQuery.sizeOf(context) * MediaQuery.devicePixelRatioOf(context);
    if (_viewed.isEmpty) {
      _updateViewed();
      // The user chose this one, so there is no need to wait.
      _stayed();
    }
    for (final viewed in _viewed.values) {
      viewed.screen = _screen;
    }
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _stay?.cancel();
    _position.dispose();
    for (final viewed in _viewed.values) {
      viewed.dispose();
    }
    super.dispose();
  }

  @override
  void didHaveMemoryPressure() {
    _current.before.forget();
    _current.zoomOut();
    setState(() {
      _loadsNeighbors = false;
      for (final index in [_index - 1, _index + 1]) {
        _close(index);
      }
      _updateViewed();
    });
  }

  /// Another photo may be the one in the middle now.
  void _moved() {
    if (_position.nearest == _index) return;
    _stay?.cancel();
    setState(() {
      _index = _position.nearest;
      // A sync can have locked the photo that was edited.
      _editing = false;
      _loadsNeighbors = true;
      _updateViewed();
    });
  }

  /// Keep the open photo and those beside it, and only them.
  void _updateViewed() {
    bool isNear(int index) => (index - _index).abs() <= 1;
    _viewed.keys.where((index) => !isNear(index)).toList().forEach(_close);
    for (var index = _index - 1; index <= _index + 1; index++) {
      if (index < 0 || index >= _photos.length) continue;
      _viewed[index] ??= _view(index);
    }
    unawaited(_load());
  }

  ViewedPhoto _view(int index) {
    // Not read from the widget later, which is gone after the page closed.
    final onChanged = widget.onChanged;
    final photo = _photos[index];
    return ViewedPhoto(
      photo: photo,
      sync: widget.sync,
      screen: _screen,
      // It may have been closed a moment ago.
      saved: _saved[index],
      say: _say,
      onChanged: () {
        onChanged(photo);
        // Its thumbnail changed.
        if (mounted) setState(() {});
      },
      // It can be loaded once it is downloaded.
    )..addListener(_load);
  }

  void _close(int index) {
    final viewed = _viewed.remove(index);
    if (viewed == null) return;
    _photos[index] = viewed.photo;
    _saved[index] = viewed.saved;
    // Frees the memory at once. In the background there may be no frame for long.
    viewed.close();
    // The widgets that show it are gone after the next frame.
    WidgetsBinding.instance.addPostFrameCallback((_) => viewed.dispose());
  }

  /// Load the photos one after the other, the open one first. A quick swipe past many photos then
  /// loads only few of them, and never several at once.
  Future<void> _load() async {
    if (_loading) return;
    _loading = true;
    while (mounted) {
      final next =
          [
                _index,
                if (_loadsNeighbors) ...[_index + 1, _index - 1],
              ]
              .map((index) => _viewed[index])
              .nonNulls
              .where((viewed) => viewed.canLoad);
      if (next.isEmpty) break;
      await next.first.load();
    }
    _loading = false;
  }

  /// The open photo has come to rest.
  void _settled() {
    for (final viewed in _viewed.values) {
      if (viewed == _current) continue;
      viewed
        ..zoomOut()
        ..report();
    }
    _stay?.cancel();
    _stay = Timer(_stayDuration, _stayed);
  }

  void _stayed() => unawaited(_current.keepPreview());

  /// Go to another photo without the way there.
  void _choose(int index) {
    _position.value = index.toDouble();
    _settled();
  }

  void _say(String text) {
    if (_messenger.mounted) {
      _messenger.showSnackBar(SnackBar(content: Text(text)));
    }
  }

  /// Hand the photo as it is edited now to another app.
  Future<void> _share() async {
    setState(() => _sharing = true);
    try {
      await sharePhoto(_current.open!);
    } catch (error) {
      debugPrint('viewer: sharing: $error');
      _say('Could not share: $error');
    } finally {
      if (mounted) setState(() => _sharing = false);
    }
  }

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: _current,
    builder: (context, _) => _page(context),
  );

  Widget _page(BuildContext context) {
    final open = _current.error == null ? _current.open : null;
    final lock = open?.editLock;
    final edit = open != null && lock == null ? open.editState : null;
    final editing = _editing && edit != null;
    final sideways = MediaQuery.orientationOf(context) == Orientation.landscape;
    final showsBars = editing ? !_current.dragging : _showsBars;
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
                          name: _current.photo.name,
                          place: _photos.length > 1
                              ? '${_index + 1} of ${_photos.length}'
                              : null,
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
                      Expanded(child: _pictures(editing)),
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
                if (!editing)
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

  /// The open photo and those beside it, which come in with a swipe.
  Widget _pictures(bool editing) => PhotoPager(
    position: _position,
    beside: editing ? 0 : 1,
    onSettled: _settled,
    builder: (pager, index) {
      final photo = _photoAt(index);
      return PhotoView(
        viewed: _viewed[index]!,
        placeholder: PhotoThumbnail(
          key: ValueKey(widget.thumbnails.version(photo)),
          photo: photo,
          thumbnails: widget.thumbnails,
          fit: BoxFit.contain,
        ),
        showsProgress: index == _index,
        onTap: editing ? null : () => setState(() => _showsBars = !_showsBars),
        index: index,
        pager: editing ? null : pager,
      );
    },
  );

  void _startEditing() {
    // The photo may still be on its way to the middle.
    _choose(_index);
    setState(() => _editing = true);
  }

  void _stopEditing() {
    setState(() {
      _editing = false;
      _showsBars = true;
    });
    _current.report();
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
    onUndo: () => _current.edit((open) => open.undo()),
    onRedo: () => _current.edit((open) => open.redo()),
    onReset: _reset,
    onResetAll: () => _current.edit((open) => open.resetAdjustments()),
    onDone: _stopEditing,
  );

  /// What there is to know about the open photo, the way to the others, and what can be done.
  Widget _bottom(OpenPhoto? open, EditState? edit, bool sideways) => Column(
    children: [
      if (open != null)
        PhotoNotices(
          photo: _current.photo,
          lock: open.editLock,
          missingLut: open.missingLut,
          // Only about the version that is on the screen.
          enabled: _current.showsVersion,
          onUseOther: _current.useOther,
          onKeep: _current.keepThis,
        ),
      if (!sideways) ...[
        if (_photos.length > 1)
          Padding(
            padding: const EdgeInsets.only(top: 12),
            child: Filmstrip(
              position: _position,
              photoAt: _photoAt,
              thumbnails: widget.thumbnails,
              onChoose: _choose,
            ),
          ),
        // Keeps its height while the photo loads, so that nothing jumps with each swipe.
        Visibility(
          visible: open != null,
          maintainState: true,
          maintainAnimation: true,
          maintainSize: true,
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: 12),
            child: _actions(edit),
          ),
        ),
      ],
    ],
  );

  Widget _panel(EditState edit) => EditPanel(
    adjustments: edit.adjustments,
    chosen: _adjustment,
    dragging: _current.dragging,
    onChoose: (adjustment) => setState(() => _adjustment = adjustment),
    onDrag: (value) => _current.edit(
      (open) => open.dragAdjustment(adjustment: _adjustment, value: value),
      dragging: true,
    ),
    onDragEnd: () => _current.edit((open) => open.finishDrag()),
    onReset: _reset,
  );

  void _reset() =>
      _current.edit((open) => open.resetAdjustment(adjustment: _adjustment));
}
