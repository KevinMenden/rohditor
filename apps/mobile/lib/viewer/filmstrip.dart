import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../library/photo_thumbnail.dart';
import '../library/thumbnails.dart';
import '../look/app_theme.dart';
import '../src/rust/api.dart';
import 'photo_pager.dart';

/// Room for each photo in the strip, and how much of it is empty.
const _slot = 40.0;
const _gap = 4.0;
const _size = Size(_slot - _gap, 44);

/// The photo in the middle.
const _openSize = Size(52, 58);

/// Small thumbnails of all photos, with the open one larger in the middle. It moves along with the
/// photos, and dragging it or tapping a thumbnail goes to another photo.
class Filmstrip extends StatefulWidget {
  const Filmstrip({
    super.key,
    required this.position,
    required this.photoAt,
    required this.thumbnails,
    required this.onChoose,
  });

  final PagerPosition position;
  final Photo Function(int index) photoAt;
  final Thumbnails thumbnails;

  /// Called with each photo that comes into the middle by the user moving the strip.
  final ValueChanged<int> onChoose;

  @override
  State<Filmstrip> createState() => _FilmstripState();
}

class _FilmstripState extends State<Filmstrip> {
  late final _scroll = ScrollController(
    initialScrollOffset: widget.position.value * _slot,
  );

  /// Whether the user moves the strip, and not the photo.
  bool _leads = false;

  int get _count => widget.position.count;

  @override
  void initState() {
    super.initState();
    widget.position.addListener(_follow);
    _scroll.addListener(_lead);
  }

  @override
  void dispose() {
    widget.position.removeListener(_follow);
    _scroll.dispose();
    super.dispose();
  }

  void _follow() {
    final position = widget.position.value;
    // Only a finger on the photo leaves it between two, and then the photo leads.
    if (_leads && position == position.roundToDouble()) return;
    _leads = false;
    if (_scroll.hasClients) _scroll.jumpTo(position * _slot);
  }

  void _lead() {
    if (!_leads) return;
    final index = (_scroll.offset / _slot).round().clamp(0, _count - 1);
    if (index != widget.position.nearest) widget.onChoose(index);
  }

  /// Let the user move the strip. A row of photos that still comes to rest stops, since [_follow]
  /// would take the strip back.
  void _takeOver() {
    _leads = true;
    widget.onChoose(widget.position.nearest);
  }

  bool _scrolled(ScrollNotification notification) {
    if (notification is ScrollStartNotification) {
      if (notification.dragDetails != null) _takeOver();
    } else if (notification is ScrollEndNotification) {
      _leads = false;
    }
    return true;
  }

  void _tap(double fromMiddle) {
    final index = ((_scroll.offset + fromMiddle) / _slot).round();
    if (index < 0 || index >= _count) return;
    final duration = motion(context);
    if (duration == Duration.zero) return widget.onChoose(index);
    // Nothing scrolls then, and so nothing would end the lead.
    if (_scroll.offset == index * _slot) return;
    _takeOver();
    unawaited(
      _scroll.animateTo(index * _slot, duration: duration, curve: motionCurve),
    );
  }

  @override
  Widget build(BuildContext context) {
    final open = widget.position.nearest;
    String place(int index) => '${index + 1} of $_count';
    final before = open > 0;
    final after = open < _count - 1;
    // For a screen reader it is one control that steps through the photos.
    return Semantics(
      container: true,
      slider: true,
      label: 'Photo',
      value: place(open),
      increasedValue: after ? place(open + 1) : null,
      decreasedValue: before ? place(open - 1) : null,
      onIncrease: after ? () => widget.onChoose(open + 1) : null,
      onDecrease: before ? () => widget.onChoose(open - 1) : null,
      excludeSemantics: true,
      child: SizedBox(
        height: _openSize.height,
        child: LayoutBuilder(
          builder: (_, room) => GestureDetector(
            onTapUp: (details) =>
                _tap(details.localPosition.dx - room.maxWidth / 2),
            child: NotificationListener(
              onNotification: _scrolled,
              child: ListView.builder(
                controller: _scroll,
                scrollDirection: Axis.horizontal,
                physics: _SlotPhysics(
                  snaps: () => _leads,
                  parent: const BouncingScrollPhysics(),
                ),
                // Lets the first and the last photo reach the middle.
                padding: EdgeInsets.symmetric(
                  horizontal: (room.maxWidth - _slot) / 2,
                ),
                itemExtent: _slot,
                itemCount: _count,
                itemBuilder: (_, index) => _item(index),
              ),
            ),
          ),
        ),
      ),
    );
  }

  Widget _item(int index) {
    final photo = widget.photoAt(index);
    return AnimatedBuilder(
      animation: _scroll,
      builder: (_, thumbnail) {
        // From -1 for the photo after the middle, or any later one, to 1 for those before it.
        final way = (_scroll.offset / _slot - index).clamp(-1.0, 1.0);
        final size = Size.lerp(_openSize, _size, way.abs())!;
        return Transform.translate(
          // The others make room for the larger one.
          offset: Offset(-way * (_openSize.width - _size.width) / 2, 0),
          child: OverflowBox(
            minWidth: 0,
            minHeight: 0,
            maxWidth: size.width,
            maxHeight: size.height,
            child: SizedBox.fromSize(size: size, child: thumbnail),
          ),
        );
      },
      child: ClipRRect(
        borderRadius: BorderRadius.circular(4),
        child: ColoredBox(
          color: AppColors.raised,
          child: PhotoThumbnail(
            key: ValueKey(widget.thumbnails.version(photo)),
            photo: photo,
            thumbnails: widget.thumbnails,
            fit: BoxFit.cover,
          ),
        ),
      ),
    );
  }
}

/// Lets a scroll by the user end with a photo in the middle.
class _SlotPhysics extends ScrollPhysics {
  const _SlotPhysics({required this.snaps, super.parent});

  /// Whether to do so now. While the strip follows a swipe, it may stay between two photos.
  final bool Function() snaps;

  @override
  _SlotPhysics applyTo(ScrollPhysics? ancestor) =>
      _SlotPhysics(snaps: snaps, parent: buildParent(ancestor));

  @override
  Simulation? createBallisticSimulation(
    ScrollMetrics position,
    double velocity,
  ) {
    final free = super.createBallisticSimulation(position, velocity);
    // Beyond an end, the scroll comes back by itself.
    if (!snaps() || position.outOfRange) return free;
    final end = free?.x(double.infinity) ?? position.pixels;
    final target = ((end / _slot).round() * _slot).clamp(
      position.minScrollExtent,
      position.maxScrollExtent,
    );
    final tolerance = toleranceFor(position);
    if ((target - position.pixels).abs() < tolerance.distance) return null;
    return ScrollSpringSimulation(
      spring,
      position.pixels,
      target,
      velocity,
      tolerance: tolerance,
    );
  }
}
