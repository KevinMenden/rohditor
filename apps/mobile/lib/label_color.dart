import 'package:material_ui/material_ui.dart';

import 'src/rust/api.dart';

/// The color a label is drawn in.
Color labelColor(PhotoLabel label) => switch (label) {
  PhotoLabel.red => Colors.red,
  PhotoLabel.yellow => Colors.yellow,
  PhotoLabel.green => Colors.green,
  PhotoLabel.blue => Colors.blue,
  PhotoLabel.purple => Colors.purple,
};
