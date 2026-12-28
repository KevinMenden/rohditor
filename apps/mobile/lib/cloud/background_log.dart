import 'dart:io';

import 'package:flutter/foundation.dart';

/// When the phone ran the regular background sync during the last day. Android and iOS decide that
/// themselves, iOS above all, so this is how to find out.
class BackgroundLog {
  /// For the sync that keeps its files in [syncRoot].
  BackgroundLog(String syncRoot)
    : _file = File('$syncRoot/background-syncs.txt');

  final File _file;

  /// The runs in the 24 hours before [now], oldest first.
  List<DateTime> lastDay(DateTime now) {
    try {
      if (!_file.existsSync()) return const [];
      return [
        for (final line in _file.readAsLinesSync())
          if (DateTime.tryParse(line) case final time?
              when now.difference(time) < const Duration(days: 1))
            time,
      ];
    } on FileSystemException catch (error) {
      debugPrint('background sync: $error');
      return const [];
    }
  }

  /// Note a run, and forget those from before the last day. A failure is not worth the sync.
  void add(DateTime now) {
    final times = [...lastDay(now), now];
    try {
      _file.parent.createSync(recursive: true);
      _file.writeAsStringSync(
        times.map((time) => time.toUtc().toIso8601String()).join('\n'),
      );
    } on FileSystemException catch (error) {
      debugPrint('background sync: $error');
    }
  }
}
