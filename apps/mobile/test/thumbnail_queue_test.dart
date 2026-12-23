import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:rohditor_mobile/library/thumbnail_queue.dart';

void main() {
  test('one render runs at a time, the newest request first', () async {
    final queue = ThumbnailQueue();
    final order = <String>[];
    ThumbnailRequest add(String name) => queue.add(() async {
      order.add(name);
      return name;
    });

    final running = Completer<String>();
    final first = queue.add(() => running.future);
    final second = add('second');
    final cancelled = add('cancelled');
    final third = add('third');
    cancelled.cancel();
    await pumpEventQueue();
    expect(order, isEmpty, reason: 'the first still runs');

    running.complete('first');
    expect(await first.path, 'first');
    expect(await second.path, 'second');
    expect(await third.path, 'third');
    expect(order, ['third', 'second']);
  });

  test('a failed render does not stop the others', () async {
    final queue = ThumbnailQueue();
    final failed = queue.add(() async => throw 'damaged');
    await expectLater(failed.path, throwsA('damaged'));
    expect(await queue.add(() async => 'next').path, 'next');
  });
}
