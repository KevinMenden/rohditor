import 'package:material_ui/material_ui.dart';

import 'app_theme.dart';

/// An icon on a round grey button.
class RoundButton extends StatelessWidget {
  const RoundButton({
    super.key,
    required this.icon,
    required this.tooltip,
    required this.onPressed,
    this.size = 40,
  });

  final Widget icon;
  final String tooltip;
  final VoidCallback? onPressed;
  final double size;

  @override
  Widget build(BuildContext context) {
    return IconButton(
      icon: icon,
      tooltip: tooltip,
      onPressed: onPressed,
      iconSize: 20,
      style: IconButton.styleFrom(
        fixedSize: Size.square(size),
        backgroundColor: AppColors.raised,
        disabledBackgroundColor: AppColors.raised.withValues(alpha: 0.5),
        foregroundColor: AppColors.text,
        disabledForegroundColor: AppColors.text.withValues(alpha: 0.3),
      ),
    );
  }
}
