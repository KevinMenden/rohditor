import 'package:material_ui/material_ui.dart';

import 'app_theme.dart';

/// Lets [child] fade out and give its height to what is around it, and come back.
class Collapsible extends StatelessWidget {
  const Collapsible({super.key, required this.visible, required this.child});

  final bool visible;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final duration = motion(context);
    return ExcludeSemantics(
      excluding: !visible,
      child: IgnorePointer(
        ignoring: !visible,
        child: ClipRect(
          child: AnimatedAlign(
            duration: duration,
            curve: motionCurve,
            alignment: Alignment.center,
            heightFactor: visible ? 1 : 0,
            child: AnimatedOpacity(
              duration: duration,
              opacity: visible ? 1 : 0,
              child: child,
            ),
          ),
        ),
      ),
    );
  }
}
