// The common Ktor compression encoders are passthroughs on some targets. Decode
// buffered error responses here so the same wire and expanded limits apply on every target.
internal object StreamCompression {
    fun decode(bytes: ByteArray, encoding: String, limit: Int): ByteArray? = try {
        when (encoding) {
            "identity" -> bytes
            "gzip" -> inflate(bytes, limit, true)
            "deflate" -> inflate(bytes, limit, false)
            else -> null
        }
    } catch (_: InvalidCompression) { null }

    private class InvalidCompression : RuntimeException()
    private fun valid(condition: Boolean) { if (!condition) throw InvalidCompression() }

    private class Input(val bytes: ByteArray) {
        var offset = 0
        private var bits = 0
        private var available = 0
        fun byte(): Int {
            valid(offset < bytes.size)
            return bytes[offset++].toInt() and 255
        }
        fun little(count: Int): Int {
            var value = 0
            repeat(count) { value = value or (byte() shl (8 * it)) }
            return value
        }
        fun bits(count: Int): Int {
            while (available < count) {
                bits = bits or (byte() shl available)
                available += 8
            }
            val value = bits and ((1 shl count) - 1)
            bits = bits ushr count
            available -= count
            return value
        }
        fun align() { bits = 0; available = 0 }
    }

    private class Output(private val limit: Int) {
        var bytes = ByteArray(minOf(limit, 4096))
            private set
        var size = 0
            private set
        fun write(value: Int) {
            valid(size < limit)
            if (size == bytes.size) bytes = bytes.copyOf(minOf(limit.toLong(), 2L * size).toInt())
            bytes[size++] = value.toByte()
        }
        fun copy(distance: Int, length: Int, start: Int) {
            valid(distance in 1..(size - start) && length <= limit - size)
            repeat(length) { write(bytes[size - distance].toInt()) }
        }
    }

    private class Huffman(lengths: IntArray, single: Boolean = false, empty: Boolean = false) {
        private val counts = IntArray(16)
        private val symbols = IntArray(lengths.size)

        init {
            for (length in lengths) {
                valid(length in 0..15)
                if (length != 0) counts[length]++
            }
            val offsets = IntArray(counts.size)
            var space = 1
            for (length in 1..15) {
                space = 2 * space - counts[length]
                valid(space >= 0)
                offsets[length] = offsets[length - 1] + counts[length - 1]
            }
            valid(space == 0 || single && counts.sum() == 1 && counts[1] == 1 ||
                empty && counts.sum() == 0)
            // RFC 1951 orders symbols by code length, then by symbol value.
            for ((symbol, length) in lengths.withIndex()) {
                if (length != 0) symbols[offsets[length]++] = symbol
            }
        }

        fun read(input: Input): Int {
            var code = 0
            var first = 0
            var offset = 0
            for (length in 1..15) {
                code = (code shl 1) or input.bits(1)
                val count = counts[length]
                if (code - first in 0 until count) return symbols[offset + code - first]
                offset += count
                first = (first + count) shl 1
            }
            throw InvalidCompression()
        }
    }

    private val fixedLiterals = Huffman(IntArray(288) { symbol ->
        when (symbol) { in 0..143 -> 8; in 144..255 -> 9; in 256..279 -> 7; else -> 8 }
    })
    private val fixedDistances = Huffman(IntArray(32) { 5 })
    private val alphabet = intArrayOf(16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15)
    private val lengths = intArrayOf(3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31,
        35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258)

    private fun dynamic(input: Input): Pair<Huffman, Huffman> {
        val literals = input.bits(5) + 257
        val distances = input.bits(5) + 1
        val codeLengths = input.bits(4) + 4
        valid(literals <= 286)
        val codes = IntArray(19)
        for (index in 0 until codeLengths) codes[alphabet[index]] = input.bits(3)
        val table = Huffman(codes)
        val all = IntArray(literals + distances)
        var index = 0
        while (index < all.size) {
            when (val symbol = table.read(input)) {
                in 0..15 -> all[index++] = symbol
                16, 17, 18 -> {
                    val count = when (symbol) {
                        16 -> input.bits(2) + 3
                        17 -> input.bits(3) + 3
                        else -> input.bits(7) + 11
                    }
                    valid(count <= all.size - index && (symbol != 16 || index > 0))
                    val previous = if (symbol == 16) all[index - 1] else 0
                    repeat(count) { all[index++] = previous }
                }
                else -> throw InvalidCompression()
            }
        }
        valid(all[256] != 0)
        return Huffman(all.copyOf(literals), single = true) to
            Huffman(all.copyOfRange(literals, all.size), single = true, empty = true)
    }

    private fun blocks(input: Input, output: Output, start: Int) {
        do {
            val last = input.bits(1) == 1
            when (input.bits(2)) {
                0 -> {
                    input.align()
                    val length = input.little(2)
                    valid(input.little(2) == (length xor 65535))
                    repeat(length) { output.write(input.byte()) }
                }
                1 -> block(input, output, start, fixedLiterals, fixedDistances)
                2 -> {
                    val (literals, distances) = dynamic(input)
                    block(input, output, start, literals, distances)
                }
                else -> throw InvalidCompression()
            }
        } while (!last)
        input.align()
    }

    private fun block(input: Input, output: Output, start: Int, literals: Huffman, distances: Huffman) {
        while (true) {
            when (val symbol = literals.read(input)) {
                in 0..255 -> output.write(symbol)
                256 -> return
                in 257..285 -> {
                    val code = symbol - 257
                    val length = lengths[code] + input.bits(if (code in 8..27) code / 4 - 1 else 0)
                    val distanceCode = distances.read(input)
                    valid(distanceCode < 30)
                    val extra = maxOf(0, distanceCode / 2 - 1)
                    val base = if (distanceCode < 4) distanceCode else ((2 + distanceCode % 2) shl extra)
                    output.copy(base + 1 + input.bits(extra), length, start)
                }
                else -> throw InvalidCompression()
            }
        }
    }

    private val crcTable = IntArray(256) { value ->
        var crc = value
        repeat(8) { crc = (crc ushr 1) xor (if (crc and 1 != 0) 0xedb88320.toInt() else 0) }
        crc
    }
    private fun crc(bytes: ByteArray, start: Int, end: Int): Int {
        var crc = -1
        for (index in start until end) crc = (crc ushr 8) xor crcTable[(crc xor bytes[index].toInt()) and 255]
        return crc.inv()
    }

    private fun gzipHeader(input: Input) {
        val start = input.offset
        valid(input.little(2) == 0x8b1f && input.byte() == 8)
        val flags = input.byte()
        valid(flags and 0xe0 == 0)
        repeat(6) { input.byte() }
        if (flags and 4 != 0) repeat(input.little(2)) { input.byte() }
        if (flags and 8 != 0) while (input.byte() != 0) {}
        if (flags and 16 != 0) while (input.byte() != 0) {}
        if (flags and 2 != 0) {
            val checksum = crc(input.bytes, start, input.offset) and 65535
            valid(input.little(2) == checksum)
        }
    }

    private fun inflate(bytes: ByteArray, limit: Int, gzip: Boolean): ByteArray {
        val input = Input(bytes)
        val output = Output(limit)
        if (gzip) {
            do {
                gzipHeader(input)
                val start = output.size
                blocks(input, output, start)
                valid(input.little(4) == crc(output.bytes, start, output.size))
                valid(input.little(4) == output.size - start)
            } while (input.offset < bytes.size && bytes[input.offset] != 0.toByte())
            while (input.offset < bytes.size) valid(input.byte() == 0)
        } else {
            val method = input.byte()
            val flags = input.byte()
            valid(method and 15 == 8 && method shr 4 <= 7 && flags and 32 == 0 && (method * 256 + flags) % 31 == 0)
            blocks(input, output, 0)
            var a = 1
            var b = 0
            for (index in 0 until output.size) {
                a = (a + (output.bytes[index].toInt() and 255)) % 65521
                b = (b + a) % 65521
            }
            val checksum = input.little(4).reverseBytes()
            valid(checksum == ((b shl 16) or a) && input.offset == bytes.size)
        }
        return output.bytes.copyOf(output.size)
    }

    private fun Int.reverseBytes(): Int = (this ushr 24) or ((this ushr 8) and 0xff00) or
        ((this shl 8) and 0xff0000) or (this shl 24)
}
