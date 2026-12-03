import java.io.ByteArrayOutputStream;
import java.util.zip.CRC32;
import java.util.zip.DataFormatException;
import java.util.zip.Inflater;

/** Verifies compressed members and stops after at most one byte past the expanded limit. */
final class StreamCompression {
  private StreamCompression() {}

  static byte[] decode(byte[] wire, String encoding, int limit) {
    if (encoding.equals("identity")) return wire;
    if (!encoding.equals("gzip") && !encoding.equals("deflate")) return null;
    var body = new ByteArrayOutputStream();
    var buffer = new byte[Math.min(limit, 4096)];
    boolean gzip = encoding.equals("gzip");
    var inflater = new Inflater(gzip);
    try {
      int offset = 0;
      do {
        if (gzip) offset = headerEnd(wire, offset);
        var crc = new CRC32();
        int start = body.size();
        inflater.setInput(wire, offset, wire.length - offset);
        while (!inflater.finished()) {
          int count = inflater.inflate(buffer, 0, (int) Math.min(buffer.length, 1L + limit - body.size()));
          if (count > limit - body.size() || count == 0 && !inflater.finished()) return null;
          body.write(buffer, 0, count);
          if (gzip) crc.update(buffer, 0, count);
        }
        offset = wire.length - inflater.getRemaining();
        if (!gzip) return offset == wire.length ? body.toByteArray() : null;
        if (wire.length - offset < 8 || little(wire, offset, 4) != crc.getValue()
            || little(wire, offset + 4, 4) != body.size() - start) return null;
        offset += 8;
        inflater.reset();
      } while (offset < wire.length && wire[offset] != 0);
      while (offset < wire.length) if (wire[offset++] != 0) return null;
      return body.toByteArray();
    } catch (DataFormatException | IndexOutOfBoundsException invalid) {
      return null;
    } finally {
      inflater.end();
    }
  }

  private static int headerEnd(byte[] wire, int start) throws DataFormatException {
    if (wire.length - start < 10 || little(wire, start, 2) != 0x8b1f || wire[start + 2] != 8)
      throw new DataFormatException();
    int flags = wire[start + 3] & 255;
    if ((flags & 0xe0) != 0) throw new DataFormatException();
    int offset = start + 10;
    if ((flags & 4) != 0) {
      int extra = (int) little(wire, offset, 2);
      if (wire.length - offset - 2 < extra) throw new DataFormatException();
      offset += 2 + extra;
    }
    if ((flags & 8) != 0) while (wire[offset++] != 0) {}
    if ((flags & 16) != 0) while (wire[offset++] != 0) {}
    if ((flags & 2) != 0) {
      var crc = new CRC32();
      crc.update(wire, start, offset - start);
      if (little(wire, offset, 2) != (crc.getValue() & 65535)) throw new DataFormatException();
      offset += 2;
    }
    return offset;
  }

  private static long little(byte[] wire, int offset, int count) {
    long value = 0;
    for (int i = 0; i < count; i++) value |= (wire[offset + i] & 255L) << (8 * i);
    return value;
  }
}
