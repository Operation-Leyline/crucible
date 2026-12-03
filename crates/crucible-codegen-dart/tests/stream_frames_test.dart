import 'dart:convert';

import 'package:streams_client/src/runtime/stream_sse.dart';

void main() {
  final frames = StreamFrames(256);
  // The bare CR finishes a frame at 256 bytes. Its delayed LF still counts.
  final data = utf8.encode(': ${'x' * 251}\r\n\r');
  if (data.length != 256) throw StateError('Wrong test frame size');
  for (final byte in data) {
    if (frames.push(byte) != null) throw StateError('Comment emitted an item');
  }
  try {
    frames.push(10);
  } on StreamProtocolError {
    return;
  }
  throw StateError('The LF exceeded the physical frame limit');
}
