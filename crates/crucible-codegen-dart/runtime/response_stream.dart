import 'dart:async';
import 'cancellation.dart';
import 'codec.dart' show wireObject;
import 'errors.dart';
import 'json.dart';
import 'stream_sse.dart';
import 'stream_transport.dart';
import 'transport.dart';

export 'stream_sse.dart' show StreamProtocolError;
export 'stream_transport.dart'
    show StreamingHttpTransport, StreamingHttpResponse;

/// One open response. Consume it with [Stream.listen] or await-for.
/// If abandoning it before listening, call [close].
final class ResponseStream<T> extends Stream<T> {
  final StreamingHttpResponse _response;
  final CallScope _scope;
  final StreamFrames _frames;
  final T Function(Map<String, Object?>) _decode;
  final ServiceError Function(Map<String, Object?>) _lateError;
  final void Function() _release;
  late final void Function() _unlink;
  StreamIterator<T>? _reader;
  var _listened = false;
  var _closed = false;

  ResponseStream(this._response, this._scope, int limit, this._decode,
      this._lateError, this._release)
      : _frames = StreamFrames(limit) {
    _unlink = _scope.token.listen(() {
      _response.close();
      _scope.close();
      _release();
    });
  }

  HttpResponse get metadata => _response.metadata;

  /// Stops consumption and releases the connection, even before listening.
  void close() {
    if (_closed) return;
    _closed = true;
    _scope.token.cancel();
    _unlink();
    _scope.close();
    _response.close();
    unawaited(_reader?.cancel());
  }

  @override
  StreamSubscription<T> listen(void Function(T)? onData,
      {Function? onError, void Function()? onDone, bool? cancelOnError}) {
    if (_listened) throw StateError('A response stream has one consumer');
    _listened = true;
    late final StreamController<T> controller;
    Completer<void>? paused;
    var cancelled = false;
    void resume() {
      paused?.complete();
      paused = null;
    }

    Future<void> iterate() async {
      try {
        if (_closed) return;
        final reader = _reader = StreamIterator(_items());
        var hasItem = false;
        while (!_closed) {
          _scope.check();
          if (controller.isPaused) {
            await (paused ??= Completer<void>()).future;
          } else if (hasItem) {
            hasItem = false;
            controller.add(reader.current);
          } else {
            if (!await _scope.run(reader.moveNext)) return;
            hasItem = true;
          }
        }
      } catch (error, stack) {
        if (!cancelled && !_closed) controller.addError(error, stack);
      } finally {
        close();
        unawaited(controller.close());
      }
    }

    controller = StreamController<T>(
        sync: true,
        onListen: () => unawaited(Future<void>(iterate)),
        onResume: resume,
        onCancel: () {
          cancelled = true;
          close();
          resume();
        });
    // An explicit close while paused also wakes the producer.
    final unlinkPause = _scope.token.listen(resume);
    unawaited(controller.done.whenComplete(unlinkPause));
    return controller.stream.listen(onData,
        onError: onError, onDone: onDone, cancelOnError: cancelOnError);
  }

  Stream<T> _items() async* {
    ServiceError? terminalError;
    try {
      await for (final chunk in _response.body) {
        for (final byte in chunk) {
          _scope.check();
          final frame = _frames.push(byte);
          if (frame == null) continue;
          final (event, data) = frame;
          final object = wireObject(exactJsonDecode(data));
          switch (event) {
            case '' || 'message':
              final item = _decode(object);
              _scope.check();
              yield item;
            case 'crucible.complete':
              if (object.isNotEmpty)
                throw const StreamProtocolError('Invalid completion');
              _frames.terminal = true;
            case 'crucible.error':
              terminalError = _lateError(object);
              _frames.terminal = true;
            default:
              throw const StreamProtocolError('Unknown event');
          }
        }
      }
      _frames.finish();
      _scope.check();
    } on StreamProtocolError {
      _scope.check();
      rethrow;
    } catch (_) {
      _scope.check();
      throw const StreamProtocolError('Invalid or interrupted response stream');
    }
    if (terminalError != null) throw terminalError;
  }
}
