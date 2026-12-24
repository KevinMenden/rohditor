import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../cloud/onedrive_account.dart';
import '../cloud/onedrive_page.dart';
import '../src/rust/api.dart';
import '../viewer/viewer_page.dart';
import 'photo_tile.dart';
import 'thumbnail_queue.dart';

/// The grid of the photos in a folder. Pulling it down reads the folder again.
class LibraryPage extends StatefulWidget {
  const LibraryPage({
    super.key,
    required this.photoFolder,
    required this.thumbnailFolder,
    required this.account,
  });

  final String photoFolder;
  final String thumbnailFolder;
  final OneDriveAccount account;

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

  /// Counts the changes to single photos in the viewer, for the same reason.
  final _changes = <(String, int?), int>{};

  @override
  void initState() {
    super.initState();
    unawaited(_read());
  }

  /// Show a photo as it is after a change in the viewer, and leave the other tiles alone.
  void _photoChanged(Photo photo) {
    _changes.update(_id(photo), (count) => count + 1, ifAbsent: () => 1);
    unawaited(_read(all: false));
  }

  /// Read the folder, and the thumbnails of [all] photos again.
  Future<void> _read({bool all = true}) async {
    final read = ++_reads;
    List<Photo>? photos;
    String? error;
    try {
      photos = await listPhotos(folder: widget.photoFolder);
    } catch (caught) {
      error = '$caught';
    }
    if (!mounted) return;
    setState(() {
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
          builder: (_) => OneDrivePage(account: widget.account),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(
        title: const Text('Rohditor'),
        actions: [
          IconButton(
            icon: const Icon(Icons.cloud_outlined),
            tooltip: 'OneDrive',
            onPressed: _openOneDrive,
          ),
        ],
      ),
      body: SafeArea(
        child: RefreshIndicator(onRefresh: _read, child: _body()),
      ),
    );
  }

  Widget _body() {
    final photos = _photos;
    final error = _error;
    if (error != null) return _Message(error);
    if (photos == null) return const Center(child: CircularProgressIndicator());
    if (photos.isEmpty) {
      return _Message(
        'No photos yet. Copy smart previews (.rohsmart) and '
        'sidecars (.rohdit) to\n${widget.photoFolder}',
      );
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
          key: ValueKey((_generation, _id(photo), _changes[_id(photo)])),
          photo: photo,
          queue: _queue,
          thumbnailFolder: widget.thumbnailFolder,
          onOpen: () => _open(photo),
        );
      },
    );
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
