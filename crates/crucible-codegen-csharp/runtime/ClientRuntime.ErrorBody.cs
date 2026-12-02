using System.Buffers.Binary;
using System.IO.Compression;

internal sealed partial class ClientRuntime
{
    // Preserve the size of decoded data for telemetry, limit + 1 for either
    // size limit, or the wire byte count when the encoding is malformed.
    private async Task<(byte[]? Body, long Read)> ReadErrorBodyAsync(HttpContent content, bool streaming, CancellationToken ct)
    {
        var encodings = content.Headers.ContentEncoding;
        bool gzip = encodings.Count == 1 && string.Equals(encodings.First(), "gzip", StringComparison.OrdinalIgnoreCase);
        if (!streaming && !gzip)
        {
            var body = await content.ReadAsByteArrayAsync(ct).ConfigureAwait(false);
            return (body, body.Length);
        }

        int limit = config.MaxStreamEventBytes;
        using var wire = await content.ReadAsStreamAsync(ct).ConfigureAwait(false);
        using var bytes = new MemoryStream();
        var buffer = new byte[(int)Math.Min(4096L, (long)limit + 1)];
        while (true)
        {
            var count = await wire.ReadAsync(buffer.AsMemory(0, (int)Math.Min(buffer.Length, limit - bytes.Length + 1)), ct).ConfigureAwait(false);
            if (count == 0) break;
            if (bytes.Length + count > limit)
                // Unencoded stream errors can still decode modeled response headers.
                return (gzip ? null : [], (long)limit + 1);
            bytes.Write(buffer, 0, count);
        }
        ct.ThrowIfCancellationRequested();
        var data = bytes.ToArray();
        if (!gzip) return (data, data.Length);
        try { return InflateErrorBody(data, buffer, limit, ct); }
        catch (InvalidDataException) { return (null, data.Length); }
    }

    private static (byte[]? Body, long Read) InflateErrorBody(byte[] data, byte[] buffer, int limit, CancellationToken ct)
    {
        using var input = new GzipMemberInput(data);
        using var output = new MemoryStream();
        do
        {
            ct.ThrowIfCancellationRequested();
            input.Position = ReadGzipHeader(data, (int)input.Position);
            var start = (int)output.Length;
            using (var deflate = new DeflateStream(input, CompressionMode.Decompress, leaveOpen: true))
            {
                while (true)
                {
                    ct.ThrowIfCancellationRequested();
                    var count = deflate.Read(buffer, 0, (int)Math.Min(buffer.Length, limit - output.Length + 1));
                    if (count == 0) break;
                    if (output.Length + count > limit) return (null, (long)limit + 1);
                    output.Write(buffer, 0, count);
                }
            }

            var trailer = data.AsSpan((int)input.Position);
            var member = output.GetBuffer().AsSpan(start, (int)output.Length - start);
            if (trailer.Length < 8 || BinaryPrimitives.ReadUInt32LittleEndian(trailer) != GzipCrc32(member)
                || BinaryPrimitives.ReadUInt32LittleEndian(trailer[4..]) != (uint)member.Length)
                throw new InvalidDataException("Invalid gzip trailer");
            input.Position += 8;
        } while (input.Position < data.Length && data[(int)input.Position] != 0);

        if (data.AsSpan((int)input.Position).ContainsAnyExcept((byte)0))
            throw new InvalidDataException("Invalid gzip padding");
        return (output.ToArray(), output.Length);
    }

    private static int ReadGzipHeader(byte[] data, int offset)
    {
        var header = data.AsSpan(offset);
        if (header.Length < 10 || header[0] != 0x1f || header[1] != 0x8b || header[2] != 8 || (header[3] & 0xe0) != 0)
            throw new InvalidDataException("Invalid gzip header");
        var flags = header[3];
        var length = 10;
        if ((flags & 4) != 0)
        {
            if (header.Length - length < 2) throw new InvalidDataException("Truncated gzip extra field");
            length += 2 + BinaryPrimitives.ReadUInt16LittleEndian(header[length..]);
            if (length > header.Length) throw new InvalidDataException("Truncated gzip extra field");
        }
        if ((flags & 8) != 0) length += GzipCStringLength(header[length..]);
        if ((flags & 16) != 0) length += GzipCStringLength(header[length..]);
        if ((flags & 2) != 0)
        {
            if (header.Length - length < 2 || BinaryPrimitives.ReadUInt16LittleEndian(header[length..]) != (ushort)GzipCrc32(header[..length]))
                throw new InvalidDataException("Invalid gzip header checksum");
            length += 2;
        }
        return offset + length;
    }

    private static int GzipCStringLength(ReadOnlySpan<byte> bytes)
    {
        var end = bytes.IndexOf((byte)0);
        return end < 0 ? throw new InvalidDataException("Truncated gzip header field") : end + 1;
    }

    private static uint GzipCrc32(ReadOnlySpan<byte> bytes)
    {
        uint crc = uint.MaxValue;
        foreach (var value in bytes)
        {
            crc ^= value;
            for (int bit = 0; bit < 8; bit++)
                crc = (crc >> 1) ^ ((crc & 1) == 0 ? 0u : 0xedb88320u);
        }
        return ~crc;
    }

    // DeflateStream can otherwise read ahead into the trailer and can accept
    // EOF before the final DEFLATE block. Feed one byte at a time so we retain
    // the member boundary and distinguish incomplete input from end-of-member.
    private sealed class GzipMemberInput(byte[] data) : MemoryStream(data, writable: false)
    {
        public override int Read(byte[] buffer, int offset, int count) => Read(buffer.AsSpan(offset, count));
        public override int Read(Span<byte> buffer)
        {
            if (buffer.IsEmpty) return 0;
            var value = ReadByte();
            if (value < 0) throw new InvalidDataException("Truncated gzip member");
            buffer[0] = (byte)value;
            return 1;
        }
    }
}
