import 'dart:async';

/// Runs thumbnail renders one at a time, because each holds a whole smart preview in memory.
///
/// The newest request runs first: after a quick scroll those are the photos on the screen.
class ThumbnailQueue {
  final _waiting = <ThumbnailRequest>[];
  bool _running = false;

  ThumbnailRequest add(Future<String> Function() render) {
    final request = ThumbnailRequest._(this, render);
    _waiting.add(request);
    unawaited(_run());
    return request;
  }

  Future<void> _run() async {
    if (_running) return;
    _running = true;
    while (_waiting.isNotEmpty) {
      final request = _waiting.removeLast();
      try {
        request._result.complete(await request._render());
      } catch (error, stack) {
        request._result.completeError(error, stack);
      }
    }
    _running = false;
  }
}

/// A thumbnail that was asked for.
class ThumbnailRequest {
  ThumbnailRequest._(this._queue, this._render);

  final ThumbnailQueue _queue;
  final Future<String> Function() _render;
  final _result = Completer<String>();

  /// The path of the thumbnail file. Never completes after a [cancel] that came in time.
  Future<String> get path => _result.future;

  /// Drop the request if it has not started.
  void cancel() => _queue._waiting.remove(this);
}
