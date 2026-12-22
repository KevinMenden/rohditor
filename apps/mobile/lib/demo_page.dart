import 'dart:async';
import 'dart:developer';
import 'dart:ui' as ui;

import 'package:flutter/foundation.dart';
import 'package:flutter/scheduler.dart';
import 'package:material_ui/material_ui.dart';

import 'src/rust/api.dart';

/// The smart preview size for a 3:2 photo.
const demoWidth = 2560;
const demoHeight = 1707;

/// Shows an image rendered in Rust and how long each step to the screen took.
class DemoPage extends StatefulWidget {
  const DemoPage({super.key});

  @override
  State<DemoPage> createState() => _DemoPageState();
}

class _DemoPageState extends State<DemoPage> {
  ui.Image? _image;
  String _status = 'Rendering…';
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    unawaited(_render());
  }

  @override
  void dispose() {
    _image?.dispose();
    super.dispose();
  }

  Future<void> _render() async {
    if (_busy) return;
    _busy = true;
    try {
      final called = Timeline.now;
      final demo = await renderDemo(width: demoWidth, height: demoHeight);
      final received = Timeline.now;
      final image = await _toImage(demo.rgba);
      final uploaded = Timeline.now;
      if (!mounted) {
        image.dispose();
        return;
      }

      final drawn = _nextFrameRastered();
      final previous = _image;
      setState(() => _image = image);
      final rastered = await drawn;
      previous?.dispose();

      final transfer = received - called - demo.renderMicros;
      _show(
        'Rust render ${_ms(demo.renderMicros)}\n'
        'Rust to Dart ${_ms(transfer)}, to image ${_ms(uploaded - received)}, '
        'drawn ${_ms(rastered - uploaded)}\n'
        'Rust to screen ${_ms(rastered - called - demo.renderMicros)}',
      );
    } catch (error) {
      _show('Rendering failed: $error');
    } finally {
      _busy = false;
    }
  }

  void _show(String status) {
    debugPrint('demo: ${status.replaceAll('\n', '; ')}');
    if (mounted) setState(() => _status = status);
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(
        title: Text('Rohditor ${version()}'),
        actions: [
          IconButton(
            onPressed: _render,
            tooltip: 'Render again',
            icon: const Icon(Icons.refresh),
          ),
        ],
      ),
      body: SafeArea(
        child: Column(
          children: [
            Expanded(
              child: Center(
                child: RawImage(image: _image, fit: BoxFit.contain),
              ),
            ),
            Padding(
              padding: const EdgeInsets.all(16),
              child: Text(_status, textAlign: TextAlign.center),
            ),
          ],
        ),
      ),
    );
  }
}

Future<ui.Image> _toImage(Uint8List rgba) {
  final completer = Completer<ui.Image>();
  ui.decodeImageFromPixels(
    rgba,
    demoWidth,
    demoHeight,
    ui.PixelFormat.rgba8888,
    completer.complete,
  );
  return completer.future;
}

/// When the next frame that starts building from now on was rastered, on the [Timeline] clock.
Future<int> _nextFrameRastered() {
  final asked = Timeline.now;
  final completer = Completer<int>();
  late final TimingsCallback callback;
  callback = (timings) {
    for (final timing in timings) {
      if (timing.timestampInMicroseconds(ui.FramePhase.buildStart) >= asked) {
        SchedulerBinding.instance.removeTimingsCallback(callback);
        completer.complete(
          timing.timestampInMicroseconds(ui.FramePhase.rasterFinish),
        );
        return;
      }
    }
  };
  SchedulerBinding.instance.addTimingsCallback(callback);
  return completer.future;
}

String _ms(int micros) => '${(micros / 1000).toStringAsFixed(1)} ms';
