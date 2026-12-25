import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../about/licenses.dart';
import '../cloud/onedrive_account.dart';
import '../cloud/onedrive_page.dart';
import '../cloud/photo_sync.dart';
import '../cloud/sync_text.dart';
import '../src/rust/api.dart';
import '../viewer/viewer_page.dart';
import 'photo_tile.dart';
import 'thumbnail_queue.dart';

/// How often to look for new photos while a sync runs, since a first one can take long.
const _rereadInterval = Duration(seconds: 3);

/// The grid of the photos on the phone. They are synced when the app opens or comes back, after a
/// photo was changed, and when the grid is pulled down.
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
  List<Photo>? _photos;
  String? _error;

  /// Counts the times the folder was read. It is part of the tiles' keys, so that a changed edit
  /// gets a new thumbnail.
  int _generation = 0;

  /// Counts the reads, to drop the answer of one that a later one has overtaken.
  int _reads = 0;

  /// Whether the latest read is still running.
  bool _reading = false;

  /// Counts the changes to single photos in the viewer, for the same reason.
  final _changes = <(String, int?), int>{};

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
      // The sync does not say what it removed, and the text of an empty grid is about its end.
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
    return Scaffold(
      appBar: AppBar(
        title: ListenableBuilder(
          listenable: widget.sync,
          builder: (context, _) => _title(context),
        ),
        actions: [
          IconButton(
            icon: const Icon(Icons.cloud_outlined),
            tooltip: 'OneDrive',
            onPressed: _openOneDrive,
          ),
          IconButton(
            icon: const Icon(Icons.info_outline),
            tooltip: 'Licenses',
            onPressed: () => openLicenses(context),
          ),
        ],
      ),
      body: SafeArea(
        child: RefreshIndicator(onRefresh: _refresh, child: _body()),
      ),
    );
  }

  /// The name of the app, and below it how the sync is going.
  Widget _title(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        const Text('Rohditor'),
        if (widget.account.folder != null)
          Text(
            syncText(context, widget.sync),
            style: Theme.of(context).textTheme.bodySmall,
          ),
      ],
    );
  }

  Widget _body() {
    final photos = _photos;
    final error = _error;
    if (error != null) return _Message(error);
    if (photos == null) return const Center(child: CircularProgressIndicator());
    if (photos.isEmpty) {
      return _Message(_emptyText());
    }
    return GridView.builder(
      physics: const AlwaysScrollableScrollPhysics(),
      padding: const EdgeInsets.all(4),
      gridDelegate: const SliverGridDelegateWithMaxCrossAxisExtent(
        maxCrossAxisExtent: 160,
        mainAxisSpacing: 4,
        crossAxisSpacing: 4,
      ),
      itemCount: photos.length,
      itemBuilder: (_, index) {
        final photo = photos[index];
        return PhotoTile(
          key: ValueKey((
            _generation,
            _id(photo),
            _changes[_id(photo)],
            // It may be downloaded while the grid is shown.
            photo.smartPreview,
          )),
          photo: photo,
          queue: _queue,
          thumbnailFolder: widget.thumbnailFolder,
          onOpen: () => _open(photo),
        );
      },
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

(String, int?) _id(Photo photo) => (photo.rawFile, photo.copy);

/// A text in place of the grid. It scrolls, so that it can still be pulled down.
class _Message extends StatelessWidget {
  const _Message(this.text);

  final String text;

  @override
  Widget build(BuildContext context) {
    return ListView(
      padding: const EdgeInsets.all(32),
      children: [Text(text, textAlign: TextAlign.center)],
    );
  }
}
