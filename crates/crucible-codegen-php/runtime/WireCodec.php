<?php
declare(strict_types=1);
namespace CrucibleGenerated\Runtime;

final readonly class WireCodec
{
    public function __construct(public JsonObject $schema, private \Closure $models) {}
    public static function object(mixed $value): JsonObject
    {
        if (!$value instanceof JsonObject) throw new \UnexpectedValueException('Expected object');
        return $value;
    }
    /** @return list<mixed> */
    public static function items(mixed $value): array
    {
        if (!is_array($value) || !array_is_list($value)) throw new \UnexpectedValueException('Expected list');
        return $value;
    }
    public static function string(mixed $value): string
    {
        if (!is_string($value)) throw new \UnexpectedValueException('Expected string');
        return $value;
    }
    public function shape(string $target): JsonObject { return self::object(self::object($this->schema->get('shapes'))->get($target)); }
    public function context(string $target): WireContext { return new WireContext($this, $target); }
    public function equivalent(mixed $left, mixed $right): bool
    {
        if ($left instanceof JsonNumber && $right instanceof JsonNumber) return $left->canonical() === $right->canonical();
        if ($left instanceof JsonObject && $right instanceof JsonObject) {
            if (count($left->members) !== count($right->members)) return false;
            foreach ($left->members as $name => $value) if (!$right->has((string)$name) || !$this->equivalent($value, $right->get((string)$name))) return false;
            return true;
        }
        if (is_array($left) && is_array($right)) {
            if (count($left) !== count($right)) return false;
            foreach ($left as $i => $value) if (!$this->equivalent($value, $right[$i])) return false;
            return true;
        }
        return $left === $right;
    }
    private function fingerprint(\HashContext $hash, mixed $value): void
    {
        if ($value instanceof JsonObject) {
            $members = $value->members;
            ksort($members, SORT_STRING);
            hash_update($hash, 'o' . count($members) . ':');
            foreach ($members as $key => $member) {
                hash_update($hash, serialize($key));
                $this->fingerprint($hash, $member);
            }
        } elseif (is_array($value)) {
            hash_update($hash, 'a' . count($value) . ':');
            foreach ($value as $item) $this->fingerprint($hash, $item);
        } elseif ($value instanceof JsonNumber) {
            hash_update($hash, 'n' . serialize($value->canonical()));
        } elseif (is_float($value)) {
            hash_update($hash, 'f' . pack('d', $value === 0.0 ? 0.0 : $value));
        } else {
            hash_update($hash, 's' . serialize($value));
        }
    }
    private function collection(array $values, JsonObject $shape): array
    {
        if ($shape->get('sparse') !== true && in_array(null, $values, true)) throw new \UnexpectedValueException('Null in dense list');
        if ($shape->get('set') === true) {
            $seen = [];
            foreach ($values as $index => $value) {
                $hash = hash_init('sha256');
                $this->fingerprint($hash, $value);
                $key = hash_final($hash, true);
                if (!isset($seen[$key])) {
                    $seen[$key] = $index;
                    continue;
                }
                // Compare the wire values to keep uniqueness exact even if hashes collide.
                $matches = (array)$seen[$key];
                foreach ($matches as $previous) {
                    if ($this->equivalent($value, $values[$previous])) throw new \UnexpectedValueException('Duplicate set member');
                }
                $matches[] = $index;
                $seen[$key] = $matches;
            }
        }
        return $values;
    }
    public function document(string $target, mixed $value, bool $encode): mixed
    {
        if ($value === null) return null;
        $shape = $this->shape($target);
        switch ($shape->get('kind')) {
            case 'structure': case 'union':
                $object = self::object($value); $result = []; $known = [];
                foreach (self::object($shape->get('members'))->members as $name => $member) {
                    $known[$name] = true;
                    if (!$object->has($name)) continue;
                    $result[$name] = $this->document($member->get('target'), $object->get($name), $encode);
                }
                if ($shape->get('kind') === 'union') foreach ($object->members as $name => $item) {
                    if (!isset($known[$name])) $result[$name] = $item;
                }
                return new JsonObject($result);
            case 'list': return array_map(fn($item) => $this->document($shape->get('member')->get('target'), $item, $encode), self::items($value));
            case 'map': return new JsonObject(array_map(fn($item) => $this->document($shape->get('value')->get('target'), $item, $encode), self::object($value)->members));
            default: return $value;
        }
    }
    private function number(mixed $value): JsonNumber
    {
        if (!$value instanceof JsonNumber) throw new \UnexpectedValueException('Expected number');
        return $value;
    }
    public function decode(mixed $value, WireContext $context): mixed
    {
        $shape = $context->shape();
        $kind = $shape->get('kind');
        if ($value === null && $kind !== 'document') throw new \UnexpectedValueException('Unexpected null');
        switch ($kind) {
            case 'unit':
                if (self::object($value)->members !== []) throw new \UnexpectedValueException('Expected unit');
                return new Unit();
            case 'string': return self::string($value);
            case 'boolean':
                if (!is_bool($value)) throw new \UnexpectedValueException('Expected boolean');
                return $value;
            case 'byte': return $this->number($value)->integer(-128, 127);
            case 'short': return $this->number($value)->integer(-32768, 32767);
            case 'integer': return $this->number($value)->integer(-2147483648, 2147483647);
            case 'long': return $this->number($value)->integer();
            case 'bigInteger': return new BigInteger($this->number($value)->text);
            case 'bigDecimal': return new BigDecimal($this->number($value)->text);
            case 'float':
            case 'double':
                $number = $this->number($value)->floating();
                if ($kind === 'float') $number = unpack('f', pack('f', $number))[1];
                if (!is_finite($number)) throw new \UnexpectedValueException('Float out of range');
                return $number;
            case 'blob':
                $text = self::string($value);
                $bytes = base64_decode($text, true);
                if ($bytes === false || base64_encode($bytes) !== $text) throw new \UnexpectedValueException('Expected padded standard base64');
                return $bytes;
            case 'timestamp':
                return match ($context->format ?? $shape->get('format')) {
                    'epoch-seconds' => Timestamp::fromEpoch($this->number($value)),
                    'http-date' => Timestamp::fromHttpDate(self::string($value)),
                    default => Timestamp::parse(self::string($value)),
                };
            case 'document': return new JsonValue($value);
            case 'list':
                $child = $context->child(self::object($shape->get('member')));
                return array_map(fn($item) => $item === null && $shape->get('sparse') === true ? null : $this->decode($item, $child), $this->collection(self::items($value), $shape));
            case 'map':
                $child = $context->child(self::object($shape->get('value')));
                $key = $context->child(self::object($shape->get('key')));
                $result = [];
                foreach (self::object($value)->members as $name => $item) {
                    // PHP array keys use wire strings, including enum wire values.
                    $this->decode((string)$name, $key);
                    if ($item === null && $shape->get('sparse') !== true) throw new \UnexpectedValueException('Null in dense map');
                    $result[$name] = $item === null ? null : $this->decode($item, $child);
                }
                return $result;
            default: return ($this->models)($context->target, $value, $context);
        }
    }
    public function encode(mixed $value, WireContext $context): mixed
    {
        $shape = $context->shape();
        $kind = $shape->get('kind');
        if (in_array($kind, ['unit', 'structure', 'union', 'enum', 'intEnum'], true)) {
            if (!$value instanceof WireModel) throw new \UnexpectedValueException('Expected modeled value');
            return $value->toWire($context);
        }
        if ($kind === 'document') {
            if (!$value instanceof JsonValue) throw new \UnexpectedValueException('Expected JsonValue');
            return $value->value();
        }
        if ($kind === 'bigInteger' || $kind === 'bigDecimal') {
            if ($kind === 'bigInteger' ? !$value instanceof BigInteger : !$value instanceof BigDecimal) throw new \UnexpectedValueException('Expected exact number');
            return $value->number;
        }
        if ($kind === 'timestamp') {
            if (!$value instanceof Timestamp) throw new \UnexpectedValueException('Expected Timestamp');
            return match ($context->format ?? $shape->get('format')) {
                'epoch-seconds' => $value->toEpoch(), 'http-date' => $value->toHttpDate(),
                default => $value->toDateTimeString(),
            };
        }
        if ($kind === 'blob') return base64_encode(self::string($value));
        if ($kind === 'list') {
            $child = $context->child(self::object($shape->get('member')));
            return $this->collection(array_map(fn($item) => $item === null && $shape->get('sparse') === true ? null : $this->encode($item, $child), self::items($value)), $shape);
        }
        if ($kind === 'map') {
            if (!is_array($value)) throw new \UnexpectedValueException('Expected map');
            $child = $context->child(self::object($shape->get('value')));
            $key = $context->child(self::object($shape->get('key')));
            $result = [];
            foreach ($value as $name => $item) {
                $this->decode((string)$name, $key);
                $encoded = $item === null && $shape->get('sparse') === true ? null : $this->encode($item, $child);
                if ($encoded === null && $shape->get('sparse') !== true) throw new \UnexpectedValueException('Null in dense map');
                $result[$name] = $encoded;
            }
            return new JsonObject($result);
        }
        if (in_array($kind, ['byte', 'short', 'integer', 'long'], true)) {
            if (!is_int($value)) throw new \UnexpectedValueException('Expected integer');
            $encoded = new JsonNumber((string)$value);
            $this->decode($encoded, $context);
            return $encoded;
        }
        if ($kind === 'float' || $kind === 'double') {
            if (!is_int($value) && !is_float($value)) throw new \UnexpectedValueException('Expected number');
            if (is_float($value) && !is_finite($value)) throw new \UnexpectedValueException('Non-finite number');
            return new JsonNumber(ExactJson::encode($this->decode(new JsonNumber(ExactJson::encode($value)), $context)));
        }
        $this->decode($value, $context);
        return $value;
    }
    /** @param ?string $format a binding timestamp format that replaces the member's document format */
    public function header(JsonObject $member, string $text, ?string $format = null): mixed
    {
        $format ??= $member->get('format');
        $shape = $this->shape(self::string($member->get('target')));
        $kind = $shape->get('kind');
        if ($kind === 'list') {
            if (trim($text) === '') return [];
            $item = self::object($shape->get('member'));
            $itemShape = $this->shape(self::string($item->get('target')));
            $httpDate = $itemShape->get('kind') === 'timestamp' && ($format ?? $item->get('format') ?? $itemShape->get('format')) === 'http-date';
            $parts = [];
            $part = '';
            $quoted = false;
            $escaped = false;
            $append = function () use (&$parts, &$part, $shape, $format): void {
                $value = trim($part);
                if (str_starts_with($value, '"')) $value = self::string(ExactJson::decode($value));
                $parts[] = $this->header(self::object($shape->get('member')), $value, $format);
                $part = '';
            };
            for ($index = 0; $index < strlen($text); $index++) {
                $character = $text[$index];
                // The comma after an HTTP-date weekday belongs to the date, not the list.
                if ($character === ',' && !$quoted && !($httpDate && preg_match('/^[A-Za-z]{3}$/', trim($part)) === 1)) { $append(); continue; }
                $part .= $character;
                if ($escaped) $escaped = false;
                elseif ($character === '\\' && $quoted) $escaped = true;
                elseif ($character === '"') $quoted = !$quoted;
            }
            if ($quoted) throw new \UnexpectedValueException('Unterminated quoted header');
            $append();
            return $parts;
        }
        if (in_array($kind, ['byte', 'short', 'integer', 'long', 'intEnum', 'bigInteger', 'bigDecimal', 'float', 'double', 'boolean'], true) || ($kind === 'timestamp' && $format === 'epoch-seconds')) {
            return ExactJson::decode($text);
        }
        return $text;
    }
    public function bound(mixed $value): string
    {
        if (is_string($value)) return $value;
        if ($value instanceof JsonNumber) return $value->text;
        if (is_bool($value)) return $value ? 'true' : 'false';
        if (is_array($value)) {
            return implode(', ', array_map(function ($item): string {
                $text = $this->bound($item);
                return $text === '' || strpbrk($text, ',"\\') !== false || trim($text) !== $text ? ExactJson::encode($text) : $text;
            }, self::items($value)));
        }
        throw new \UnexpectedValueException('Expected bound scalar');
    }
}
