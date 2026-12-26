//! Exact arbitrary-precision decimal arithmetic for JSON Schema validation.
//!
//! Represents every JSON number in canonical scientific form
//! `(-1)^negative * digits * 10^exponent` with no leading or trailing zeros in
//! `digits` (empty for zero). All operations are linear in the written number
//! length and never expand an exponent into a digit string.

use bigdecimal::num_bigint::{BigInt, BigUint, Sign};
use bigdecimal::{ToPrimitive, Zero};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// Canonical exact decimal number (`(-1)^negative * digits * 10^exponent`).
///
/// Zero is uniquely represented by `negative = false`, `digits = []`, `exponent = 0`,
/// so derived `Eq` and `Hash` agree across every spelling (`0`, `-0.0`, `0e999`,
/// `1`, `1.0`, `100e-2`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ExactNumber {
    negative: bool,
    digits: Vec<u8>,
    exponent: BigInt,
}

impl ExactNumber {
    /// Parse a JSON number literal (RFC 8259) in linear time without expanding
    /// the exponent.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        let n = bytes.len();
        if n == 0 {
            return None;
        }
        let mut i = 0;
        let negative = if bytes[i] == b'-' {
            i += 1;
            true
        } else {
            false
        };
        if i >= n {
            return None;
        }

        let mut digits = Vec::with_capacity(n);
        let int_start = i;
        while i < n && bytes[i].is_ascii_digit() {
            if !(digits.is_empty() && bytes[i] == b'0') {
                digits.push(bytes[i]);
            }
            i += 1;
        }
        if i == int_start {
            return None;
        }

        let mut frac_len: usize = 0;
        if i < n && bytes[i] == b'.' {
            i += 1;
            let frac_start = i;
            while i < n && bytes[i].is_ascii_digit() {
                if !(digits.is_empty() && bytes[i] == b'0') {
                    digits.push(bytes[i]);
                }
                i += 1;
            }
            if i == frac_start {
                return None;
            }
            frac_len = i - frac_start;
        }

        let mut exp_neg = false;
        let mut exp_slice: &[u8] = &[];
        if i < n && matches!(bytes[i], b'e' | b'E') {
            i += 1;
            if i < n && matches!(bytes[i], b'+' | b'-') {
                exp_neg = bytes[i] == b'-';
                i += 1;
            }
            let exp_start = i;
            while i < n && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i == exp_start {
                return None;
            }
            exp_slice = &bytes[exp_start..i];
        }
        if i != n {
            return None;
        }

        let trailing = digits.iter().rev().take_while(|&&b| b == b'0').count();
        digits.truncate(digits.len() - trailing);
        if digits.is_empty() {
            return Some(Self {
                negative: false,
                digits,
                exponent: BigInt::ZERO,
            });
        }

        let written = if exp_slice.is_empty() {
            BigInt::ZERO
        } else {
            let mag = BigInt::parse_bytes(exp_slice, 10)?;
            if exp_neg { -mag } else { mag }
        };
        let exponent = written - BigInt::from(frac_len) + BigInt::from(trailing);
        Some(Self {
            negative,
            digits,
            exponent,
        })
    }

    pub(crate) fn is_zero(&self) -> bool {
        self.digits.is_empty()
    }

    pub(crate) fn is_positive(&self) -> bool {
        !self.digits.is_empty() && !self.negative
    }

    /// Mathematical integer: zero, or no digits right of the decimal point.
    pub(crate) fn is_integer(&self) -> bool {
        self.digits.is_empty() || self.exponent.sign() != Sign::Minus
    }

    /// Fast integrality check for JSON number text without allocating a `BigInt`
    /// when there is no exponent.
    pub(crate) fn is_integer_str(text: &str) -> bool {
        if !text.contains(['e', 'E']) {
            return match text.split_once('.') {
                None => true,
                Some((_, frac)) => frac.bytes().all(|b| b == b'0'),
            };
        }
        Self::parse(text).is_some_and(|n| n.is_integer())
    }

    pub(crate) fn is_zero_str(text: &str) -> bool {
        let mantissa = text.split(['e', 'E']).next().unwrap_or(text);
        mantissa.bytes().all(|b| !b.is_ascii_digit() || b == b'0')
    }
}

impl PartialOrd for ExactNumber {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ExactNumber {
    fn cmp(&self, other: &Self) -> Ordering {
        let sign = |n: &Self| match (n.digits.is_empty(), n.negative) {
            (true, _) => 0_i8,
            (false, true) => -1,
            (false, false) => 1,
        };
        sign(self).cmp(&sign(other)).then_with(|| {
            if self.digits.is_empty() {
                return Ordering::Equal;
            }
            let leading = |n: &Self| BigInt::from(n.digits.len()) + &n.exponent;
            let mag = leading(self)
                .cmp(&leading(other))
                .then_with(|| self.digits.cmp(&other.digits));
            if self.negative { mag.reverse() } else { mag }
        })
    }
}

/// Precompiled positive `multipleOf` divisor.
#[derive(Clone, Debug)]
pub(crate) struct ExactDivisor {
    exponent: BigInt,
    digits: BigUint,
    is_one: bool,
    bits: u64,
}

impl ExactDivisor {
    pub(crate) fn from_number(number: &ExactNumber) -> Option<Self> {
        if !number.is_positive() {
            return None;
        }
        let is_one = number.digits == b"1";
        let digits = BigUint::parse_bytes(&number.digits, 10)?;
        let bits = digits.bits();
        Some(Self {
            exponent: number.exponent.clone(),
            digits,
            is_one,
            bits,
        })
    }

    /// Whether `value` is an exact integer multiple of `self`.
    ///
    /// Writing `value = da * 10^pa` and `divisor = db * 10^pb` (no trailing zeros):
    /// - If `pa < pb`, `10` does not divide `da`, so `db * 10^(pb - pa)` cannot divide `da`.
    /// - Otherwise `db | da * 10^(pa - pb)`. Any factors of 2 or 5 in `db` have exponent
    ///   strictly less than `db.bits()`, so clamping the shift at `db.bits()` preserves
    ///   exact divisibility while bounding modular exponentiation regardless of exponent size.
    pub(crate) fn divides(&self, value: &ExactNumber) -> bool {
        if value.is_zero() {
            return true;
        }
        let shift = &value.exponent - &self.exponent;
        if shift.sign() == Sign::Minus {
            return false;
        }
        if self.is_one {
            return true;
        }
        let rem_a = digits_mod(&value.digits, &self.digits);
        if rem_a.is_zero() {
            return true;
        }
        let gap = shift.to_u64().map_or(self.bits, |s| s.min(self.bits));
        if gap == 0 {
            return false;
        }
        let p10 = BigUint::from(10_u8).modpow(&BigUint::from(gap), &self.digits);
        ((rem_a * p10) % &self.digits).is_zero()
    }
}

/// `digits mod modulus` in 18-digit chunks without materializing a `BigUint` for `digits`.
fn digits_mod(digits: &[u8], modulus: &BigUint) -> BigUint {
    let mut rem = BigUint::ZERO;
    for chunk in digits.chunks(18) {
        let mut chunk_val = 0_u64;
        let mut scale = 1_u64;
        for &b in chunk {
            chunk_val = chunk_val * 10 + u64::from(b - b'0');
            scale *= 10;
        }
        rem = (rem * scale + chunk_val) % modulus;
    }
    rem
}

/// Exact JSON Schema equality (iterative so deeply nested trees cannot overflow the stack).
pub(crate) fn json_equal(left: &Value, right: &Value) -> bool {
    let mut stack = vec![(left, right)];
    while let Some((a, b)) = stack.pop() {
        match (a, b) {
            (Value::Null, Value::Null) => {}
            (Value::Bool(x), Value::Bool(y)) if x == y => {}
            (Value::String(x), Value::String(y)) if x == y => {}
            (Value::Number(x), Value::Number(y)) => {
                if !numbers_equal(x, y) {
                    return false;
                }
            }
            (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
                for (xi, yi) in x.iter().zip(y.iter()) {
                    stack.push((xi, yi));
                }
            }
            (Value::Object(x), Value::Object(y)) if x.len() == y.len() => {
                for (k, xv) in x {
                    let Some(yv) = y.get(k) else {
                        return false;
                    };
                    stack.push((xv, yv));
                }
            }
            _ => return false,
        }
    }
    true
}

fn numbers_equal(left: &serde_json::Number, right: &serde_json::Number) -> bool {
    if let (Some(a), Some(b)) = (left.as_i64(), right.as_i64()) {
        return a == b;
    }
    if let (Some(a), Some(b)) = (left.as_u64(), right.as_u64()) {
        return a == b;
    }
    ExactNumber::parse(left.as_str()) == ExactNumber::parse(right.as_str())
}

/// Wrapper implementing exact JSON Schema `Eq` and consistent `Hash` for `uniqueItems`.
pub(crate) struct HashedJson<'a>(pub(crate) &'a Value);

impl PartialEq for HashedJson<'_> {
    fn eq(&self, other: &Self) -> bool {
        json_equal(self.0, other.0)
    }
}

impl Eq for HashedJson<'_> {}

impl Hash for HashedJson<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        hash_value(self.0, state);
    }
}

fn hash_value<H: Hasher>(value: &Value, state: &mut H) {
    match value {
        Value::Null => 0_u8.hash(state),
        Value::Bool(b) => {
            1_u8.hash(state);
            b.hash(state);
        }
        Value::Number(n) => {
            2_u8.hash(state);
            if let Some(exact) = ExactNumber::parse(n.as_str()) {
                exact.hash(state);
            }
        }
        Value::String(s) => {
            3_u8.hash(state);
            s.hash(state);
        }
        Value::Array(items) => {
            4_u8.hash(state);
            items.len().hash(state);
            for item in items {
                hash_value(item, state);
            }
        }
        Value::Object(map) => {
            5_u8.hash(state);
            map.len().hash(state);
            // Order-independent XOR so maps with different key orders hash identically.
            let mut combined = 0_u64;
            for (k, v) in map {
                let mut h = DefaultHasher::new();
                k.hash(&mut h);
                hash_value(v, &mut h);
                combined ^= h.finish();
            }
            combined.hash(state);
        }
    }
}
