import 'package:material_ui/material_ui.dart';

import 'app_theme.dart';

/// An icon on a round grey button.
class RoundButton extends StatelessWidget {
  const RoundButton({
    super.key,
    required this.icon,
    required this.tooltip,
    required this.onPressed,
  });

  final Widget icon;
  final String tooltip;
  final VoidCallback? onPressed;

  @override
  Widget build(BuildContext context) {
    return IconButton(
      icon: icon,
      tooltip: tooltip,
      onPressed: onPressed,
      iconSize: 20,
      style: IconButton.styleFrom(
        fixedSize: const Size.square(40),
        backgroundColor: AppColors.raised,
        disabledBackgroundColor: AppColors.raised.withValues(alpha: 0.5),
        foregroundColor: AppColors.text,
        disabledForegroundColor: AppColors.text.withValues(alpha: 0.3),
      ),
    );
  }
}
