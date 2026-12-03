import 'package:http/http.dart' as http;

const rawEncoding = false;

http.Client streamingClient() => http.Client();

// Fetch exposes decoded bytes.
Stream<List<int>> decodeOpening(Stream<List<int>> source, String? encoding) =>
    source;
