import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:rohditor_mobile/src/rust/api.dart';
import 'package:rohditor_mobile/src/rust/cloud_sync.dart';
import 'package:rohditor_mobile/src/rust/frb_generated.dart';
import 'package:rohditor_mobile/src/rust/open_photo.dart';

/// Stands in for the Rust library, which `flutter test` does not build.
class FakeRust implements RustLibApi {
  /// The photos directly in the main folder; `null` for one that cannot be read.
  List<Photo>? photos = [];

  /// The subfolders of the main folder.
  List<Subfolder> subfolders = [];

  /// What is in the other folders, by their paths.
  Map<String, FolderContents> folders = {};

  /// Holds back the answers to the reads of the folder that start while it is set.
  Future<void>? photosHold;

  /// The RAW files that thumbnails were asked for.
  final thumbnails = <String>[];
  String thumbnailPath = '/nowhere.png';

  final opened = <FakePhoto>[];
  bool opens = true;

  /// Holds back the photos opened while it is set.
  Future<void>? openHold;

  /// The lock of the photos opened from now on.
  EditLock? editLock;

  /// The missing LUT of the photos opened from now on.
  String? missingLut;

  /// What was written to sidecars, in order.
  final written = <String>[];
  bool writes = true;

  /// Holds back the edits that are saved while it is set.
  Future<void>? writeHold;

  /// The subfolders of each folder in the cloud, by its id. The top one is `root`.
  Map<String, List<CloudFolder>> cloudFolders = {};
  CloudError? cloudError;

  /// Holds back the lists asked for while it is set.
  Future<void>? cloudHold;

  /// The access tokens that lists were asked with.
  final cloudTokens = <String?>[];

  /// Holds the synced photos of all cloud folders.
  Directory? syncRoot;

  /// Plays a sync. Without it, a sync finishes and changes nothing.
  Future<SyncOutcome> Function(FakeCloudSync sync)? onSync;

  /// The smart previews in the cloud that the last read of the folder was told of.
  List<String> listedInCloud = const [];

  /// The photo as it is read again while it is open, if it is not one of [photos].
  late Photo photoNow;

  /// Whether the open photo is not as on disk any more.
  bool outdated = false;

  /// The smart previews that opened photos asked for, and what happens then.
  final fetched = <String>[];
  Future<void> Function()? onFetch;

  /// The syncs that ran, in order.
  final syncs = <FakeCloudSync>[];
  SyncStatus syncStatus = const SyncStatus(pending: [], previewsInCloud: []);

  void write(String what) {
    if (!writes) throw 'The disk is full';
    written.add(what);
  }

  @override
  Future<FolderContents> crateApiListFolder({
    required String mainFolder,
    required String path,
    required List<String> previewsInCloud,
    required String thumbnailFolder,
  }) async {
    listedInCloud = previewsInCloud;
    final photos = this.photos;
    final found = path.isNotEmpty
        ? folders[path] ?? const FolderContents(subfolders: [], photos: [])
        : photos == null
        ? null
        : FolderContents(subfolders: subfolders, photos: photos);
    await photosHold;
    return found ?? (throw 'Could not read $mainFolder');
  }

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
  Future<CloudFolderContents> crateApiListCloudFolder({
    String? id,
    required FutureOr<String?> Function() accessToken,
  }) async {
    final hold = cloudHold;
    final token = await accessToken();
    if (token == null) {
      throw const CloudError(signInRequired: true, message: 'Not signed in');
    }
    cloudTokens.add(token);
    await hold;
    final error = cloudError;
    if (error != null) throw error;
    final folder = id ?? 'root';
    return CloudFolderContents(id: folder, subfolders: cloudFolders[folder]!);
  }

  @override
  Future<Photo> crateApiReadPhoto({required String rawFile, int? copy}) async =>
      photos?.where((photo) => photo.rawFile == rawFile).firstOrNull ??
      photoNow;

  @override
  Future<void> crateApiUseOtherVersion({
    required String rawFile,
    int? copy,
    required String device,
  }) async => write('other version, as $device');

  @override
  Future<CloudSync> crateApiPrepareCloudSync({
    required CloudSyncSettings settings,
    required FutureOr<String?> Function() accessToken,
  }) async => FakeCloudSync(this, settings, accessToken);

  @override
  Future<OpenPhoto> crateApiOpenPhoto({
    required String rawFile,
    int? copy,
  }) async {
    await openHold;
    if (!opens) throw 'The smart preview is damaged';
    final photo = FakePhoto(this, rawFile);
    opened.add(photo);
    return photo;
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

class FakeCloudSync implements CloudSync {
  FakeCloudSync(this._rust, this.settings, this.accessToken);

  final FakeRust _rust;
  final CloudSyncSettings settings;
  final FutureOr<String?> Function() accessToken;
  bool cancelled = false;

  /// The smart previews in the cloud that the sync has found so far.
  @override
  List<String>? previewsInCloud;

  @override
  String? openFolder;

  @override
  bool isDisposed = false;

  @override
  String get folder => '${_rust.syncRoot!.path}/${settings.cloudFolder}/photos';

  @override
  Future<SyncOutcome> run() async {
    _rust.syncs.add(this);
    return await _rust.onSync?.call(this) ?? syncOutcome();
  }

  @override
  Future<void> fetchSmartPreview({required String rawFile}) async {
    _rust.fetched.add(rawFile);
    await _rust.onFetch?.call();
  }

  @override
  Future<SyncStatus> status() async => _rust.syncStatus;

  @override
  void cancel() => cancelled = true;

  @override
  void dispose() => isDisposed = true;
}

SyncOutcome syncOutcome({
  List<String> pulled = const [],
  List<String> conflictCopies = const [],
  List<String> luts = const [],
  List<SkippedSidecar> skipped = const [],
  SyncEnd end = SyncEnd.finished,
  String? error,
}) => SyncOutcome(
  pulled: pulled,
  pushed: const [],
  conflictCopies: conflictCopies,
  smartPreviews: const [],
  luts: luts,
  skipped: skipped,
  end: end,
  error: error,
);

/// A photo of 2560 x 1280 pixels that remembers the sizes it was rendered in. Its edit is the
/// exposure and the contrast.
class FakePhoto implements OpenPhoto {
  FakePhoto(this._rust, this.rawFile)
    : editLock = _rust.editLock,
      missingLut = _rust.missingLut;

  final FakeRust _rust;
  final String rawFile;
  final rendered = <int>[];

  /// The sizes that its Before was rendered in.
  final renderedBefores = <int>[];

  var _edit = (exposure: 0.0, contrast: 0.0);
  (({double exposure, double contrast}),)? _beforeDrag;
  final _undo = <({double exposure, double contrast})>[];
  final _redo = <({double exposure, double contrast})>[];

  double get exposure => _edit.exposure;
  double get contrast => _edit.contrast;

  @override
  final EditLock? editLock;

  @override
  final String? missingLut;

  @override
  EditState get editState {
    AdjustmentState state(Adjustment adjustment, double value, double limit) =>
        AdjustmentState(
          adjustment: adjustment,
          value: value,
          minimum: -limit,
          maximum: limit,
          neutral: 0,
          initial: 0,
          changed: value != 0,
        );
    return EditState(
      adjustments: [
        state(Adjustment.exposure, exposure, 5),
        state(Adjustment.contrast, contrast, 1),
      ],
      blackAndWhite: false,
      canUndo: _undo.isNotEmpty,
      canRedo: _redo.isNotEmpty,
    );
  }

  @override
  Future<void> keepThisVersion({required int otherVersions}) async {
    if (!_rust.outdated) _rust.write('this version, not $otherVersions');
  }

  @override
  Future<bool> isOutdated() async => _rust.outdated;

  @override
  void dragAdjustment({required Adjustment adjustment, required double value}) {
    _beforeDrag ??= (_edit,);
    _edit = adjustment == Adjustment.exposure
        ? (exposure: value, contrast: contrast)
        : (exposure: exposure, contrast: value);
  }

  @override
  void finishDrag() {
    final before = _beforeDrag;
    if (before != null) _undo.add(before.$1);
    _beforeDrag = null;
  }

  @override
  void resetAdjustment({required Adjustment adjustment}) {
    dragAdjustment(adjustment: adjustment, value: 0);
    finishDrag();
  }

  @override
  void resetAdjustments() {
    _undo.add(_edit);
    _edit = (exposure: 0, contrast: 0);
  }

  @override
  void undo() {
    _redo.add(_edit);
    _edit = _undo.removeLast();
  }

  @override
  void redo() {
    _undo.add(_edit);
    _edit = _redo.removeLast();
  }

  /// Fails like a full disk while [FakeRust.writes] is off.
  @override
  Future<String> writeJpeg({required String folder}) async {
    if (!_rust.writes) throw 'The disk is full';
    sharedExposures.add(exposure);
    return '$folder/${rawFile.split('/').last.split('.').first}.jpg';
  }

  /// The exposure of each JPEG that was written to share.
  final sharedExposures = <double>[];

  @override
  Future<void> save() async {
    final edit =
        'exposure ${exposure.toStringAsFixed(1)}, '
        'contrast ${contrast.toStringAsFixed(1)}';
    await _rust.writeHold;
    _rust.write(edit);
  }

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
    return _pixels(longEdge - 3, longEdge ~/ 2);
  }

  /// Another two pixels smaller, to tell it from the edited photo.
  @override
  Future<RenderedPhoto> renderBefore({required int longEdge}) async {
    renderedBefores.add(longEdge);
    await hold?.future;
    return _pixels(longEdge - 5, longEdge ~/ 2);
  }

  RenderedPhoto _pixels(int width, int height) {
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
