import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../cloud/onedrive_account.dart';
import '../cloud/onedrive_page.dart';
import '../cloud/photo_sync.dart';
import '../cloud/sync_text.dart';
import '../look/app_theme.dart';
import '../look/round_button.dart';
import '../share/share_photos.dart';
import '../src/rust/api.dart';
import '../viewer/viewer_page.dart';
import '../viewer/viewer_route.dart';
import 'folder_grid.dart';
import 'folder_reader.dart';
import 'library_header.dart';
import 'library_layout.dart';
import 'photo_grid.dart';
import 'photo_tile.dart';
import 'thumbnail_cache.dart';
import 'thumbnails.dart';

/// A folder of the library: its subfolders, and below them its photos, whole and side by side in rows.
/// The first page is the main folder, and each subfolder opens as a page above it.
///
/// The photos are synced when the app opens or comes back, after a photo was changed, and when the page
/// is pulled down. Holding a photo starts to select some, to share them together.
class LibraryPage extends StatefulWidget {
  const LibraryPage({
    super.key,
    required this.thumbnails,
    required this.account,
    required this.sync,
    this.folder,
  });

  /// The subfolder, `null` for the main folder.
  final Subfolder? folder;
  final Thumbnails thumbnails;
  final OneDriveAccount account;
  final PhotoSync sync;

  @override
  State<LibraryPage> createState() => _LibraryPageState();
}

class _LibraryPageState extends State<LibraryPage> {
  late final _reader = FolderReader(
    path: widget.folder?.path ?? '',
    sync: widget.sync,
    thumbnails: _thumbnails,
  );

  /// The main folder that this page is about.
  late final String? _mainFolder;

  /// Whether the page of a subfolder is above this one.
  bool _covered = false;

  /// The selected photos. The user selects as long as there is one.
  final _selected = <PhotoId>{};

  /// Whether photos are being prepared for another app, or the share sheet is open.
  bool _sharing = false;

  /// The photo that the viewer has, whose tile is empty.
  PhotoId? _away;
  late final AppLifecycleListener _lifecycle;

  Thumbnails get _thumbnails => widget.thumbnails;
  List<Photo> get _photos => _reader.contents?.photos ?? const [];

  @override
  void initState() {
    super.initState();
    _lifecycle = AppLifecycleListener(
      onResume: () {
        if (!_covered) unawaited(widget.sync.sync());
      },
    );
    _reader.addListener(_folderChanged);
    _mainFolder = _reader.mainFolder;
  }

  @override
  void dispose() {
    _lifecycle.dispose();
    _reader.dispose();
    super.dispose();
  }

  void _folderChanged() {
    if (widget.folder != null && _reader.mainFolder != _mainFolder) {
      // There is no such folder in the one that the user chose instead, or after a sign-out.
      final route = ModalRoute.of(context);
      if (route != null && route.isActive) {
        Navigator.of(context).removeRoute(route);
      }
      return;
    }
    // Some may be gone.
    setState(() => _selected.retainAll({..._photos.map(photoId)}));
  }

  /// Sync, and read the folder also if nothing came, since a computer may have written to it.
  Future<void> _refresh() async {
    await widget.sync.sync();
    await _reader.read();
  }

  /// Show a photo as it is after a change in the viewer, and leave the other tiles alone.
  void _photoChanged(Photo photo) {
    _thumbnails.changed(photo);
    unawaited(_reader.read(all: false));
    unawaited(widget.sync.sync());
  }

  Future<void> _openFolder(Subfolder folder) async {
    _reader.covered = _covered = true;
    await Navigator.of(context).push(
      MaterialPageRoute<void>(
        builder: (_) => LibraryPage(
          thumbnails: _thumbnails,
          account: widget.account,
          sync: widget.sync,
          folder: folder,
        ),
      ),
    );
    if (mounted) _reader.covered = _covered = false;
  }

  /// Open [photo], with the others that can be opened beside it.
  void _open(Photo photo) {
    final photos = _photos.where(canOpen).toList();
    final from = _tilePlace(photo);
    setState(() => _away = photoId(photo));
    final route = ViewerRoute(
      builder: (_) => ViewerPage(
        photos: photos,
        first: photos.indexOf(photo),
        sync: widget.sync,
        thumbnails: _thumbnails,
        onChanged: (photo) {
          if (mounted) _photoChanged(photo);
        },
        tileOf: _makeRoom,
        from: from,
      ),
    );
    unawaited(Navigator.of(context).push(route));
    route.animation!.addStatusListener((status) {
      // The photo is back in its place. Later would leave the tile empty for a frame.
      if (status.isDismissed && mounted) setState(() => _away = null);
    });
  }

  /// Scroll to the tile of [photo], leave it empty for the photo to come back, and return its place on
  /// the screen.
  Rect? _makeRoom(Photo photo) {
    if (!mounted) return null;
    setState(() => _away = photoId(photo));
    final tile = _tilePlace(photo);
    if (tile == null) return null;
    final scroll = PrimaryScrollController.of(context);
    final top = tile.top + scroll.offset;
    final screen = MediaQuery.sizeOf(context).height;
    final padding = MediaQuery.paddingOf(context).bottom;
    final offset = scrollToShow(
      offset: scroll.offset,
      top: top,
      bottom: top + tile.height,
      viewTop: libraryBarHeight(context),
      viewBottom: screen - padding,
      end: libraryHeaderHeight(context) + _layout().height + padding - screen,
    );
    if (offset != scroll.offset) scroll.jumpTo(offset);
    return Rect.fromLTWH(tile.left, top - offset, tile.width, tile.height);
  }

  /// Where the tile of [photo] is on the screen, or would be if the screen were larger. `null` if
  /// there is no picture of it.
  Rect? _tilePlace(Photo photo) {
    final photos = _photos;
    final id = photoId(photo);
    final index = photos.indexWhere((other) => photoId(other) == id);
    final scroll = PrimaryScrollController.of(context);
    if (index < 0 || !hasPicture(photos[index]) || !scroll.hasClients) {
      return null;
    }
    return _layout()
        .tile(index)
        .translate(
          MediaQuery.paddingOf(context).left,
          libraryHeaderHeight(context) - scroll.offset,
        );
  }

  void _toggleSelected(Photo photo) {
    // The share sheet has what was selected.
    if (_sharing) return;
    final id = photoId(photo);
    setState(() => _selected.remove(id) || _selected.add(id));
  }

  void _endSelecting() => setState(_selected.clear);

  Future<void> _share() async {
    final photos = _photos
        .where((photo) => _selected.contains(photoId(photo)))
        .toList();
    setState(() => _sharing = true);
    var shared = false;
    try {
      shared = await sharePhotos(context, photos, widget.sync);
    } catch (error) {
      debugPrint('library: sharing: $error');
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text('Could not share: $error')));
      }
    }
    if (!mounted) return;
    setState(() {
      _sharing = false;
      if (shared) _selected.clear();
    });
  }

  void _openOneDrive() {
    unawaited(
      Navigator.of(context).push(
        MaterialPageRoute<void>(
          builder: (_) =>
              OneDrivePage(account: widget.account, sync: widget.sync),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final selecting = _selected.isNotEmpty;
    return PopScope(
      // Back ends the selecting first.
      canPop: !selecting,
      onPopInvokedWithResult: (popped, _) {
        if (!popped) _endSelecting();
      },
      child: AnnotatedRegion(
        value: SystemUiOverlayStyle.light,
        child: Scaffold(
          body: RefreshIndicator.adaptive(
            onRefresh: _refresh,
            edgeOffset: libraryHeaderHeight(context),
            child: CustomScrollView(
              primary: true,
              physics: const AlwaysScrollableScrollPhysics(),
              slivers: [
                ListenableBuilder(
                  listenable: Listenable.merge([widget.sync, widget.account]),
                  builder: (context, _) => LibraryHeader(
                    title: selecting
                        ? '${_selected.length} selected'
                        : widget.folder?.name ?? 'Library',
                    status: _status(context),
                    actions: selecting
                        ? _selectingActions()
                        : [if (widget.folder == null) _cloudButton()],
                    leading: selecting || widget.folder == null
                        ? null
                        : _backButton(),
                  ),
                ),
                SliverSafeArea(top: false, sliver: _body()),
              ],
            ),
          ),
        ),
      ),
    );
  }

  /// How many folders and photos there are, and how the sync is going.
  String _status(BuildContext context) {
    final folders = _reader.contents?.subfolders.length ?? 0;
    final photos = _photos.length;
    return [
      if (folders > 0) folders == 1 ? '1 folder' : '$folders folders',
      if (photos > 0) photoCount(photos),
      if (widget.account.folder != null) syncText(context, widget.sync),
    ].join('  ·  ');
  }

  List<Widget> _selectingActions() => [
    RoundButton(
      icon: Icon(Icons.adaptive.share),
      tooltip: 'Share',
      onPressed: _sharing ? null : _share,
    ),
    RoundButton(
      icon: const Icon(Icons.close),
      tooltip: 'End selecting',
      onPressed: _sharing ? null : _endSelecting,
    ),
  ];

  Widget _backButton() => RoundButton(
    icon: const BackButtonIcon(),
    tooltip: 'Back',
    onPressed: () => Navigator.of(context).maybePop(),
  );

  Widget _cloudButton() => RoundButton(
    icon: Icon(_cloudIcon()),
    tooltip: 'OneDrive',
    onPressed: _openOneDrive,
  );

  /// How the sync is going.
  IconData _cloudIcon() {
    final sync = widget.sync;
    if (widget.account.folder == null) return Icons.cloud_outlined;
    if (sync.syncing) return Icons.cloud_sync_outlined;
    if (sync.error != null) return Icons.cloud_off_outlined;
    return Icons.cloud_done_outlined;
  }

  Widget _body() {
    final contents = _reader.contents;
    final error = _reader.error;
    if (error != null) return _Message(error);
    if (contents == null) {
      return const SliverFillRemaining(
        hasScrollBody: false,
        child: Center(child: CircularProgressIndicator.adaptive()),
      );
    }
    final (folders, photos) = (contents.subfolders, contents.photos);
    if (folders.isEmpty && photos.isEmpty) return _Message(_emptyText());
    final layout = _layout();
    return SliverMainAxisGroup(
      slivers: [
        if (folders.isNotEmpty)
          FolderGrid(
            folders: folders,
            layout: layout.folders,
            thumbnails: _thumbnails,
            onOpen: _selected.isEmpty ? _openFolder : null,
          ),
        PhotoGrid(layout: layout, tile: (index) => _tile(photos[index])),
      ],
    );
  }

  LibraryLayout _layout() => LibraryLayout(
    _reader.contents!,
    // Not from a SliverLayoutBuilder, which would lay out all rows again for each step of a scroll.
    MediaQuery.sizeOf(context).width - MediaQuery.paddingOf(context).horizontal,
  );

  Widget _tile(Photo photo) => PhotoTile(
    key: ValueKey((photo.rawFile, photo.copy, _thumbnails.version(photo))),
    photo: photo,
    thumbnails: _thumbnails,
    onOpen: () => _open(photo),
    onSelect: () => _toggleSelected(photo),
    selected: _selected.isEmpty ? null : _selected.contains(photoId(photo)),
    away: _away == photoId(photo),
  );

  /// Why there are no photos.
  String _emptyText() {
    if (widget.folder != null) {
      return 'There are no photos in this folder any more.';
    }
    final sync = widget.sync;
    if (widget.account.folder == null) {
      return 'No photos yet. Choose your OneDrive folder with the cloud button, or copy smart '
          'previews (.rohsmart) and sidecars (.rohdit) to\n${sync.photoFolder}';
    }
    if (sync.syncing) return 'Getting your photos…';
    return sync.error ??
        'No photos in the OneDrive folder yet. Turn on "Write smart previews" in Rohditor on the '
            'computer, and photos you open or edit there show up here.';
  }
}

/// A text in place of the photos.
class _Message extends StatelessWidget {
  const _Message(this.text);

  final String text;

  @override
  Widget build(BuildContext context) {
    return SliverFillRemaining(
      hasScrollBody: false,
      child: Padding(
        padding: const EdgeInsets.all(32),
        child: Column(
          mainAxisAlignment: MainAxisAlignment.center,
          children: [
            const Icon(
              Icons.photo_library_outlined,
              size: 48,
              color: AppColors.secondaryText,
            ),
            const SizedBox(height: 16),
            Text(
              text,
              textAlign: TextAlign.center,
              style: const TextStyle(
                fontSize: 15,
                height: 1.4,
                color: AppColors.secondaryText,
              ),
            ),
          ],
        ),
      ),
    );
  }
}
