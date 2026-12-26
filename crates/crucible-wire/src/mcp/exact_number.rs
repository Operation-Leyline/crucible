//! Exact arbitrary-precision decimal arithmetic for JSON Schema validation.
//!
//! Represents every JSON number in canonical scientific form
//! `(-1)^negative * digits * 10^exponent` with no leading or trailing zeros in
//! `digits` (empty for zero). Exponents are stored inline in `i128` when they
//! fit and as canonical base-10 ASCII digits otherwise, so parsing, comparison,
//! hashing, integrality, and `multipleOf` all run in linear time in the written
//! number length without quadratic radix conversion or exponent expansion.

use bigdecimal::Zero;
use bigdecimal::num_bigint::BigUint;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// Canonical signed integer exponent.
///
/// Invariant: `Huge` never holds a value that fits in `i128`, and its `digits`
/// are non-empty ASCII digits with no leading zeros. That keeps derived `Eq`
/// and `Hash` canonical across every spelling.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum DecimalExp {
    Small(i128),
    Huge { negative: bool, digits: Vec<u8> },
}

impl DecimalExp {
    fn from_written(negative: bool, raw_digits: &[u8], shift: i128) -> Self {
        let start = raw_digits.iter().take_while(|&&b| b == b'0').count();
        let sig = &raw_digits[start..];
        if sig.is_empty() {
            return Self::Small(shift);
        }
        if sig.len() <= 39
            && let Some(mag) = parse_u128_ascii(sig)
            && let Some(signed) = signed_i128(negative, mag)
            && let Some(sum) = signed.checked_add(shift)
        {
            return Self::Small(sum);
        }
        let delta = shift.unsigned_abs();
        if delta == 0 {
            return Self::canonicalize(negative, sig.to_vec());
        }
        let same_sign = (!negative && shift > 0) || (negative && shift < 0);
        if same_sign {
            Self::canonicalize(negative, add_mag(sig, delta))
        } else {
            // `sig` could not fit with `shift` into `i128`, whereas `delta <= isize::MAX`
            // is at most 19 digits, so `|sig| > delta` always holds here.
            Self::canonicalize(negative, sub_mag_u128(sig, delta))
        }
    }

    fn canonicalize(negative: bool, mut digits: Vec<u8>) -> Self {
        let start = digits.iter().take_while(|&&b| b == b'0').count();
        if start == digits.len() {
            return Self::Small(0);
        }
        if start > 0 {
            digits.drain(..start);
        }
        if digits.len() <= 39
            && let Some(mag) = parse_u128_ascii(&digits)
            && let Some(signed) = signed_i128(negative, mag)
        {
            return Self::Small(signed);
        }
        Self::Huge { negative, digits }
    }

    fn is_negative(&self) -> bool {
        match self {
            Self::Small(x) => *x < 0,
            Self::Huge { negative, .. } => *negative,
        }
    }

    fn add_u128(&self, delta: u128) -> Self {
        if delta == 0 {
            return self.clone();
        }
        match self {
            Self::Small(x) => {
                if let Ok(d) = i128::try_from(delta)
                    && let Some(sum) = x.checked_add(d)
                {
                    return Self::Small(sum);
                }
                if *x >= 0 {
                    let mag = (*x as u128).checked_add(delta);
                    if let Some(m) = mag {
                        Self::canonicalize(false, m.to_string().into_bytes())
                    } else {
                        Self::canonicalize(false, add_mag(x.to_string().as_bytes(), delta))
                    }
                } else {
                    let x_abs = x.unsigned_abs();
                    if delta >= x_abs {
                        Self::canonicalize(false, (delta - x_abs).to_string().into_bytes())
                    } else {
                        Self::canonicalize(true, (x_abs - delta).to_string().into_bytes())
                    }
                }
            }
            Self::Huge {
                negative: false,
                digits,
            } => Self::Huge {
                negative: false,
                digits: add_mag(digits, delta),
            },
            Self::Huge {
                negative: true,
                digits,
            } => {
                // `Huge` magnitude > `i128::MAX` (39 digits), whereas callers only pass
                // `usize` or `u64` (<= 20 digits), so `|digits| > delta`.
                Self::canonicalize(true, sub_mag_u128(digits, delta))
            }
        }
    }

    /// Returns `None` if `self < other`, otherwise `Some(min(self - other, cap))` in `O(n)`.
    fn bounded_sub(&self, other: &Self, cap: u64) -> Option<u64> {
        if self < other {
            return None;
        }
        if let (Self::Small(a), Self::Small(b)) = (self, other) {
            let diff = a.abs_diff(*b);
            return Some(u64::try_from(diff).map_or(cap, |d| d.min(cap)));
        }
        if other.add_u128(u128::from(cap)) <= *self {
            return Some(cap);
        }
        // Here `0 <= self - other < cap <= u64::MAX`, so both have the same sign (since
        // at least one is `Huge`, whose magnitude exceeds `i128::MAX > u64::MAX`).
        let (sa, da) = self.to_sign_digits();
        let (sb, db) = other.to_sign_digits();
        debug_assert_eq!(sa, sb);
        let diff_digits = if !sa {
            sub_mag_slice(&da, &db)
        } else {
            sub_mag_slice(&db, &da)
        };
        let diff = parse_u128_ascii(&diff_digits)
            .and_then(|v| u64::try_from(v).ok())
            .unwrap_or(cap);
        Some(diff.min(cap))
    }

    fn to_sign_digits(&self) -> (bool, std::borrow::Cow<'_, [u8]>) {
        match self {
            Self::Small(x) => (
                *x < 0,
                std::borrow::Cow::Owned(x.unsigned_abs().to_string().into_bytes()),
            ),
            Self::Huge { negative, digits } => (*negative, std::borrow::Cow::Borrowed(digits)),
        }
    }
}

impl PartialOrd for DecimalExp {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for DecimalExp {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Small(a), Self::Small(b)) => a.cmp(b),
            (Self::Small(_), Self::Huge { negative, .. }) => {
                if *negative {
                    Ordering::Greater
                } else {
                    Ordering::Less
                }
            }
            (Self::Huge { negative, .. }, Self::Small(_)) => {
                if *negative {
                    Ordering::Less
                } else {
                    Ordering::Greater
                }
            }
            (
                Self::Huge {
                    negative: na,
                    digits: da,
                },
                Self::Huge {
                    negative: nb,
                    digits: db,
                },
            ) => nb.cmp(na).then_with(|| {
                let mag = da.len().cmp(&db.len()).then_with(|| da.cmp(db));
                if *na { mag.reverse() } else { mag }
            }),
        }
    }
}

fn parse_u128_ascii(digits: &[u8]) -> Option<u128> {
    let mut acc = 0_u128;
    for &b in digits {
        acc = acc.checked_mul(10)?.checked_add(u128::from(b - b'0'))?;
    }
    Some(acc)
}

fn signed_i128(negative: bool, mag: u128) -> Option<i128> {
    if !negative {
        i128::try_from(mag).ok()
    } else if mag == i128::MIN.unsigned_abs() {
        Some(i128::MIN)
    } else {
        i128::try_from(mag).ok().map(|v| -v)
    }
}

/// Base-10 `digits + delta` in `O(digits.len())`.
fn add_mag(digits: &[u8], mut carry: u128) -> Vec<u8> {
    let mut rev = Vec::with_capacity(digits.len() + 1);
    for &b in digits.iter().rev() {
        let sum = u128::from(b - b'0') + (carry % 10);
        carry = carry / 10 + sum / 10;
        rev.push(b'0' + (sum % 10) as u8);
    }
    while carry > 0 {
        rev.push(b'0' + (carry % 10) as u8);
        carry /= 10;
    }
    rev.reverse();
    rev
}

/// Base-10 `digits - delta` in `O(digits.len())` (requires `digits >= delta`).
fn sub_mag_u128(digits: &[u8], mut borrow_val: u128) -> Vec<u8> {
    let mut rev = Vec::with_capacity(digits.len());
    let mut borrow = 0_u128;
    for &b in digits.iter().rev() {
        let d = u128::from(b - b'0');
        let sub = (borrow_val % 10) + borrow;
        borrow_val /= 10;
        if d >= sub {
            rev.push(b'0' + (d - sub) as u8);
            borrow = 0;
        } else {
            // `sub` is at most 10 (9 + 1), so `d + 10 >= sub`.
            rev.push(b'0' + (d + 10 - sub) as u8);
            borrow = 1;
        }
    }
    rev.reverse();
    rev
}

/// Base-10 `a - b` in `O(a.len())` (requires `a >= b`, both canonical unsigned ASCII digits).
fn sub_mag_slice(a: &[u8], b: &[u8]) -> Vec<u8> {
    let mut rev = Vec::with_capacity(a.len());
    let mut borrow = 0_u8;
    let mut ib = b.len();
    for &da in a.iter().rev() {
        let db = if ib > 0 {
            ib -= 1;
            b[ib] - b'0'
        } else {
            0
        };
        let d = da - b'0';
        let sub = db + borrow;
        if d >= sub {
            rev.push(b'0' + (d - sub));
            borrow = 0;
        } else {
            rev.push(b'0' + (d + 10 - sub));
            borrow = 1;
        }
    }
    rev.reverse();
    let start = rev.iter().take_while(|&&x| x == b'0').count();
    if start == rev.len() {
        vec![b'0']
    } else {
        rev.drain(..start);
        rev
    }
}

/// Canonical exact decimal number (`(-1)^negative * digits * 10^exponent`).
///
/// Zero is uniquely represented by `negative = false`, `digits = []`, `exponent = 0`,
/// so derived `Eq` and `Hash` agree across every spelling (`0`, `-0.0`, `0e999`,
/// `1`, `1.0`, `100e-2`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ExactNumber {
    negative: bool,
    digits: Vec<u8>,
    exponent: DecimalExp,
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
                exponent: DecimalExp::Small(0),
            });
        }

        let shift = i128::try_from(trailing).ok()? - i128::try_from(frac_len).ok()?;
        let exponent = DecimalExp::from_written(exp_neg, exp_slice, shift);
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
        self.digits.is_empty() || !self.exponent.is_negative()
    }

    /// Fast integrality check for JSON number text without allocating a `Vec`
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
            let leading = |n: &Self| n.exponent.add_u128(n.digits.len() as u128);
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
    exponent: DecimalExp,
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
        let Some(gap) = value.exponent.bounded_sub(&self.exponent, self.bits) else {
            return false;
        };
        if self.is_one {
            return true;
        }
        let rem_a = digits_mod(&value.digits, &self.digits);
        if rem_a.is_zero() {
            return true;
        }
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
