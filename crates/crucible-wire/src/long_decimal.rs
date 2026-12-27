//! Faster ways to the answers `bigdecimal` gives for long `bigDecimal`s:
//! reading the text by halves, spelling a value from its text, and comparing
//! integers rather than decimal digits. Every function here gives the result
//! of the library call it stands in for.

use std::cmp::Ordering;

use bigdecimal::ParseBigDecimalError;
use bigdecimal::num_bigint::{BigInt, BigUint, Sign};

use crate::number::DecimalValue;

/// The digits converted by `num-bigint` itself: splitting shorter text costs
/// more than it saves.
const LEAF_DIGITS: usize = 1_000;

/// `text.parse::<DecimalValue>()`.
pub(crate) fn parse(text: &str) -> Result<DecimalValue, ParseBigDecimalError> {
    match parse_long(text) {
        Some(value) => Ok(value),
        None => text.parse(),
    }
}

/// The parts of `-12.5e3`: the sign, the digits each side of the point, and
/// the scale the library would give them, if that fits its `i64`.
struct Written<'a> {
    negative: bool,
    whole: &'a str,
    fraction: &'a str,
    scale: i64,
}

/// `None` for text in any other notation (`+1`, `1_000`, `.5`) and for an
/// exponent the library refuses.
fn written(text: &str) -> Option<Written<'_>> {
    let (mantissa, exponent) = match text.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, exponent.parse::<i128>().ok()?),
        None => (text, 0),
    };
    let (negative, mantissa) = match mantissa.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, mantissa),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(fraction) {
        return None;
    }
    let scale = i128::try_from(fraction.len()).ok()?.checked_sub(exponent)?;
    Some(Written {
        negative,
        whole,
        fraction,
        scale: i64::try_from(scale).ok()?,
    })
}

fn parse_long(text: &str) -> Option<DecimalValue> {
    if text.len() <= LEAF_DIGITS {
        return None;
    }
    let written = written(text)?;
    let digits = [written.whole, written.fraction].concat();
    let sign = if written.negative {
        Sign::Minus
    } else {
        Sign::Plus
    };
    // `from_biguint` gives a zero no sign.
    let coefficient = BigInt::from_biguint(sign, integer(digits.as_bytes()));
    Some(DecimalValue::new(coefficient, written.scale))
}

/// ASCII digits as an integer, by halves, so that the work is in a few large
/// multiplications, which `num-bigint` does in less than quadratic time.
fn integer(digits: &[u8]) -> BigUint {
    // `powers[i]` is 10 to the `LEAF_DIGITS << i`.
    let mut powers = vec![BigUint::from(10u8).pow(LEAF_DIGITS as u32)];
    while LEAF_DIGITS << powers.len() < digits.len() {
        let last = &powers[powers.len() - 1];
        powers.push(last * last);
    }
    join(digits, &powers)
}

fn join(digits: &[u8], powers: &[BigUint]) -> BigUint {
    let Some((power, smaller)) = powers.split_last() else {
        return BigUint::parse_bytes(digits, 10).expect("ASCII digits");
    };
    let below = LEAF_DIGITS << smaller.len();
    if digits.len() <= below {
        return join(digits, smaller);
    }
    let (high, low) = digits.split_at(digits.len() - below);
    join(high, smaller) * power + join(low, smaller)
}

/// The one spelling of a JSON number's value, so that equal values give equal
/// text: the digits without leading or trailing zeros, then the exponent.
/// `None` for an exponent the library refuses, which leaves the number as
/// written. Nothing here grows with the exponent.
pub(crate) fn canonical(text: &str) -> Option<String> {
    let written = written(text)?;
    let digits = [written.whole, written.fraction].concat();
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return Some("0".to_owned());
    }
    let significant = digits.trim_end_matches('0');
    let trailing = i64::try_from(digits.len() - significant.len()).ok()?;
    let scale = written.scale.checked_sub(trailing)?;
    let sign = if written.negative { "-" } else { "" };
    Some(format!("{sign}{significant}e{}", -i128::from(scale)))
}

/// `a.cmp(b)`. Long values are compared by scaling one to the other's
/// exponent and comparing the integers, without writing either in decimal.
pub(crate) fn compare(a: &DecimalValue, b: &DecimalValue) -> Ordering {
    let ((x, s), (y, t)) = (a.as_bigint_and_scale(), b.as_bigint_and_scale());
    let long = x.bits().max(y.bits()) > 4 * LEAF_DIGITS as u64;
    if !long || a.sign() != b.sign() || a.sign() == Sign::NoSign {
        return a.cmp(b);
    }
    // The coefficient with the larger scale against the other one scaled up.
    let magnitude = if s >= t {
        compare_scaled(x.magnitude(), y.magnitude(), s.abs_diff(t))
    } else {
        compare_scaled(y.magnitude(), x.magnitude(), s.abs_diff(t)).reverse()
    };
    if a.sign() == Sign::Minus {
        magnitude.reverse()
    } else {
        magnitude
    }
}

/// `a` against `b * 10^shift`, both nonzero. The power of ten is built only
/// when their sizes are close, so it is never longer than `a`, whatever the
/// exponents say.
fn compare_scaled(a: &BigUint, b: &BigUint, shift: u64) -> Ordering {
    // 10^shift alone has more bits than `a`.
    let Some(shift) = u32::try_from(shift)
        .ok()
        .filter(|&shift| u64::from(shift) <= a.bits())
    else {
        return Ordering::Less;
    };
    let scaled_bits = b.bits() as f64 + f64::from(shift) * std::f64::consts::LOG2_10;
    if a.bits() as f64 > scaled_bits + 2.0 {
        Ordering::Greater
    } else if (a.bits() as f64) < scaled_bits - 2.0 {
        Ordering::Less
    } else {
        a.cmp(&(b * BigUint::from(10u8).pow(shift)))
    }
}

#[cfg(test)]
mod tests {
    use super::{canonical, compare, parse};
    use crate::number::DecimalValue;

    /// A repeatable stream of choices (SplitMix64).
    struct Choices(u64);

    impl Choices {
        fn below(&mut self, limit: usize) -> usize {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            ((z ^ (z >> 31)) % limit as u64) as usize
        }

        fn one_of<'a>(&mut self, items: &[&'a str]) -> &'a str {
            items[self.below(items.len())]
        }

        /// Runs of zeros, nines and other digits, some long enough to split.
        fn digits(&mut self) -> String {
            let mut out = String::new();
            for _ in 0..=self.below(3) {
                let length = match self.below(12) {
                    0 => 990 + self.below(20),
                    1 => 2_000 + self.below(3_000),
                    _ => 1 + self.below(4),
                };
                let kind = self.below(4);
                for _ in 0..length {
                    let digit = match kind {
                        0 => 0,
                        1 => 9,
                        _ => self.below(10),
                    };
                    out.push(char::from(b'0' + digit as u8));
                }
            }
            out
        }

        /// A JSON number, leading zeros aside.
        fn number(&mut self) -> String {
            let mut out = self.one_of(&["", "-"]).to_owned();
            out.push_str(&self.digits());
            if self.below(2) == 0 {
                out.push('.');
                out.push_str(&self.digits());
            }
            if self.below(2) == 0 {
                out.push_str(self.one_of(&["e", "E", "e+", "e-"]));
                out.push_str(self.one_of(&[
                    "0",
                    "1",
                    "3",
                    "0000002",
                    "1000",
                    "4000",
                    "1000000000",
                    "9223372036854775807",
                    "9223372036854775808",
                    "9223372036854775809",
                    "99999999999999999999",
                    "999999999999999999999999999999999999999999",
                ]));
            }
            out
        }
    }

    const AWKWARD: &[&str] = &[
        "0",
        "-0",
        "0.000",
        "-0.0e5",
        "0e1000000000",
        "0e99999999999999999999",
        "1",
        "1.0",
        "100e-2",
        "0.01e2",
        "10e-1",
        "-1",
        "15e-1",
        "1.5",
        "1.50",
        "-1.5",
        "100",
        "1e2",
        "1E+2",
        "1e-2",
        "1e1000000000",
        "10e999999999",
        "1e-1000000000",
        "0.1e-999999999",
        "1e9223372036854775807",
        "10e9223372036854775806",
        "10e9223372036854775807",
        "1e9223372036854775808",
        "1e9223372036854775809",
        "1e-9223372036854775807",
        "1e99999999999999999999",
    ];

    fn numbers() -> Vec<String> {
        let mut choices = Choices(1);
        let mut out: Vec<String> = AWKWARD.iter().map(|text| (*text).to_owned()).collect();
        for _ in 0..600 {
            let number = choices.number();
            // The same value spelled another way, when it has no exponent.
            if !number.contains(['e', 'E']) {
                out.push(format!("{number}e0"));
                if !number.contains('.') {
                    out.push(format!("{number}00e-2"));
                }
            }
            out.push(number);
        }
        out
    }

    /// What `text.parse()` holds or says, digit for digit and scale for scale.
    fn read(
        result: Result<DecimalValue, bigdecimal::ParseBigDecimalError>,
    ) -> Result<(bigdecimal::num_bigint::BigInt, i64), String> {
        result
            .map(DecimalValue::into_bigint_and_exponent)
            .map_err(|error| error.to_string())
    }

    #[test]
    fn parsing_matches_the_library() {
        let mut texts = numbers();
        let long = "7".repeat(3_000);
        texts.extend([
            format!("+{long}"),
            format!("{long}_1"),
            format!(".{long}"),
            format!("{long}."),
            format!("{long}..1"),
            format!("{long}a"),
            format!("{long}e"),
            format!("{long}e1.5"),
            format!("-{long}e-9223372036854775808"),
            format!("-0.{}", "0".repeat(3_000)),
            format!("1{}", "0".repeat(100_000)),
        ]);
        for text in &texts {
            assert_eq!(
                read(parse(text)),
                read(text.parse()),
                "{} bytes: {:.80}",
                text.len(),
                text
            );
        }
    }

    /// The spelling uniqueness compared before: the library's own.
    fn normalized(text: &str) -> String {
        text.parse::<DecimalValue>()
            .map_or_else(|_| text.to_owned(), |value| value.normalized().to_string())
    }

    #[test]
    fn canonical_text_is_equal_exactly_when_the_values_are() {
        // At the bottom of `i64` the library's own normalization overflows.
        let overflows = |text: &str| {
            text.parse::<DecimalValue>()
                .is_ok_and(|value| value.fractional_digit_count() < i64::MIN + 100_000)
        };
        let texts: Vec<String> = numbers()
            .into_iter()
            .filter(|text| !overflows(text))
            .collect();
        let spellings: Vec<(String, String)> = texts
            .iter()
            .map(|text| {
                let new = canonical(text);
                if let Some(new) = &new {
                    assert!(new.parse::<serde_json::Number>().is_ok(), "{new:.80}");
                }
                (normalized(text), new.unwrap_or_else(|| text.clone()))
            })
            .collect();
        let mut old_to_new = std::collections::HashMap::new();
        let mut new_to_old = std::collections::HashMap::new();
        for ((old, new), text) in spellings.iter().zip(&texts) {
            assert_eq!(*old_to_new.entry(old).or_insert(new), new, "{text:.80}");
            assert_eq!(*new_to_old.entry(new).or_insert(old), old, "{text:.80}");
        }
        assert!(old_to_new.len() < texts.len(), "some values are equal");
    }

    #[test]
    fn comparing_matches_the_library() {
        let values: Vec<DecimalValue> = numbers()
            .iter()
            .filter_map(|text| text.parse().ok())
            .collect();
        let mut choices = Choices(2);
        for a in &values {
            let mut near = vec![a.clone(), -a.clone()];
            // Rescaling writes the zeros out: only for a modest scale.
            if a.fractional_digit_count().unsigned_abs() < 100_000 {
                near.push(a.with_scale(a.fractional_digit_count() + 3));
            }
            let others = (0..12).map(|_| &values[choices.below(values.len())]);
            for b in others.chain(&near) {
                let scales = (a.fractional_digit_count(), b.fractional_digit_count());
                assert_eq!(compare(a, b), a.cmp(b), "scales {scales:?}");
                assert_eq!(compare(b, a), b.cmp(a), "scales {scales:?}");
            }
        }
    }

    /// Values either side of each other's bit length, where the shortcut by
    /// size must give way to the exact comparison.
    #[test]
    fn long_values_of_near_size_compare_like_the_library() {
        let mut choices = Choices(3);
        let long = |choices: &mut Choices| {
            let mut text = format!("{}", 1 + choices.below(9));
            for _ in 0..1_500 + choices.below(20) {
                text.push(char::from(b'0' + choices.below(10) as u8));
            }
            text.push_str(&format!("e-{}", 1_490 + choices.below(40)));
            text.parse::<DecimalValue>().unwrap()
        };
        for _ in 0..300 {
            let (a, b) = (long(&mut choices), long(&mut choices));
            assert_eq!(compare(&a, &b), a.cmp(&b));
            assert_eq!(compare(&-a.clone(), &-b.clone()), b.cmp(&a));
        }
    }

    #[test]
    fn long_values_next_to_a_bound_compare_exactly() {
        let bound: DecimalValue = "1".parse().unwrap();
        for (text, order) in [
            (format!("0.{}", "9".repeat(5_000)), std::cmp::Ordering::Less),
            (
                format!("1.{}", "0".repeat(5_000)),
                std::cmp::Ordering::Equal,
            ),
            (
                format!("1.{}1", "0".repeat(5_000)),
                std::cmp::Ordering::Greater,
            ),
            (
                format!("1{}e-5000", "0".repeat(5_000)),
                std::cmp::Ordering::Equal,
            ),
        ] {
            let value = parse(&text).unwrap();
            assert_eq!(compare(&value, &bound), order);
            assert_eq!(compare(&bound, &value), order.reverse());
            assert_eq!(compare(&-value, &-bound.clone()), order.reverse());
        }
    }
}
