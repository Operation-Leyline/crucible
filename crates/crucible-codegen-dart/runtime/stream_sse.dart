import 'dart:convert';
import 'dart:typed_data';

/// The response did not follow the Crucible JSON-over-SSE profile.
final class StreamProtocolError implements Exception {
  final String message;
  const StreamProtocolError(this.message);
  @override
  String toString() => 'StreamProtocolError: $message';
}

void validateStreamProfile(String? type, String? encoding) {
  final parts = (type ?? '').split(';');
  if (parts.first.trim().toLowerCase() != 'text/event-stream' ||
      (encoding != null && encoding.trim().toLowerCase() != 'identity')) {
    throw const StreamProtocolError(
        'Unsupported response media type or encoding');
  }
  final parameters = <String, String>{};
  for (final part in parts.skip(1)) {
    if (part.trim().isEmpty) continue;
    final match = RegExp(r'^\s*([\w-]+)\s*=\s*(?:"([^"]*)"|([^\s"]+))\s*$')
        .firstMatch(part);
    if (match == null || parameters.containsKey(match[1]!.toLowerCase())) {
      throw const StreamProtocolError('Invalid response media type parameters');
    }
    parameters[match[1]!.toLowerCase()] = match[2] ?? match[3]!;
  }
  if (parameters['crucible-stream'] != '1' ||
      (parameters['charset'] ?? 'utf-8').toLowerCase() != 'utf-8') {
    throw const StreamProtocolError('Unsupported response stream profile');
  }
}

/// Incremental physical frame parser. It retains at most one bounded frame.
final class StreamFrames {
  final int limit;
  final _line = BytesBuilder();
  var _data = <String>[];
  var _event = '';
  var _size = 0;
  var _crSize = 0;
  var _cr = false;
  var _first = true;
  bool terminal = false;

  StreamFrames(this.limit);

  (String, String)? push(int byte) {
    if (_cr) {
      _cr = false;
      if (byte == 10) {
        if (_crSize + 1 > limit) _overflow();
        if (_size != 0) _size++;
        return null;
      }
    }
    if (terminal) throw const StreamProtocolError('Bytes after terminal event');
    if (++_size > limit) _overflow();
    if (byte != 10 && byte != 13) {
      _line.addByte(byte);
      return null;
    }
    _cr = byte == 13;
    _crSize = _size;
    final raw = _line.takeBytes();
    late final String line;
    try {
      // Dart's UTF-8 decoder strips a BOM at the start of each conversion.
      // Prefix a byte so a BOM on a later SSE line is preserved.
      final decoded = utf8.decode([32, ...raw]).substring(1);
      line = _first && decoded.startsWith('\ufeff')
          ? decoded.substring(1)
          : decoded;
    } on FormatException {
      throw const StreamProtocolError('Invalid UTF-8');
    }
    _first = false;
    if (line.isEmpty) {
      final event = _event;
      final data = _data;
      _event = '';
      _data = [];
      _size = 0;
      if (data.isNotEmpty) return (event, data.join('\n'));
      if (event.isNotEmpty && event != 'message') {
        throw const StreamProtocolError('Control event has no data');
      }
      return null;
    }
    if (line.startsWith(':')) return null;
    final colon = line.indexOf(':');
    final field = colon < 0 ? line : line.substring(0, colon);
    var value = colon < 0 ? '' : line.substring(colon + 1);
    if (value.startsWith(' ')) value = value.substring(1);
    if (field == 'event') _event = value;
    if (field == 'data') _data.add(value);
    return null;
  }

  void finish() {
    if (_size != 0) throw const StreamProtocolError('Incomplete SSE frame');
    if (!terminal)
      throw const StreamProtocolError('EOF without terminal event');
  }

  Never _overflow() =>
      throw const StreamProtocolError('SSE frame exceeds byte limit');
}
