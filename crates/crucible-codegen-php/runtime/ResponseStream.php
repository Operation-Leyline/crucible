<?php
declare(strict_types=1);
namespace CrucibleGenerated\Runtime;

/**
 * A single-use stream of generated model values.
 * @template T
 * @implements \IteratorAggregate<int, T>
 */
final class ResponseStream implements \IteratorAggregate
{
    public readonly HttpResponse $metadata;
    private bool $started = false;
    private bool $closed = false;
    private bool $terminal = false;

    /** @param \Closure(mixed): T $item */
    public function __construct(
        private readonly StreamingResponseBody $body,
        private readonly CallScope $scope,
        private readonly int $limit,
        private readonly \Closure $item,
        private readonly \Closure $failure,
    ) {
        $this->metadata = $body->metadata();
        self::validateProfile($this->metadata->headers);
    }

    public function close(): void
    {
        if ($this->closed) return;
        $this->closed = true;
        $this->body->close();
    }

    public function __destruct() { $this->close(); }

    /** @return \Generator<int, T> */
    public function getIterator(): \Generator
    {
        if ($this->started) throw new \LogicException('Response stream has already been consumed');
        $this->started = true;
        try {
            $late = null;
            foreach ($this->frames() as [$event, $text]) {
                try {
                    $value = ExactJson::decode($text, rejectDuplicates: true);
                } catch (\UnexpectedValueException) {
                    throw new StreamProtocolError('Invalid stream JSON');
                }
                switch ($event) {
                    case '':
                    case 'message':
                        try { $item = ($this->item)($value); }
                        catch (\UnexpectedValueException|\TypeError|\ValueError) {
                            throw new StreamProtocolError('Invalid modeled stream item');
                        }
                        $this->scope->check();
                        yield $item;
                        if (!$this->closed) $this->scope->check();
                        break;
                    case 'crucible.complete':
                        if (!$value instanceof JsonObject || $value->members !== []) throw new StreamProtocolError('Invalid completion');
                        $this->terminal = true;
                        break;
                    case 'crucible.error':
                        $late = $this->decodeError($value);
                        $this->terminal = true;
                        break;
                    default: throw new StreamProtocolError('Unknown stream event');
                }
            }
            if (!$this->closed) $this->scope->check();
            if ($late !== null && !$this->closed) throw $late;
        } finally {
            $this->close();
        }
    }

    public static function openingError(StreamingResponseBody $body, int $limit): ?HttpResponse
    {
        $metadata = $body->metadata();
        $encoded = '';
        while (($chunk = $body->nextChunk()) !== null) {
            // An oversized prefix must never be passed to the error decoder.
            if (strlen($encoded) + strlen($chunk) > $limit) return null;
            $encoded .= $chunk;
        }
        $encoding = strtolower(trim($metadata->headers['content-encoding'] ?? 'identity'));
        $decoded = match ($encoding) {
            '', 'identity' => $encoded,
            'gzip', 'x-gzip' => self::inflate($encoded, $limit, ZLIB_ENCODING_GZIP),
            'deflate' => self::inflate($encoded, $limit, ZLIB_ENCODING_DEFLATE) ??
                self::inflate($encoded, $limit, ZLIB_ENCODING_RAW),
            default => null,
        };
        return is_string($decoded) ? new HttpResponse($metadata->status, $metadata->headers, $decoded) : null;
    }

    private static function inflate(string $bytes, int $limit, int $encoding): ?string
    {
        $output = '';
        $offset = 0;
        $length = strlen($bytes);
        while (true) {
            $inflater = inflate_init($encoding);
            do {
                if ($offset === $length) return null;
                // DEFLATE can produce 258 bytes per two bits. Reserve one
                // match for a code split across input chunks. Near the limit,
                // feed a single byte, bounding temporary overflow to 1,290 bytes.
                $remaining = $limit - strlen($output);
                $size = max(1, min(512, intdiv($remaining - 258, 1032)));
                $before = inflate_get_read_len($inflater);
                $part = @inflate_add($inflater, substr($bytes, $offset, $size), ZLIB_SYNC_FLUSH);
                if ($part === false || strlen($part) + strlen($output) > $limit) return null;
                $output .= $part;
                $consumed = inflate_get_read_len($inflater) - $before;
                if ($consumed < 1) return null;
                $offset += $consumed;
            } while (inflate_get_status($inflater) !== ZLIB_STREAM_END);
            if ($offset === $length) return $output;
            if ($encoding !== ZLIB_ENCODING_GZIP) return null;
            if (substr($bytes, $offset, 2) !== "\x1F\x8B") {
                return strspn($bytes, "\0", $offset) === $length - $offset ? $output : null;
            }
        }
    }

    private static function validateProfile(array $headers): void
    {
        $contentType = $headers['content-type'] ?? '';
        $length = strlen($contentType);
        $offset = strpos($contentType, ';');
        if ($offset === false) $offset = $length;
        $media = strtolower(trim(substr($contentType, 0, $offset)));
        $parameter = <<<'PARAMETER'
        /\G;\s*([!#$%&'*+.^_`|~\w-]+)\s*=\s*(?:"((?:[^"\\]|\\.)*)"|([!#$%&'*+.^_`|~\w-]+))\s*/
        PARAMETER;
        $params = [];
        while ($offset < $length) {
            if (!preg_match($parameter, $contentType, $match, PREG_UNMATCHED_AS_NULL, $offset)) {
                throw new StreamProtocolError('Invalid stream media type');
            }
            $key = strtolower($match[1]);
            if (isset($params[$key])) throw new StreamProtocolError('Duplicate stream media parameter');
            $params[$key] = $match[2] === null ? $match[3] : preg_replace('/\\\\(.)/', '$1', $match[2]);
            $offset += strlen($match[0]);
        }
        if ($media !== 'text/event-stream' || ($params['crucible-stream'] ?? '') !== '1' ||
            strtolower($params['charset'] ?? 'utf-8') !== 'utf-8' ||
            strtolower(trim($headers['content-encoding'] ?? 'identity')) !== 'identity') {
            throw new StreamProtocolError('Unsupported stream media type or encoding');
        }
    }

    private function frames(): \Generator
    {
        $line = $data = $event = '';
        $size = 0;
        $crSize = null;
        $first = true;
        $pending = null;
        while (!$this->closed) {
            $this->scope->check();
            try { $chunk = $this->body->nextChunk(); }
            catch (NetworkException) {
                $this->scope->check();
                throw new StreamProtocolError('Interrupted response stream');
            }
            if ($chunk === null) break;
            $length = strlen($chunk);
            for ($offset = 0; $offset < $length; $offset++) {
                if ($this->closed) return;
                $byte = $chunk[$offset];
                if ($crSize !== null) {
                    $previous = $crSize;
                    $crSize = null;
                    if ($byte === "\n") {
                        if ($previous >= $this->limit) throw new StreamProtocolError('Stream event exceeds byte limit');
                        if ($size > 0) $size++;
                        continue;
                    }
                }
                if ($pending !== null) {
                    $this->scope->check();
                    yield $pending;
                    $pending = null;
                    if ($this->closed) return;
                }
                if ($this->terminal) throw new StreamProtocolError('Bytes after terminal event');
                if (++$size > $this->limit) throw new StreamProtocolError('Stream event exceeds byte limit');
                if ($byte !== "\r" && $byte !== "\n") {
                    $line .= $byte;
                    continue;
                }
                if ($byte === "\r") $crSize = $size;
                if ($first && str_starts_with($line, "\xEF\xBB\xBF")) $line = substr($line,3);
                $first = false;
                if (!preg_match('//u', $line)) throw new StreamProtocolError('Invalid stream UTF-8');
                if ($line === '') {
                    if ($data !== '') {
                        $frame = [$event, substr($data, 0, -1)];
                        if ($crSize === $this->limit) {
                            // The optional LF counts toward this frame's physical limit.
                            $pending = $frame;
                        } else {
                            $this->scope->check();
                            yield $frame;
                        }
                    } elseif ($event !== '' && $event !== 'message') {
                        throw new StreamProtocolError('Control event without data');
                    }
                    $data = $event = '';
                    $size = 0;
                } elseif ($line[0] !== ':') {
                    [$name, $text] = array_pad(explode(':', $line, 2), 2, '');
                    if (str_starts_with($text, ' ')) $text = substr($text, 1);
                    if ($name === 'event') $event = $text;
                    if ($name === 'data') $data .= $text . "\n";
                }
                $line = '';
            }
        }
        if (!$this->closed && $pending !== null) {
            $this->scope->check();
            yield $pending;
        }
        if (!$this->closed && (!$this->terminal || $size !== 0)) {
            throw new StreamProtocolError('Stream ended without a complete terminal event');
        }
    }

    private function decodeError(mixed $value): ServiceError
    {
        if (!$value instanceof JsonObject) throw new StreamProtocolError('Invalid terminal error');
        $type = $value->get('type');
        $status = $value->get('status');
        $fields = $value->get('error');
        if (!is_string($type) || $type === '' || !$status instanceof JsonNumber ||
            !preg_match('/^[45][0-9]{2}$/D', $status->text) || !$fields instanceof JsonObject) {
            throw new StreamProtocolError('Invalid terminal error');
        }
        try { return ($this->failure)($type, (int)$status->text, $fields, $this->metadata); }
        catch (\UnexpectedValueException|\TypeError|\ValueError) {
            throw new StreamProtocolError('Invalid modeled terminal error');
        }
    }
}
