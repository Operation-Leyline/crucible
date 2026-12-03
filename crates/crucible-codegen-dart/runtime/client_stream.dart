part of 'client_runtime.dart';

extension StreamingRuntime on ClientRuntime {
  Future<ResponseStream<T>> open<T>(String name, WireModel input,
      {CancellationToken? cancellation}) async {
    if (_closed) throw StateError('Client is closed');
    final scope = CallScope(config.timeout, cancellation);
    _streamScopes.add(scope);
    void release() => _streamScopes.remove(scope);
    try {
      scope.check();
      final op = _operation(name);
      final prepared = _prepare(name, op, _input(op, input));
      final limit = config.maxStreamEventBytes;
      final transport = _transport;
      if (!_owned && transport is! StreamingHttpTransport) {
        throw StateError(
            'The configured transport does not support response streaming');
      }
      return await scope.run(() async {
        final safe = op['safe'] == true;
        for (var attempt = 1; attempt <= config.maxAttempts; attempt++) {
          var request = await _request(op, prepared, scope);
          scope.check();
          request = request.copyWith(headers: {
            ...request.headers,
            'accept': request.headers['accept'] ?? 'text/event-stream',
            'accept-encoding': 'identity',
          });
          late final StreamingHttpResponse response;
          try {
            response = transport is StreamingHttpTransport
                ? await transport.openStream(request, scope.token)
                : await openNativeStream(request, scope.token);
          } catch (error) {
            scope.check();
            if (error is CancelledException || error is TimeoutException)
              rethrow;
            if (!safe || attempt == config.maxAttempts)
              throw NetworkException(error);
            await scope.sleep(retryDelay(attempt, null));
            continue;
          }
          var transferred = false;
          final unlink = scope.token.listen(response.close);
          try {
            scope.check();
            final metadata = response.metadata;
            if (metadata.status >= 200 && metadata.status < 300) {
              validateStreamProfile(metadata.headers['content-type'],
                  metadata.headers['content-encoding']);
              final target = wireString(op['output']);
              final stream = ResponseStream<T>(response, scope, limit, (value) {
                final document = codec.document(target, value, encode: false);
                return codec.decode(document, codec.context(target)) as T;
              }, (fields) => _streamError(op, metadata, fields), release);
              transferred = true;
              return stream;
            }
            final HttpResponse openingError;
            try {
              openingError = await response.openingError(limit, scope);
            } on NetworkException {
              response.close();
              scope.check();
              if (!safe || attempt == config.maxAttempts) rethrow;
              await scope
                  .sleep(retryDelay(attempt, metadata.headers['retry-after']));
              continue;
            }
            final error = _failure(op, openingError);
            response.close();
            scope.check();
            final retry = error.metadata.throttling ||
                safe &&
                    (error.metadata.retryable ||
                        [500, 502, 503, 504].contains(metadata.status));
            if (!retry || attempt == config.maxAttempts) throw error;
            await scope
                .sleep(retryDelay(attempt, metadata.headers['retry-after']));
          } finally {
            unlink();
            if (!transferred) response.close();
          }
        }
        throw StateError('No request attempt');
      });
    } catch (_) {
      scope.token.cancel();
      scope.close();
      release();
      rethrow;
    }
  }

  ServiceError _streamError(Map<String, Object?> op, HttpResponse response,
      Map<String, Object?> envelope) {
    final name = wireString(envelope['type']);
    final status = envelope['status'];
    if (name.isEmpty ||
        status is! JsonNumber ||
        !RegExp(r'^[45][0-9]{2}$').hasMatch(status.toString())) {
      throw const StreamProtocolError(
          'Invalid terminal error identity or status');
    }
    final code = int.parse(status.toString());
    final fields = wireObject(envelope['error']);
    final target = wireArray(op['errors']).cast<String>().where((id) {
      final shape = codec.shape(id);
      return (wireObject(shape['error'])['wireCode'] ?? shape['name']) == name;
    }).firstOrNull;
    final traits =
        target == null ? null : wireObject(codec.shape(target)['error']);
    final metadata = ErrorMetadata(
        name: name,
        status: code,
        headers: response.headers,
        message: fields['message'] is String
            ? fields['message'] as String
            : 'HTTP $code',
        requestId: response.headers['x-request-id'],
        retryable: traits?['retryable'] == true,
        throttling: traits?['throttling'] == true);
    if (target == null) return UnknownServiceError(metadata);
    final document = codec.document(target, fields, encode: false);
    return errors(target, document, codec.context(target), metadata);
  }
}
