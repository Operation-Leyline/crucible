// Static checks for the channel's lowered member constraints. They consume
// native values after conversion and the exact wire values for uniqueness.
// Match the Rust wire decoder and reject exponent expansion before allocating it.
export const channelBigInteger: Schema = { kind: "bigInteger", maxDigits: 10_000 };

type ChannelChecks = {
  minLength?: number;
  maxLength?: number;
  min?: string;
  max?: string;
  pattern?: string;
  unique?: boolean;
  float32?: boolean;
  key?: ChannelChecks;
  unit?: boolean;
};

export function checked(schema: Schema, checks: ChannelChecks): Schema {
  const checkKey = checks.key && channelCheck(checks.key);
  const check = channelCheck(checks, schema.kind === "number");
  return {
    kind: "checked", schema,
    check(native, wire) {
      check(native);
      if (checks.unique && Array.isArray(wire) && new Set(wire.map(valueKey)).size !== wire.length) {
        throw new TypeError("duplicate channel list item");
      }
      if (checkKey) for (const key of Object.keys(object(native))) checkKey(key);
    },
  };
}

function channelCheck(checks: ChannelChecks, floatingPoint = false): (value: unknown) => void {
  const pattern = checks.pattern === undefined ? undefined : new RegExp(checks.pattern, "u");
  const exact = (bound: string | undefined) => bound === undefined ? undefined : decimalParts(bound);
  const min = floatingPoint ? undefined : exact(checks.min);
  const max = floatingPoint ? undefined : exact(checks.max);
  return value => {
    if (checks.unit && Object.keys(object(value)).length !== 0) throw new TypeError("expected empty channel unit");
    if (checks.minLength !== undefined || checks.maxLength !== undefined) {
      const length = typeof value === "string" ? Array.from(value).length
        : Array.isArray(value) || value instanceof Uint8Array ? value.length : Object.keys(object(value)).length;
      if (length < (checks.minLength ?? 0) || length > (checks.maxLength ?? Infinity)) {
        throw new TypeError("channel length outside bounds");
      }
    }
    if (pattern && (typeof value !== "string" || !pattern.test(value))) throw new TypeError("channel pattern mismatch");
    if (floatingPoint) {
      const round = checks.float32 ? Math.fround : Number;
      const number = round(value as number);
      if (!Number.isFinite(number) || (checks.min !== undefined && number < round(Number(checks.min)))
        || (checks.max !== undefined && number > round(Number(checks.max)))) {
        throw new TypeError("channel number outside bounds");
      }
    } else if (min || max) {
      const number = decimalParts(String(value));
      if ((min && compareDecimal(number, min) < 0) || (max && compareDecimal(number, max) > 0)) {
        throw new TypeError("channel number outside bounds");
      }
    }
  };
}

function decimalParts(text: string): { sign: number; digits: string; order: bigint } {
  const key = numericKey(text);
  if (key === "0") return { sign: 0, digits: "0", order: 0n };
  const sign = key.startsWith("-") ? -1 : 1;
  const [digits, exponent] = key.replace(/^-/, "").split("e");
  return { sign, digits, order: BigInt(exponent) + BigInt(digits.length) };
}

function compareDecimal(left: ReturnType<typeof decimalParts>, right: ReturnType<typeof decimalParts>): number {
  if (left.sign !== right.sign) return left.sign - right.sign;
  if (left.order !== right.order) return left.sign * (left.order < right.order ? -1 : 1);
  return left.sign * (left.digits < right.digits ? -1 : left.digits > right.digits ? 1 : 0);
}
