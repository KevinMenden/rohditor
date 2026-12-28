import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../cloud/onedrive_account.dart';
import '../cloud/onedrive_page.dart';
import '../cloud/photo_sync.dart';
import '../cloud/sync_text.dart';
import '../look/app_theme.dart';
import '../src/rust/api.dart';
import '../viewer/viewer_page.dart';
import 'library_header.dart';
import 'photo_rows.dart';
import 'photo_tile.dart';
import 'thumbnail_cache.dart';
import 'thumbnail_queue.dart';

/// How often to look for new photos while a sync runs, since a first one can take long.
const _rereadInterval = Duration(seconds: 3);

/// The space between photos, in a row and between rows.
const _gap = 3.0;

/// About how high the rows are.
const _rowHeight = 130.0;

/// For a photo whose shape is not known yet, because its smart preview is not here.
const _usualAspectRatio = 3 / 2;

/// The photos on the phone, whole and side by side in rows. They are synced when the app opens or comes back, after a
/// photo was changed, and when the library is pulled down.
class LibraryPage extends StatefulWidget {
  const LibraryPage({
    super.key,
    required this.thumbnailFolder,
    required this.account,
    required this.sync,
  });

  final String thumbnailFolder;
  final OneDriveAccount account;
  final PhotoSync sync;

  @override
  State<LibraryPage> createState() => _LibraryPageState();
}

class _LibraryPageState extends State<LibraryPage> {
  final _queue = ThumbnailQueue();
  final _thumbnails = ThumbnailCache();
  List<Photo>? _photos;
  String? _error;

  /// Counts the times the folder was read. It is part of the versions of the tiles, so that a
  /// changed edit gets a new thumbnail.
  int _generation = 0;

  /// Counts the reads, to drop the answer of one that a later one has overtaken.
  int _reads = 0;

  /// Whether the latest read is still running.
  bool _reading = false;

  /// Counts the changes to single photos in the viewer, for the same reason.
  final _changes = <PhotoId, int>{};

  /// The folder and version of the photos that were read last.
  (String?, int)? _shown;
  Timer? _rereads;
  late final AppLifecycleListener _lifecycle;

  @override
  void initState() {
    super.initState();
    _lifecycle = AppLifecycleListener(
      onResume: () => unawaited(widget.sync.sync()),
    );
    widget.sync.addListener(_syncChanged);
    _syncChanged();
  }

  @override
  void dispose() {
    _lifecycle.dispose();
    _rereads?.cancel();
    widget.sync.removeListener(_syncChanged);
    super.dispose();
  }

  void _syncChanged() {
    final sync = widget.sync;
    if (!sync.syncing) {
      // The sync does not say what it removed, and the text of an empty library is about its end.
      if (_rereads != null) unawaited(_read(all: false));
      _rereads?.cancel();
      _rereads = null;
    } else {
      _rereads ??= Timer.periodic(_rereadInterval, (_) {
        // A read that takes longer than the interval would be overtaken each time.
        if (!_reading) unawaited(_read(all: false));
      });
    }
    final (folder, version) = (sync.photoFolder, sync.photosVersion);
    if (_shown == (folder, version)) return;
    if (_shown?.$1 != folder) {
      setState(() {
        _photos = null;
        _error = null;
      });
    }
    _shown = (folder, version);
    unawaited(_read());
  }

  /// Sync, and read the folder also if nothing came, since a computer may have written to it.
  Future<void> _refresh() async {
    await widget.sync.sync();
    if (mounted) await _read();
  }

  /// Show a photo as it is after a change in the viewer, and leave the other tiles alone.
  void _photoChanged(Photo photo) {
    _changes.update(_id(photo), (count) => count + 1, ifAbsent: () => 1);
    unawaited(_read(all: false));
    unawaited(widget.sync.sync());
  }

  /// Read the folder, and the thumbnails of [all] photos again.
  Future<void> _read({bool all = true}) async {
    final folder = widget.sync.photoFolder;
    if (folder == null) return;
    final read = ++_reads;
    _reading = true;
    List<Photo>? photos;
    String? error;
    try {
      photos = await listPhotos(
        folder: folder,
        previewsInCloud: widget.sync.status?.previewsInCloud ?? const [],
      );
    } catch (caught) {
      error = '$caught';
    }
    if (read == _reads) _reading = false;
    if (!mounted || folder != widget.sync.photoFolder) return;
    setState(() {
      // Also when overtaken, because the later read may be for one photo only.
      if (all) _generation++;
      if (read != _reads) return;
      _photos = photos;
      _error = error;
    });
  }

  void _open(Photo photo) {
    unawaited(
      Navigator.of(context).push(
        MaterialPageRoute<void>(
          builder: (_) => ViewerPage(
            photo: photo,
            sync: widget.sync,
            onChanged: () {
              if (mounted) _photoChanged(photo);
            },
          ),
        ),
      ),
    );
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
    return AnnotatedRegion(
      value: SystemUiOverlayStyle.light,
      child: Scaffold(
        body: RefreshIndicator.adaptive(
          onRefresh: _refresh,
          edgeOffset: libraryHeaderHeight(context),
          child: CustomScrollView(
            physics: const AlwaysScrollableScrollPhysics(),
            slivers: [
              ListenableBuilder(
                listenable: Listenable.merge([widget.sync, widget.account]),
                builder: (context, _) => LibraryHeader(
                  status: _status(context),
                  cloudIcon: _cloudIcon(),
                  onOpenCloud: _openOneDrive,
                ),
              ),
              SliverSafeArea(top: false, sliver: _body()),
            ],
          ),
        ),
      ),
    );
  }

  /// How many photos there are, and how the sync is going.
  String _status(BuildContext context) {
    final count = _photos?.length ?? 0;
    return [
      if (count > 0) count == 1 ? '1 photo' : '$count photos',
      if (widget.account.folder != null) syncText(context, widget.sync),
    ].join('  ·  ');
  }

  IconData _cloudIcon() {
    final sync = widget.sync;
    if (widget.account.folder == null) return Icons.cloud_outlined;
    if (sync.syncing) return Icons.cloud_sync_outlined;
    if (sync.error != null) return Icons.cloud_off_outlined;
    return Icons.cloud_done_outlined;
  }

  Widget _body() {
    final photos = _photos;
    final error = _error;
    if (error != null) return _Message(error);
    if (photos == null) {
      return const SliverFillRemaining(
        hasScrollBody: false,
        child: Center(child: CircularProgressIndicator.adaptive()),
      );
    }
    if (photos.isEmpty) return _Message(_emptyText());
    // Not from a SliverLayoutBuilder, which would lay out all rows again for each step of a scroll.
    return _rows(
      photos,
      MediaQuery.sizeOf(context).width -
          MediaQuery.paddingOf(context).horizontal,
    );
  }

  Widget _rows(List<Photo> photos, double width) {
    final rows = photoRows(
      aspectRatios: [
        for (final photo in photos) photo.aspectRatio ?? _usualAspectRatio,
      ],
      width: width,
      targetHeight: _rowHeight,
      gap: _gap,
    );
    return SliverVariedExtentList.builder(
      itemCount: rows.length,
      // Known before the row is built, so that only the visible ones are.
      itemExtentBuilder: (index, _) =>
          index < rows.length ? rows[index].height + _gap : null,
      itemBuilder: (_, index) {
        final row = rows[index];
        return Padding(
          padding: const EdgeInsets.only(bottom: _gap),
          child: Row(
            spacing: _gap,
            children: [
              for (final (place, width) in row.widths.indexed)
                // By its share of the row, since rounding may make them a hair too wide together.
                Flexible(
                  flex: (width * 100).round(),
                  child: SizedBox(
                    width: width,
                    height: row.height,
                    child: _tile(photos[row.first + place]),
                  ),
                ),
            ],
          ),
        );
      },
    );
  }

  Widget _tile(Photo photo) {
    final id = _id(photo);
    final version = (
      _generation,
      _changes[id],
      // It may be downloaded while the library is shown.
      photo.smartPreview,
    );
    return PhotoTile(
      key: ValueKey((id, version)),
      photo: photo,
      version: version,
      queue: _queue,
      thumbnails: _thumbnails,
      thumbnailFolder: widget.thumbnailFolder,
      onOpen: () => _open(photo),
    );
  }

  /// Why there are no photos.
  String _emptyText() {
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

PhotoId _id(Photo photo) => (photo.rawFile, photo.copy);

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
