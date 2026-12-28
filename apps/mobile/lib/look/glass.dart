import 'dart:ui';

import 'package:material_ui/material_ui.dart';

/// A bar that lets what is behind it shine through, blurred.
class Glass extends StatelessWidget {
  const Glass({
    super.key,
    required this.color,
    this.opacity = 0.72,
    required this.child,
  });

  final Color color;

  /// How much of [color] covers what is behind; at 0 there is no blur either.
  final double opacity;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    return ClipRect(
      child: BackdropFilter(
        filter: ImageFilter.blur(sigmaX: 24, sigmaY: 24),
        enabled: opacity > 0,
        child: ColoredBox(
          color: color.withValues(alpha: opacity),
          child: child,
        ),
      ),
    );
  }
}
