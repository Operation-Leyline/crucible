import 'dart:io';
import 'package:http/http.dart' as http;
import 'package:http/io_client.dart';

const rawEncoding = true;

http.Client streamingClient() => IOClient(HttpClient()..autoUncompress = false);

Stream<List<int>> decodeOpening(Stream<List<int>> source, String? encoding) =>
    switch (encoding) {
      null || '' || 'identity' => source,
      'gzip' => gzip.decoder.bind(source),
      'deflate' => zlib.decoder.bind(source),
      _ => throw const FormatException('Unsupported opening error encoding'),
    };
