import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../look/app_theme.dart';
import '../src/rust/api.dart';
import 'photo_thumbnail.dart';
import 'preview_state.dart';
import 'thumbnails.dart';

/// A photo in the library: its thumbnail, and a badge when its smart preview is not up to date or
/// there is another version of its edit. One that does not open is a grey tile with its name.
/// Holding it selects it, and then a tap does so for the others.
///
/// Give it the [Thumbnails.version] of the photo as a key.
class PhotoTile extends StatefulWidget {
  const PhotoTile({
    super.key,
    required this.photo,
    required this.thumbnails,
    required this.onOpen,
    required this.onSelect,
    this.selected,
    this.away = false,
  });

  final Photo photo;
  final Thumbnails thumbnails;
  final VoidCallback onOpen;

  /// Select the photo, or no longer.
  final VoidCallback onSelect;

  /// Whether the photo is selected, `null` while none is.
  final bool? selected;

  /// Whether the viewer has the photo, which leaves its place here empty.
  final bool away;

  @override
  State<PhotoTile> createState() => _PhotoTileState();
}

class _PhotoTileState extends State<PhotoTile> {
  bool _failed = false;
  bool _pressed = false;

  /// Say why the photo does not open, and what helps.
  void _explain() {
    const onComputer =
        'open the photo in Rohditor on your computer, with “Write smart '
        'previews” on in its settings.';
    final text = switch (widget.photo.smartPreview) {
      SmartPreviewStatus.missing =>
        'This photo has no smart preview yet. To write it, $onComputer',
      SmartPreviewStatus.tooNew =>
        'This smart preview was written by a newer Rohditor. Update this app '
            'to see it.',
      SmartPreviewStatus.tooOld =>
        'This smart preview was written by an older Rohditor. To write it '
            'again, $onComputer',
      _ => 'This smart preview is damaged. To write it again, $onComputer',
    };
    ScaffoldMessenger.of(context)
      ..hideCurrentSnackBar()
      ..showSnackBar(SnackBar(content: Text(text)));
  }

  @override
  Widget build(BuildContext context) {
    final photo = widget.photo;
    // What the badge shows.
    final state = _failed ? damagedPreview : photoState(photo);
    final selected = widget.selected;
    return Semantics(
      // Also when it is alone in its row, whose node it would merge into.
      container: true,
      label: [photo.name, ?state?.$2].join(', '),
      button: true,
      selected: selected,
      excludeSemantics: true,
      onTap: _tap,
      onLongPress: _hold,
      child: GestureDetector(
        onTap: _tap,
        onLongPress: _hold,
        onTapDown: (_) => setState(() => _pressed = true),
        onTapUp: (_) => setState(() => _pressed = false),
        onTapCancel: () => setState(() => _pressed = false),
        child: Opacity(
          opacity: widget.away ? 0 : 1,
          child: Stack(
            fit: StackFit.expand,
            children: [
              AnimatedScale(
                duration: motion(context),
                curve: motionCurve,
                scale: selected ?? false
                    ? 0.86
                    : _pressed
                    ? 0.96
                    : 1,
                child: _picture(state),
              ),
              if (selected != null)
                Align(
                  alignment: Alignment.bottomRight,
                  child: _Check(selected: selected),
                ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _picture((IconData, String)? state) => ColoredBox(
    color: AppColors.raised,
    child: Stack(
      fit: StackFit.expand,
      children: [
        PhotoThumbnail(
          photo: widget.photo,
          thumbnails: widget.thumbnails,
          fit: BoxFit.cover,
          empty: _Name(widget.photo.name),
          onFailed: () => setState(() => _failed = true),
        ),
        if (state != null)
          Align(alignment: Alignment.topRight, child: _Badge(state.$1)),
      ],
    ),
  );

  void _tap() {
    if (widget.selected != null) return widget.onSelect();
    canOpen(widget.photo) ? widget.onOpen() : _explain();
  }

  void _hold() {
    unawaited(HapticFeedback.mediumImpact());
    widget.onSelect();
  }
}

/// The name of a photo that there is no picture of.
class _Name extends StatelessWidget {
  const _Name(this.name);

  final String name;

  @override
  Widget build(BuildContext context) {
    return Align(
      alignment: Alignment.bottomLeft,
      child: Padding(
        padding: const EdgeInsets.all(8),
        child: Text(
          name,
          maxLines: 2,
          overflow: TextOverflow.ellipsis,
          style: const TextStyle(fontSize: 12, color: AppColors.secondaryText),
        ),
      ),
    );
  }
}

class _Badge extends StatelessWidget {
  const _Badge(this.icon);

  final IconData icon;

  @override
  Widget build(BuildContext context) {
    return Container(
      margin: const EdgeInsets.all(6),
      padding: const EdgeInsets.all(5),
      decoration: BoxDecoration(
        shape: BoxShape.circle,
        color: Colors.black.withValues(alpha: 0.6),
      ),
      child: Icon(icon, size: 14, color: AppColors.text),
    );
  }
}

/// Shows whether a photo is selected.
class _Check extends StatelessWidget {
  const _Check({required this.selected});

  final bool selected;

  @override
  Widget build(BuildContext context) {
    return Container(
      width: 24,
      height: 24,
      margin: const EdgeInsets.all(6),
      decoration: BoxDecoration(
        shape: BoxShape.circle,
        color: selected
            ? AppColors.accent
            : Colors.black.withValues(alpha: 0.3),
        border: Border.all(color: AppColors.text, width: 1.5),
      ),
      child: selected
          ? const Icon(Icons.check, size: 16, color: Colors.black)
          : null,
    );
  }
}
