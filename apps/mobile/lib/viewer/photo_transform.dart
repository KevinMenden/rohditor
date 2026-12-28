import 'dart:math';

import 'package:material_ui/material_ui.dart';

/// The zoom and position of a photo that is centered in a viewport.
///
/// Keeps the photo in view: a side that is larger than the viewport covers it, and a smaller one
/// stays centered. `InteractiveViewer` alone would count the bars around the photo as part of it,
/// and let the user move into them.
class PhotoTransform extends TransformationController {
  Size _viewport = Size.zero;
  Size _photo = Size.zero;

  double get scale => value.getMaxScaleOnAxis();

  bool get zoomed => scale > 1.01;

  /// Whether the photo cannot be moved further to the right, because its left edge is in view.
  bool get showsLeftEdge => _left >= -0.5;

  /// Whether the photo cannot be moved further to the left.
  bool get showsRightEdge =>
      _left + _photo.width * scale <= _viewport.width + 0.5;

  /// Where the photo starts in the viewport.
  double get _left =>
      value.getTranslation().x + _origin(_viewport, _photo).dx * scale;

  /// The value at which the photo has this [scale], and what is at [spot] of the viewport now stays
  /// there.
  Matrix4 zoomedAt(Offset spot, double scale) =>
      _matrix(scale, spot - toScene(spot) * scale);

  /// Set the size of the viewport and that of the photo fitted into it. When they change, as when
  /// the phone is turned, the same part of the photo stays in the middle.
  void layout(Size viewport, Size photo, double maxScale) {
    if (viewport == _viewport && photo == _photo) return;
    final oldViewport = _viewport;
    final oldPhoto = _photo;
    _viewport = viewport;
    _photo = photo;
    if (oldPhoto.isEmpty) return;

    final middle =
        toScene(oldViewport.center(Offset.zero)) -
        _origin(oldViewport, oldPhoto);
    final newMiddle =
        _origin(viewport, photo) +
        Offset(
          middle.dx / oldPhoto.width * photo.width,
          middle.dy / oldPhoto.height * photo.height,
        );
    final newScale = min(scale, maxScale);
    value = _matrix(
      newScale,
      viewport.center(Offset.zero) - newMiddle * newScale,
    );
  }

  @override
  set value(Matrix4 matrix) {
    final scale = matrix.getMaxScaleOnAxis();
    final translation = matrix.getTranslation();
    final origin = _origin(_viewport, _photo);
    super.value = _matrix(
      scale,
      Offset(
        _keepInView(
          translation.x,
          origin.dx * scale,
          _photo.width * scale,
          _viewport.width,
        ),
        _keepInView(
          translation.y,
          origin.dy * scale,
          _photo.height * scale,
          _viewport.height,
        ),
      ),
    );
  }
}

/// Where the centered photo starts at scale 1.
Offset _origin(Size viewport, Size photo) => ((viewport - photo) as Offset) / 2;

Matrix4 _matrix(double scale, Offset translation) =>
    Matrix4.translationValues(translation.dx, translation.dy, 0)
      ..scaleByDouble(scale, scale, 1, 1);

/// The translation along one axis that keeps a photo of `length`, which starts at `start` without
/// it, in a viewport of length `viewport`.
double _keepInView(
  double translation,
  double start,
  double length,
  double viewport,
) {
  if (length <= viewport) return (viewport - length) / 2 - start;
  return translation.clamp(viewport - length - start, -start);
}
