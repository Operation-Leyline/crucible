import 'dart:async';
import 'dart:typed_data';
import 'package:http/http.dart' as http;
import 'cancellation.dart';
import 'errors.dart';
import 'stream_platform_web.dart' if (dart.library.io) 'stream_platform_io.dart'
    as platform;
import 'stream_sse.dart';
import 'transport.dart';

/// An HTTP transport that can hand ownership of a response body to a stream.
abstract interface class StreamingHttpTransport implements HttpTransport {
  Future<StreamingHttpResponse> openStream(
      HttpRequest request, CancellationToken cancellation);
}

/// Response headers and a single-consumer body. [close] releases the body,
/// including if it was never listened to. It must be safe to call repeatedly.
final class StreamingHttpResponse {
  final HttpResponse metadata;
  final Stream<List<int>> body;
  final void Function() close;
  final bool rawEncoding;
  StreamingHttpResponse(this.metadata, this.body, this.close,
      {this.rawEncoding = true});

  Future<HttpResponse> openingError(int limit, CallScope scope) async {
    final encoding = metadata.headers['content-encoding']?.trim().toLowerCase();
    final source = _bounded(body, limit, scope);
    final bytes = BytesBuilder(copy: false);
    try {
      final decoded =
          rawEncoding ? platform.decodeOpening(source, encoding) : source;
      await for (final chunk in _bounded(decoded, limit, scope)) {
        bytes.add(chunk);
      }
    } on FormatException {
      scope.check();
      throw const StreamProtocolError('Invalid compressed opening error');
    } on StreamProtocolError {
      scope.check();
      rethrow;
    } catch (error) {
      scope.check();
      if (error is CancelledException || error is TimeoutException) rethrow;
      throw NetworkException(error);
    }
    return HttpResponse(
        status: metadata.status,
        headers: metadata.headers,
        body: bytes.takeBytes());
  }

  static Stream<List<int>> _bounded(
      Stream<List<int>> source, int limit, CallScope scope) async* {
    var size = 0;
    await for (final chunk in source) {
      scope.check();
      size += chunk.length;
      if (size > limit)
        throw const StreamProtocolError('Opening error exceeds byte limit');
      yield chunk;
    }
  }
}

Future<StreamingHttpResponse> openNativeStream(
    HttpRequest request, CancellationToken cancellation) async {
  cancellation.throwIfCancelled();
  final client = platform.streamingClient();
  final aborted = Completer<void>();
  var closed = false;
  void Function() unlink = () {};
  void close() {
    if (closed) return;
    closed = true;
    unlink();
    aborted.complete();
    client.close();
  }

  unlink = cancellation.listen(close);
  try {
    final native = http.AbortableRequest(request.method, request.url,
        abortTrigger: aborted.future)
      ..followRedirects = false;
    if (request.body != null) native.bodyBytes = request.body!;
    native.headers.addAll(request.headers);
    native.headers.remove('host');
    if (!platform.rawEncoding) native.headers.remove('accept-encoding');
    native.headers['cache-control'] = 'no-cache, no-store';
    final response = await client.send(native);
    cancellation.throwIfCancelled();
    return StreamingHttpResponse(
        HttpResponse(status: response.statusCode, headers: response.headers),
        response.stream,
        close,
        rawEncoding: platform.rawEncoding);
  } catch (_) {
    close();
    cancellation.throwIfCancelled();
    rethrow;
  }
}
