import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../cloud/photo_sync.dart';
import '../edit/edit_panel.dart';
import '../library/photo_thumbnail.dart';
import '../library/thumbnails.dart';
import '../look/app_theme.dart';
import '../look/collapsible.dart';
import '../share/share_sheet.dart';
import '../src/rust/api.dart';
import '../src/rust/open_photo.dart';
import 'filmstrip.dart';
import 'photo_flight.dart';
import 'photo_notices.dart';
import 'photo_pager.dart';
import 'photo_view.dart';
import 'viewed_photo.dart';
import 'viewer_bars.dart';
import 'viewer_frame.dart';
import 'viewer_route.dart';

/// How long a photo stays open before its smart preview is downloaded, so that swiping past it does
/// not.
const _stayDuration = Duration(milliseconds: 400);

/// Shows one of the [photos] with its edits, to look at closely and to edit it. A swipe or the
/// filmstrip goes to the others, a tap on the photo hides everything around it, and holding it shows it
/// without its edits. A swipe down closes it.
///
/// The photo grows out of its tile in the library, and goes back into that of the photo that is open
/// when the page closes. Show it with a [ViewerRoute].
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
    required this.tileOf,
    this.from,
  });

  final List<Photo> photos;

  /// The index of the photo to open first.
  final int first;
  final PhotoSync sync;
  final Thumbnails thumbnails;

  /// Called for a photo that was changed, when it is left or its editing ends, and everything is
  /// saved. That can be after the page closed.
  final ValueChanged<Photo> onChanged;

  /// Scrolls the library to the tile of a photo and returns its place on the screen, `null` if it has
  /// no picture there. Called for the open photo when the page closes or may do so.
  final Rect? Function(Photo photo) tileOf;

  /// The place of the tile of the photo to open first.
  final Rect? from;

  @override
  State<ViewerPage> createState() => _ViewerPageState();
}

class _ViewerPageState extends State<ViewerPage>
    with WidgetsBindingObserver, TickerProviderStateMixin {
  late final _position = PagerPosition(
    first: widget.first,
    count: widget.photos.length,
    vsync: this,
  );

  late final PhotoFlight _flight;
  late final Animation<double> _route;

  /// How the photo was zoomed when the page began to close.
  Matrix4? _zoomAtClose;

  /// Whether a finger drags the photo away, and whether it does or the photo still comes back.
  bool _dragging = false;
  bool _draggedAway = false;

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
      _route = ModalRoute.of(context)!.animation!
        ..addStatusListener(_routeChanged);
      _flight = PhotoFlight(
        route: _route,
        vsync: this,
        tile: _tileUnlessReduced(widget.from),
      )..addListener(_zoomOutToClose);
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
    _route.removeStatusListener(_routeChanged);
    _flight.dispose();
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

  /// Where motion is reduced, the page fades as if there were no tile.
  Rect? _tileUnlessReduced(Rect? tile) => reducesMotion(context) ? null : tile;

  /// The page begins to close, by whatever way.
  void _routeChanged(AnimationStatus status) {
    if (status != AnimationStatus.reverse) return;
    // A row that still comes to rest would take the photo away from its flight.
    _position.value = _index.toDouble();
    if (!_draggedAway) _findTile();
    // Where motion is reduced, it fades as it is.
    if (!reducesMotion(context)) {
      _zoomAtClose = _current.transform.value.clone();
    }
  }

  /// Let the library scroll to the open photo.
  void _findTile() =>
      _flight.tile = _tileUnlessReduced(widget.tileOf(_current.photo));

  /// A zoomed photo gets back to its whole size on the way to its tile.
  void _zoomOutToClose() {
    final zoom = _zoomAtClose;
    if (zoom == null) return;
    _current.transform.value = Matrix4Tween(
      begin: Matrix4.identity(),
      end: zoom,
    ).transform(_flight.opened);
  }

  /// Move the photo with a finger that went down at [start], with the library behind it.
  void _dragAway(Offset start, Offset delta) {
    if (!_dragging) {
      _dragging = _draggedAway = true;
      // The row may still come to rest.
      if (_position.isAnimating) _choose(_index);
      _findTile();
      _flight.startDrag(start);
      showPageBelow(context, shown: true);
    }
    _flight.drag(delta);
  }

  /// The finger that dragged the photo in this [direction] lets go of it.
  Future<void> _endDragAway(Offset velocity, Offset direction) async {
    if (!_dragging) return;
    _dragging = false;
    // The page may close already, as by the back button, which also ends the gesture.
    if (!ModalRoute.of(context)!.isCurrent) return;
    if (_flight.closes(velocity, direction)) {
      return Navigator.of(context).pop();
    }
    await _flight.cancelDrag(motion(context));
    // It may be dragged again or closed by now.
    if (!mounted || _dragging || !_route.isCompleted) return;
    _draggedAway = false;
    showPageBelow(context, shown: false);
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
      await shareOpenPhoto(_current.open!);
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
        child: ViewerFrame(
          flight: _flight,
          onSwipeBack: editing ? null : _dragAway,
          onSwipeBackEnd: (velocity) =>
              _endDragAway(velocity, const Offset(1, 0)),
          child: Column(
            children: [
              AroundPhoto(
                flight: _flight,
                child: Collapsible(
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
              ),
              Expanded(
                child: Flex(
                  direction: sideways ? Axis.horizontal : Axis.vertical,
                  children: [
                    Expanded(
                      child: FlyingPhoto(
                        flight: _flight,
                        aspectRatio: _aspectRatio,
                        child: _pictures(editing),
                      ),
                    ),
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
                AroundPhoto(
                  flight: _flight,
                  child: Collapsible(
                    visible: showsBars,
                    child: _bottom(open, edit, sideways),
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }

  /// The shape of the open photo.
  double? get _aspectRatio {
    if (_current.error != null) return null;
    final open = _current.open;
    return open == null ? _current.photo.aspectRatio : open.width / open.height;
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
        onDragAway: editing ? null : _dragAway,
        onDragAwayEnd: (velocity) => _endDragAway(velocity, const Offset(0, 1)),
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
