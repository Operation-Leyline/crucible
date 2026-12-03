import 'dart:io';
import 'dart:math' as math;
import 'package:http/http.dart' as http;
import 'package:http/io_client.dart';

const rawEncoding = true;

http.Client streamingClient() => IOClient(HttpClient()..autoUncompress = false);

Stream<List<int>> decodeOpening(Stream<List<int>> source, String? encoding) =>
    switch (encoding) {
      null || '' || 'identity' => source,
      'gzip' => gzip.decoder.bind(_compressedChunks(source)),
      'deflate' => zlib.decoder.bind(_compressedChunks(source)),
      _ => throw const FormatException('Unsupported opening error encoding'),
    };

// Feed the inflater in small increments so the output bound can stop a high
// expansion ratio before the inflater allocates the entire expansion.
Stream<List<int>> _compressedChunks(Stream<List<int>> source) async* {
  const size = 256;
  await for (final chunk in source) {
    for (var offset = 0; offset < chunk.length; offset += size) {
      yield chunk.sublist(offset, math.min(offset + size, chunk.length));
    }
  }
}
