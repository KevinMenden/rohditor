import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:rohditor_mobile/src/rust/api.dart';
import 'package:rohditor_mobile/src/rust/frb_generated.dart';
import 'package:rohditor_mobile/src/rust/open_photo.dart';

/// Stands in for the Rust library, which `flutter test` does not build.
class FakeRust implements RustLibApi {
  /// What the folder holds; `null` for one that cannot be read.
  List<Photo>? photos = [];

  /// The RAW files that thumbnails were asked for.
  final thumbnails = <String>[];
  String thumbnailPath = '/nowhere.png';

  final opened = <FakePhoto>[];
  bool opens = true;

  @override
  Future<List<Photo>> crateApiListPhotos({required String folder}) async =>
      photos ?? (throw 'Could not read $folder');

  @override
  Future<String> crateApiThumbnail({
    required String rawFile,
    int? copy,
    required int longEdge,
    required String cacheFolder,
  }) async {
    thumbnails.add(rawFile);
    return thumbnailPath;
  }

  @override
  Future<OpenPhoto> crateApiOpenPhoto({
    required String rawFile,
    int? copy,
  }) async {
    if (!opens) throw 'The smart preview is damaged';
    final photo = FakePhoto();
    opened.add(photo);
    return photo;
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

/// A photo of 2560 x 1280 pixels that remembers the sizes it was rendered in.
class FakePhoto implements OpenPhoto {
  final rendered = <int>[];

  @override
  bool isDisposed = false;

  /// Keeps the next renders running until it completes.
  Completer<void>? hold;

  @override
  int get width => 2560;

  @override
  int get height => 1280;

  /// Slightly smaller than asked for, as Rust may round it.
  @override
  Future<RenderedPhoto> render({required int longEdge}) async {
    rendered.add(longEdge);
    await hold?.future;
    final width = longEdge - 3;
    final height = longEdge ~/ 2;
    return RenderedPhoto(
      width: width,
      height: height,
      rgba: Uint8List(width * height * 4),
      renderMicros: 1,
    );
  }

  @override
  void dispose() => isDisposed = true;
}

/// Write an image of one pixel to show as a thumbnail, and return its path.
String writeThumbnail(Directory folder) {
  const png =
      'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==';
  final file = File('${folder.path}/thumbnail.png')
    ..writeAsBytesSync(base64Decode(png));
  return file.path;
}
