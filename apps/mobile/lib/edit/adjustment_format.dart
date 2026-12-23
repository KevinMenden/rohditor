import '../src/rust/api.dart';

/// How an adjustment is called, written and laid out on its slider. The numbers read as in the
/// desktop app.
extension AdjustmentFormat on AdjustmentState {
  String get name => switch (adjustment) {
    Adjustment.exposure => 'Exposure',
    Adjustment.contrast => 'Contrast',
    Adjustment.highlights => 'Highlights',
    Adjustment.shadows => 'Shadows',
    Adjustment.temperature => 'Temperature',
    Adjustment.tint => 'Tint',
    Adjustment.saturation => 'Saturation',
  };

  String get text => textOf(value);

  /// [value] as shown: stops, kelvins, or the distance from no effect in percent.
  String textOf(double value) => switch (adjustment) {
    Adjustment.exposure => '${_signed(value, 2)} EV',
    Adjustment.temperature => '${value.round()} K',
    _ => _signed((value - neutral) * 100, 0),
  };

  /// Where the slider stands, from 0 to 1.
  double get position => (_track(value) - _track(minimum)) / _length;

  /// The value of a slider at [position].
  double valueAt(double position) =>
      _value(_track(minimum) + position * _length);

  double get _length => _track(maximum) - _track(minimum);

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
