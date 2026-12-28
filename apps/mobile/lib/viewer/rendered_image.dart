import 'dart:async';
import 'dart:ui' as ui;

import '../src/rust/api.dart';

/// The pixels of a [photo] that Rust rendered, ready to draw.
Future<ui.Image> toImage(RenderedPhoto photo) {
  final completer = Completer<ui.Image>();
  ui.decodeImageFromPixels(
    photo.rgba,
    photo.width,
    photo.height,
    ui.PixelFormat.rgba8888,
    completer.complete,
  );
  return completer.future;
}
