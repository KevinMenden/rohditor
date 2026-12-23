import 'dart:async';

import 'package:material_ui/material_ui.dart';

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
  });

  final String photoFolder;
  final String thumbnailFolder;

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

  @override
  void initState() {
    super.initState();
    unawaited(_read());
  }

  Future<void> _read() async {
    List<Photo>? photos;
    String? error;
    try {
      photos = await listPhotos(folder: widget.photoFolder);
    } catch (caught) {
      error = '$caught';
    }
    if (!mounted) return;
    setState(() {
      _photos = photos;
      _error = error;
      _generation++;
    });
  }

  void _open(Photo photo) {
    unawaited(
      Navigator.of(
        context,
      ).push(MaterialPageRoute<void>(builder: (_) => ViewerPage(photo: photo))),
    );
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: const Text('Rohditor')),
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
          key: ValueKey((_generation, photo.rawFile, photo.copy)),
          photo: photo,
          queue: _queue,
          thumbnailFolder: widget.thumbnailFolder,
          onOpen: () => _open(photo),
        );
      },
    );
  }
}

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
