import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

/// The colors of the app. Next to photos they are neutral, so that they do not change how the
/// colors of a photo look.
abstract final class AppColors {
  /// Behind an open photo.
  static const photo = Colors.black;

  /// Behind the library and all other pages. The start screens of iOS and Android have it too.
  static const page = Color(0xFF161618);

  /// Buttons, tiles and groups on [page].
  static const raised = Color(0xFF2A2A2D);
  static const text = Colors.white;
  static const secondaryText = Color(0xFFA1A1A6);

  /// Only for the main action, the changed part of a value, and what is selected.
  static const accent = Color(0xFF9D8CFF);
  static const error = Color(0xFFFF8A80);
}

/// How long bars and panels take to come and go. No time at all when the phone is set to reduce
/// motion.
Duration motion(BuildContext context) =>
    reducesMotion(context) ? Duration.zero : const Duration(milliseconds: 240);

/// Whether the phone is set to reduce motion. iOS and Android have a flag of their own for it.
bool reducesMotion(BuildContext context) =>
    MediaQuery.disableAnimationsOf(context) ||
    MediaQuery.reduceMotionOf(context);

const motionCurve = Curves.easeOutCubic;

/// The look of all pages, in the system font.
ThemeData appTheme() {
  const colors = ColorScheme.dark(
    primary: AppColors.accent,
    onPrimary: Colors.black,
    secondary: AppColors.accent,
    onSecondary: Colors.black,
    surface: AppColors.page,
    onSurface: AppColors.text,
    onSurfaceVariant: AppColors.secondaryText,
    surfaceContainer: AppColors.raised,
    surfaceContainerHigh: AppColors.raised,
    surfaceContainerHighest: AppColors.raised,
    error: AppColors.error,
  );
  const button = Size(64, 48);
  // Styles that replace those of a component need the system font named too.
  final text = ThemeData(colorScheme: colors).textTheme;
  final title = text.titleMedium!.copyWith(
    fontSize: 17,
    fontWeight: FontWeight.w600,
  );
  final buttonText = text.labelLarge!.copyWith(
    fontSize: 16,
    fontWeight: FontWeight.w600,
  );
  return ThemeData(
    colorScheme: colors,
    scaffoldBackgroundColor: AppColors.page,
    canvasColor: AppColors.raised,
    splashFactory: NoSplash.splashFactory,
    appBarTheme: AppBarTheme(
      backgroundColor: AppColors.page,
      surfaceTintColor: Colors.transparent,
      scrolledUnderElevation: 0,
      centerTitle: true,
      titleTextStyle: title,
      systemOverlayStyle: SystemUiOverlayStyle.light,
    ),
    filledButtonTheme: FilledButtonThemeData(
      style: FilledButton.styleFrom(
        minimumSize: button,
        shape: const StadiumBorder(),
        textStyle: buttonText,
      ),
    ),
    outlinedButtonTheme: OutlinedButtonThemeData(
      style: OutlinedButton.styleFrom(
        minimumSize: button,
        shape: const StadiumBorder(),
        side: BorderSide.none,
        backgroundColor: AppColors.raised,
        foregroundColor: AppColors.text,
        textStyle: buttonText,
      ),
    ),
    textButtonTheme: TextButtonThemeData(
      style: TextButton.styleFrom(foregroundColor: AppColors.accent),
    ),
    listTileTheme: ListTileThemeData(
      iconColor: AppColors.secondaryText,
      subtitleTextStyle: text.bodySmall!.copyWith(
        fontSize: 13,
        color: AppColors.secondaryText,
      ),
    ),
    popupMenuTheme: PopupMenuThemeData(
      color: AppColors.raised,
      surfaceTintColor: Colors.transparent,
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(14)),
    ),
    snackBarTheme: SnackBarThemeData(
      behavior: SnackBarBehavior.floating,
      backgroundColor: AppColors.raised,
      contentTextStyle: text.bodyMedium,
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(14)),
    ),
  );
}
