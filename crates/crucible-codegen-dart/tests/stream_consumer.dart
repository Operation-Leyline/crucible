import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:streams_client/streams_client.dart';

void check(bool condition, String message) {
  if (!condition) throw StateError(message);
}

Future<void> fails<E>(
    Future<void> Function() call, void Function(E) inspect) async {
  try {
    await call();
  } catch (error) {
    if (error is! E) rethrow;
    inspect(error as E);
    return;
  }
  throw StateError('Expected $E');
}

class PlainTransport implements HttpTransport {
  @override
  Future<HttpResponse> send(HttpRequest request,
          {required bool readBody, required CancellationToken cancellation}) =>
      throw StateError('a plain transport must not be used for a stream');

  @override
  void close() {}
}

class CannedStreamTransport extends PlainTransport
    implements StreamingHttpTransport {
  final requests = <HttpRequest>[];
  var closed = 0;

  @override
  Future<StreamingHttpResponse> openStream(
      HttpRequest request, CancellationToken cancellation) async {
    requests.add(request);
    return StreamingHttpResponse(
        HttpResponse(status: 200, headers: {
          'content-type': 'text/event-stream; crucible-stream=1',
        }),
        Stream.value(utf8.encode(
            'data: {"ready":"injected"}\n\nevent: crucible.complete\ndata: {}\n\n')),
        () => closed++);
  }
}

Future<void> main(List<String> args) async {
  await fails<ArgumentError>(() async {
    ClientConfig(maxStreamEventBytes: 255);
  }, (_) {});
  final vectors = jsonDecode(File(args[1]).readAsStringSync())['cases'] as List;
  Future<int> control(String path) async {
    final client = HttpClient();
    try {
      final response =
          await (await client.getUrl(Uri.parse(args[0] + path))).close();
      await response.drain<void>();
      return response.statusCode;
    } finally {
      client.close(force: true);
    }
  }

  Future<void> waitForControl(String path, String failure) async {
    final watch = Stopwatch()..start();
    while (watch.elapsed < const Duration(seconds: 2)) {
      if (await control(path) == 200) return;
      await Future<void>.delayed(const Duration(milliseconds: 20));
    }
    throw StateError(failure);
  }

  Future<void> waitForDisconnect(String scenario) => waitForControl(
      '/__closed/$scenario',
      '$scenario did not release the socket before client close');

  var closeAttempt = 0;
  StreamsClient client(String scenario,
          {required Duration timeout, required int limit}) =>
      StreamsClient(ClientConfig(
        endpoint: args[0],
        token: () => 'streaming-test',
        timeout: timeout,
        maxStreamEventBytes: limit,
        baseDelay: Duration.zero,
        maxDelay: Duration.zero,
        middleware: [
          (request) => request.copyWith(headers: {
                ...request.headers,
                'X-Scenario': scenario == 'sdk-close'
                    ? 'sdk-close-${++closeAttempt}'
                    : scenario,
              })
        ],
      ));
  Future<void> test(String scenario, Future<void> Function(StreamsClient) body,
      {Duration timeout = const Duration(seconds: 4), int limit = 256}) async {
    final sdk = client(scenario, timeout: timeout, limit: limit);
    try {
      await body(sdk);
    } finally {
      sdk.close();
    }
  }

  for (final vector in vectors) {
    final name = vector['name'] as String;
    await test(name, (sdk) async {
      final stream = await sdk.watch();
      try {
        check(stream.metadata.status == 200, '$name metadata');
        final items = <Progress>[];
        Future<void> consume() async {
          await for (final event in stream) {
            items.add(event);
          }
        }

        if (vector['valid'] == true) {
          await consume();
        } else {
          await fails<StreamProtocolError>(consume, (_) {});
        }
        check(items.length == vector['items'], '$name item count');
        if (name == 'unknown-union')
          check(items.single is ProgressUnknownVariant, name);
        if (name == 'multiline-cr')
          check((items.single as ProgressReady).value == 'café', name);
      } finally {
        stream.close();
      }
    }, limit: vector['limit'] as int? ?? 256);
  }

  await test('multi', (sdk) async {
    final stream = await sdk.publish(const PublishInput(
        topic: 'news', accept: 'text/event-stream; crucible-stream=1'));
    final items = await stream.toList();
    check(
        items.length == 2 &&
            (items[0] as ProgressReady).value == 'first' &&
            (items[1] as ProgressUpdate).value?.text == 'done',
        'typed POST');
  });
  await test(
      'unsafe-opening',
      (sdk) => fails<WorkFailed>(() async {
            await sdk.publish(const PublishInput(topic: 'news'));
          }, (error) {
            check(
                error.metadata.status == 503 &&
                    error.message == 'cannot publish',
                'non-idempotent POST failure');
          }));
  for (final encoding in ['gzip', 'deflate']) {
    await test(
        encoding,
        (sdk) => fails<ValidationError>(() async {
              await sdk.watch();
            }, (error) {
              check(
                  error.message == 'bad input' &&
                      error.metadata.status == 400 &&
                      error.metadata.name == 'ValidationError',
                  encoding);
            }));
  }
  await test('late', (sdk) async {
    final stream = await sdk.watch();
    var count = 0;
    await fails<HeaderFailure>(() async {
      await for (final _ in stream) {
        count++;
      }
    }, (error) {
      check(
          count == 1 &&
              error.message == 'late' &&
              error.reason == FailureReason.broken &&
              error.metadata.docUrl ==
                  'https://docs.example.test/errors/HeaderFailure',
          'typed terminal error');
    });
  });
  for (final scenario in [
    'unsupported-profile',
    'large-frame',
    'large-error',
    'corrupt-gzip',
    'malformed-late',
    'body-io',
  ]) {
    await test(
        scenario,
        (sdk) => fails<StreamProtocolError>(() async {
              final stream = await sdk.watch();
              await stream.drain<void>();
            }, (_) {}));
  }
  for (final scenario in ['retry', 'opening-io', 'trailing-profile']) {
    await test(scenario, (sdk) async {
      check((await (await sdk.watch()).toList()).isEmpty, scenario);
    });
  }
  await test('sdk-close', (sdk) async {
    final first = await sdk.watch();
    final second = await sdk.watch();
    sdk.close();
    await waitForDisconnect('sdk-close-1');
    await waitForDisconnect('sdk-close-2');
    for (final stream in [first, second]) {
      await fails<CancelledException>(() async {
        await stream.drain<void>();
      }, (_) {});
    }
  }, timeout: const Duration(seconds: 12));
  await test('close-unread', (sdk) async {
    (await sdk.watch()).close();
    await waitForDisconnect('close-unread');
  });
  await test('close-item', (sdk) async {
    final stream = await sdk.watch();
    await for (final item in stream) {
      check(item is ProgressReady && item.value == 'first',
          'first item before EOF');
      break; // Cancels the subscription and releases the body.
    }
    await waitForDisconnect('close-item');
  });
  await test('cancel', (sdk) async {
    final token = CancellationToken();
    final stream = await sdk.watch(cancellation: token);
    final timer = Timer(const Duration(milliseconds: 100), token.cancel);
    try {
      await fails<CancelledException>(() async {
        await stream.drain<void>();
      }, (_) {});
    } finally {
      timer.cancel();
    }
  });
  await test('deadline', (sdk) async {
    final stream = await sdk.watch();
    await Future<void>.delayed(const Duration(milliseconds: 600));
    await fails<TimeoutException>(() async {
      await stream.drain<void>();
    }, (_) {});
  }, timeout: const Duration(milliseconds: 500));
  await test('paused-timeout', (sdk) async {
    final stream = await sdk.watch();
    final items = <Progress>[];
    final done = Completer<void>();
    final subscription =
        stream.listen(items.add, onError: done.completeError, onDone: () {
      if (!done.isCompleted) done.complete();
    });
    // The producer starts a read before we pause it. The server sends the
    // item once the subscription is paused, then holds the connection open.
    await Future<void>.delayed(Duration.zero);
    subscription.pause();
    check(
        await control('/__emit/paused-timeout') == 200, 'release paused item');
    await waitForDisconnect('paused-timeout');
    final failure = fails<TimeoutException>(() => done.future, (_) {});
    subscription.resume();
    await failure;
    check(items.isEmpty, 'deadline took precedence over the withheld item');
  }, timeout: const Duration(seconds: 1));
  await test('paused-live', (sdk) async {
    final stream = await sdk.watch();
    final items = <Progress>[];
    final done = Completer<void>();
    final subscription = stream.listen(items.add,
        onError: done.completeError, onDone: done.complete);
    await Future<void>.delayed(Duration.zero);
    subscription.pause();
    check(await control('/__emit/paused-live') == 200, 'release paused item');
    await waitForControl(
        '/__sent/paused-live', 'fixture did not send paused item');
    subscription.resume();
    await done.future;
    check(items.length == 1 && (items.single as ProgressReady).value == 'first',
        'resume delivered the withheld item once');
  });
  await fails<StateError>(() async {
    final sdk = StreamsClient(
        ClientConfig(endpoint: args[0], transport: PlainTransport()));
    try {
      await sdk.watch();
    } finally {
      sdk.close();
    }
  }, (error) {
    check(error.message.contains('does not support response streaming'),
        'plain transport rejection message');
  });
  final injected = CannedStreamTransport();
  final injectedClient = StreamsClient(
      ClientConfig(endpoint: args[0], token: () => 't', transport: injected));
  try {
    final stream = await injectedClient.watch();
    final items = await stream.toList();
    check(injected.requests.length == 1, 'injected transport opened the stream');
    check(items.length == 1 && (items.single as ProgressReady).value == 'injected',
        'injected transport items decode');
  } finally {
    injectedClient.close();
  }
  print(
      'Dart stream profile, modeled errors, socket release and deadline passed');
}
