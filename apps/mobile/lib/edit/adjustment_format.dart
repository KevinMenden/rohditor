import 'dart:math';

import '../src/rust/api.dart';

/// How an adjustment is called, written and laid out on the dial. The numbers read as in the
/// desktop app.
extension AdjustmentFormat on AdjustmentState {
  String get name => switch (adjustment) {
    Adjustment.exposure => 'Exposure',
    Adjustment.contrast => 'Contrast',
    Adjustment.highlights => 'Highlights',
    Adjustment.shadows => 'Shadows',
    Adjustment.whites => 'Whites',
    Adjustment.blacks => 'Blacks',
    Adjustment.temperature => 'Temperature',
    Adjustment.tint => 'Tint',
    Adjustment.saturation => 'Saturation',
    Adjustment.vibrance => 'Vibrance',
    Adjustment.texture => 'Texture',
    Adjustment.clarity => 'Clarity',
    Adjustment.dehaze => 'Dehaze',
    Adjustment.vignette => 'Vignette',
  };

  String get text => textOf(value);

  /// [value] as shown: stops, kelvins, or the distance from no effect in percent.
  String textOf(double value) => switch (adjustment) {
    Adjustment.exposure => '${_signed(value, 2)} EV',
    Adjustment.temperature => '${value.round()} K',
    _ => _signed((value - neutral) * 100, 0),
  };

  /// The value without its unit, for where there is little room.
  String get shortText => text.split(' ').first;

  /// How many ticks of the dial [value] is above the one that a reset gives.
  double ticksOf(double value) => (_track(value) - _track(initial)) / _tick;

  /// The value that is [ticks] above the one that a reset gives, or the nearest there is.
  double valueAt(double ticks) =>
      // Limited before it is a temperature, which has no meaning beyond infinitely many kelvins.
      _value(
        (_track(initial) + ticks * _tick).clamp(
          _track(minimum),
          _track(maximum),
        ),
      );

  /// How far the value is from the one that a reset gives, from -1 to 1. The end that is further
  /// away is at 1 or -1.
  double get distance {
    final longest = max(-ticksOf(minimum), ticksOf(maximum));
    return ticksOf(value) / longest;
  }

  /// Between two ticks: 0.1 stops, 5 mireds or 2 percent.
  double get _tick => switch (adjustment) {
    Adjustment.exposure => 0.1,
    Adjustment.temperature => 5e-6,
    _ => 0.02,
  };

  /// Temperature feels even in mireds, everything else is linear.
  double _track(double value) =>
      adjustment == Adjustment.temperature ? -1 / value : value;

  double _value(double track) =>
      adjustment == Adjustment.temperature ? -1 / track : track;
}

String _signed(double value, int digits) {
  final text = value.toStringAsFixed(digits);
  // Neither "-0" nor "+0".
  if (double.parse(text) == 0) return 0.toStringAsFixed(digits);
  return value > 0 ? '+$text' : text;
}
