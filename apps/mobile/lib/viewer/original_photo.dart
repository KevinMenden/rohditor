import 'dart:ui' as ui;

import 'package:material_ui/material_ui.dart';

import '../look/app_theme.dart';
import '../src/rust/open_photo.dart';
import 'rendered_image.dart';

/// The open photo without its edits, to show in place of it for a moment.
///
/// It is rendered when it is first shown and kept, as no edit on the phone changes it.
class OriginalPhoto extends ChangeNotifier {
  ui.Image? _image;
  bool _wanted = false;

  /// Long edge that [_image], or the render on its way, was asked for; 0 without one.
  int _edge = 0;

  /// Counts what makes a render on its way useless.
  int _generation = 0;

  /// What to draw in place of the photo, if anything.
  ui.Image? get shown => _wanted ? _image : null;

  /// Show the original of [photo] until [hide], once it is rendered with [longEdge] pixels.
  Future<void> show(OpenPhoto photo, int longEdge) async {
    _wanted = true;
    notifyListeners();
    // The photo is larger on the screen after the phone was turned.
    if (_edge >= longEdge) return;
    _edge = longEdge;
    final generation = ++_generation;
    try {
      final image = await toImage(
        await photo.renderOriginal(longEdge: longEdge),
      );
      if (generation != _generation) return image.dispose();
      _image?.dispose();
      _image = image;
      notifyListeners();
    } catch (error) {
      debugPrint('viewer: rendering the original: $error');
      if (generation == _generation) forget();
    }
  }

  void hide() {
    _wanted = false;
    notifyListeners();
  }

  /// Drop the render, because memory is low or another photo or edit was opened.
  void forget() {
    _drop();
    notifyListeners();
  }

  void _drop() {
    _generation++;
    _edge = 0;
    _image?.dispose();
    _image = null;
  }

  @override
  void dispose() {
    _drop();
    super.dispose();
  }
}

/// Says "Original" over [child] while the [original] is shown there.
class OriginalLabel extends StatelessWidget {
  const OriginalLabel({super.key, required this.original, required this.child});

  final OriginalPhoto original;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    return Stack(
      fit: StackFit.expand,
      children: [
        child,
        Align(
          alignment: Alignment.topCenter,
          child: ListenableBuilder(
            listenable: original,
            builder: (_, label) =>
                original.shown == null ? const SizedBox.shrink() : label!,
            child: Container(
              margin: const EdgeInsets.all(12),
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
              decoration: ShapeDecoration(
                color: AppColors.page.withValues(alpha: 0.72),
                shape: const StadiumBorder(),
              ),
              child: const Text(
                'Original',
                style: TextStyle(fontSize: 13, fontWeight: FontWeight.w600),
              ),
            ),
          ),
        ),
      ],
    );
  }
}
