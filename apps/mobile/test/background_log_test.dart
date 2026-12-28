import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:rohditor_mobile/cloud/background_log.dart';
import 'package:rohditor_mobile/cloud/sync_text.dart';

void main() {
  late Directory folder;
  setUp(() => folder = Directory.systemTemp.createTempSync('rohditor'));
  tearDown(() => folder.deleteSync(recursive: true));

  test('counts the background syncs of the last day', () {
    // Not there before the first sync.
    final log = BackgroundLog('${folder.path}/cloud');
    final first = DateTime(2026, 12, 28, 7);
    expect(log.lastDay(first), isEmpty);

    final second = first.add(const Duration(hours: 5));
    log.add(first);
    log.add(second);
    expect(log.lastDay(second).map((time) => time.toLocal()), [first, second]);

    final nextMorning = first.add(const Duration(hours: 25));
    expect(log.lastDay(nextMorning).single.toLocal(), second);
    log.add(nextMorning);
    final file = File('${folder.path}/cloud/background-syncs.txt');
    expect(file.readAsLinesSync(), hasLength(2));
  });

  test('a line that was cut off does not count', () {
    final now = DateTime.now();
    File('${folder.path}/background-syncs.txt')
        .writeAsStringSync('${now.toUtc().toIso8601String()}\n2026-1');
    expect(BackgroundLog(folder.path).lastDay(now), hasLength(1));
  });

  test('a file that cannot be read starts again', () {
    final file = File('${folder.path}/background-syncs.txt')
      ..writeAsBytesSync([0xff, 0xfe]);
    final now = DateTime.now();
    final log = BackgroundLog(folder.path);
    expect(log.lastDay(now), isEmpty);
    log.add(now);
    expect(log.lastDay(now), hasLength(1));
    expect(file.readAsLinesSync(), hasLength(1));
  });

  test('the text says how often it was', () {
    expect([0, 1, 3].map(backgroundSyncText), [
      'Background sync: not in the last 24 hours',
      'Background sync: once in the last 24 hours',
      'Background sync: 3 times in the last 24 hours',
    ]);
  });
}
