//! Exact numeric validation for MCP tool schemas under `serde_json/arbitrary_precision`.

#![cfg(feature = "mcp")]

use bigdecimal::BigDecimal;
use crucible_wire::mcp::{ToolDescriptor, ToolRegistry};
use serde_json::{Value, json};
use std::str::FromStr;

static TOOLS: [ToolDescriptor; 1] = [ToolDescriptor::new(
    "Check",
    "Check numeric constraints",
    r##"{
        "type": "object",
        "properties": {
            "int": { "type": "integer" },
            "nullableInt": { "type": ["integer", "null"] },
            "bounded": { "type": "integer", "minimum": -100, "maximum": 100 },
            "exclusive": { "type": "number", "exclusiveMinimum": 0, "exclusiveMaximum": 10 },
            "step": { "type": "number", "multipleOf": 0.1 },
            "exact": { "const": 1 },
            "choice": { "enum": [0, 1, 100, {"nested": 2}] },
            "unique": { "type": "array", "uniqueItems": true },
            "map": { "type": "object", "additionalProperties": { "$ref": "#/$defs/Counter" } },
            "list": { "type": "array", "items": { "$ref": "#/$defs/Counter" } },
            "one": { "oneOf": [
                { "type": "object", "properties": { "a": { "type": "integer", "minimum": 1 } }, "required": ["a"], "additionalProperties": false },
                { "type": "object", "properties": { "b": { "type": "number", "multipleOf": 0.25 } }, "required": ["b"], "additionalProperties": false }
            ] },
            "withDefault": { "type": "integer", "default": 5 },
            "free": {}
        },
        "additionalProperties": false,
        "$defs": {
            "Counter": {
                "type": "object",
                "properties": { "count": { "type": "integer", "minimum": 0, "maximum": 1000 } },
                "additionalProperties": false
            }
        }
    }"##,
)
.with_output_schema(Some(
    r##"{
        "type": "object",
        "properties": {
            "count": { "type": "integer", "minimum": 0, "maximum": 100 },
            "free": {}
        },
        "additionalProperties": false
    }"##,
))];

fn parse(json: &str) -> Value {
    serde_json::from_str(json).unwrap()
}

#[test]
fn numbers_beyond_f64_do_not_panic_and_are_validated_exactly() {
    let registry = ToolRegistry::new(&TOOLS).unwrap();
    // Out-of-f64 integer passes unconstrained integer, fails bounded maximum.
    assert!(
        registry
            .arguments("Check", parse(r#"{"int": 1e309}"#))
            .is_ok()
    );
    let err = registry
        .arguments("Check", parse(r#"{"bounded": 1e309}"#))
        .unwrap_err();
    assert_eq!(err, "/bounded does not satisfy the schema's `maximum`");
    let err = registry
        .arguments("Check", parse(r#"{"bounded": -1e309}"#))
        .unwrap_err();
    assert_eq!(err, "/bounded does not satisfy the schema's `minimum`");

    // Non-integers that round to integers in f64 must be rejected as non-integers.
    let almost_one = format!(r#"{{"int": 1.{}1}}"#, "0".repeat(400));
    let almost_neg_one = format!(r#"{{"int": -1.{}1}}"#, "0".repeat(400));
    for raw in [
        r#"{"int": 1e-325}"#,
        r#"{"int": -1e-325}"#,
        r#"{"int": 1e-999}"#,
        r#"{"int": 1e-1000000000}"#,
        almost_one.as_str(),
        almost_neg_one.as_str(),
        r#"{"int": 9007199254740992.5}"#,
    ] {
        let err = registry.arguments("Check", parse(raw)).unwrap_err();
        assert_eq!(err, "/int does not satisfy the schema's `type`", "{raw}");
    }

    // Integral spellings remain accepted, including huge exponents without expansion.
    for raw in [
        r#"{"int": 0}"#,
        r#"{"int": -0.0}"#,
        r#"{"int": 0e-1000000000}"#,
        r#"{"int": 1.0}"#,
        r#"{"int": 1e2}"#,
        r#"{"int": 100e-2}"#,
        r#"{"int": 1e309}"#,
        r#"{"int": 1e1000000000}"#,
        r#"{"int": -1e1000000000}"#,
        r#"{"int": 1e99999999999999999999999999999}"#,
        r#"{"nullableInt": 100e-2}"#,
        r#"{"nullableInt": null}"#,
    ] {
        assert!(registry.arguments("Check", parse(raw)).is_ok(), "{raw}");
    }
    assert_eq!(
        registry
            .arguments("Check", parse(r#"{"nullableInt": 1e-325}"#))
            .unwrap_err(),
        "/nullableInt does not satisfy the schema's `type`"
    );

    // Const, enum, multipleOf, exclusive bounds, uniqueItems, nested containers, free-form document.
    assert_eq!(
        registry
            .arguments("Check", parse(r#"{"exact": 1e309}"#))
            .unwrap_err(),
        "/exact does not satisfy the schema's `const`"
    );
    assert!(
        registry
            .arguments("Check", parse(r#"{"exact": 100e-2}"#))
            .is_ok()
    );
    assert_eq!(
        registry
            .arguments(
                "Check",
                parse(&format!(r#"{{"exact": 1.{}1}}"#, "0".repeat(40)))
            )
            .unwrap_err(),
        "/exact does not satisfy the schema's `const`"
    );
    assert_eq!(
        registry
            .arguments("Check", parse(r#"{"choice": 1e309}"#))
            .unwrap_err(),
        "/choice does not satisfy the schema's `enum`"
    );
    assert_eq!(
        registry
            .arguments("Check", parse(r#"{"choice": 1e-325}"#))
            .unwrap_err(),
        "/choice does not satisfy the schema's `enum`"
    );
    assert!(
        registry
            .arguments("Check", parse(r#"{"choice": 1e2}"#))
            .is_ok()
    );
    assert!(
        registry
            .arguments("Check", parse(r#"{"choice": {"nested": 2.0}}"#))
            .is_ok()
    );
    assert_eq!(
        registry
            .arguments("Check", parse(r#"{"step": 1e-325}"#))
            .unwrap_err(),
        "/step does not satisfy the schema's `multipleOf`"
    );
    assert!(
        registry
            .arguments("Check", parse(r#"{"step": 0.3}"#))
            .is_ok()
    );
    assert!(
        registry
            .arguments("Check", parse(r#"{"step": 1e1000000000}"#))
            .is_ok()
    );
    assert!(
        registry
            .arguments("Check", parse(r#"{"exclusive": 1e-325}"#))
            .is_ok()
    );
    assert_eq!(
        registry
            .arguments("Check", parse(r#"{"exclusive": -1e-325}"#))
            .unwrap_err(),
        "/exclusive does not satisfy the schema's `exclusiveMinimum`"
    );
    assert_eq!(
        registry
            .arguments("Check", parse(r#"{"exclusive": 1e309}"#))
            .unwrap_err(),
        "/exclusive does not satisfy the schema's `exclusiveMaximum`"
    );

    // Nested map, array, oneOf, default, free-form document.
    assert_eq!(
        registry
            .arguments("Check", parse(r#"{"map": {"secret": {"count": 1e309}}}"#))
            .unwrap_err(),
        "/map/[key]/count does not satisfy the schema's `maximum`"
    );
    assert_eq!(
        registry
            .arguments("Check", parse(r#"{"list": [{"count": 1e-325}]}"#))
            .unwrap_err(),
        "/list/0/count does not satisfy the schema's `type`"
    );
    assert_eq!(
        registry
            .arguments("Check", parse(r#"{"one": {"a": 1e-325}}"#))
            .unwrap_err(),
        "/one does not satisfy the schema's `oneOf`"
    );
    assert!(
        registry
            .arguments("Check", parse(r#"{"one": {"b": 1e1000000000}}"#))
            .is_ok()
    );
    assert_eq!(
        registry
            .arguments("Check", parse(r#"{"withDefault": 1e-325}"#))
            .unwrap_err(),
        "/withDefault does not satisfy the schema's `type`"
    );

    // Free-form document preserves out-of-f64 and tiny numbers unchanged.
    for raw in ["1e309", "-1e309", "1e-325", "1e1000000000"] {
        let input = parse(&format!(r#"{{"free": {raw}}}"#));
        let passed = registry.arguments("Check", input.clone()).unwrap();
        assert_eq!(passed["free"], input["free"], "{raw}");
    }

    // Output validation also handles out-of-f64 and tiny numbers without panicking.
    assert_eq!(
        registry
            .output("Check", parse(r#"{"count": 1e309}"#))
            .unwrap_err(),
        "/count does not satisfy the schema's `maximum`"
    );
    assert_eq!(
        registry
            .output("Check", parse(r#"{"count": 1e-325}"#))
            .unwrap_err(),
        "/count does not satisfy the schema's `type`"
    );
    let raw_out = parse(r#"{"count": 100e-1, "free": 1e309}"#);
    let out = registry.output("Check", raw_out.clone()).unwrap();
    assert_eq!(out["free"], raw_out["free"]);
}

#[test]
fn unique_items_uses_exact_equality_below_and_above_hash_threshold() {
    let registry = ToolRegistry::new(&TOOLS).unwrap();
    // Below threshold (<= 15)
    assert!(
        registry
            .arguments(
                "Check",
                parse(r#"{"unique": [0, 1e-325, -1e-325, 1e309, -1e309]}"#)
            )
            .is_ok()
    );
    assert_eq!(
        registry
            .arguments("Check", parse(r#"{"unique": [1e309, 10e308]}"#))
            .unwrap_err(),
        "/unique does not satisfy the schema's `uniqueItems`"
    );
    assert_eq!(
        registry
            .arguments("Check", parse(r#"{"unique": [0, -0.0]}"#))
            .unwrap_err(),
        "/unique does not satisfy the schema's `uniqueItems`"
    );

    // Above threshold (> 15, exercises HashedJson)
    let distinct = r#"{"unique": [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 1e-325, -1e-325, 1e309, -1e309, 1e1000000000]}"#;
    assert!(registry.arguments("Check", parse(distinct)).is_ok());

    for dup in [
        r#"{"unique": [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 100e-2]}"#,
        r#"{"unique": [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, -0.0]}"#,
        r#"{"unique": [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 1e309, 10e308]}"#,
        r#"{"unique": [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 1e1000000000, 10e999999999]}"#,
        r#"{"unique": [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, {"a": 1, "b": 1e309}, {"b": 10e308, "a": 1.0}]}"#,
    ] {
        assert_eq!(
            registry.arguments("Check", parse(dup)).unwrap_err(),
            "/unique does not satisfy the schema's `uniqueItems`",
            "{dup}"
        );
    }
}

#[test]
fn schemas_with_out_of_f64_or_tiny_numbers_compile_without_panicking() {
    let listing = parse(
        r##"{
            "name": "Extreme",
            "description": "Schema with extreme bounds",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bigStep": { "type": "number", "multipleOf": 1e309 },
                    "refStep": { "$ref": "#/$defs/BigStep" },
                    "tinyStep": { "type": "number", "multipleOf": 1e-325 },
                    "bigMin": { "type": "number", "minimum": 1e309 },
                    "bigDefault": { "type": "integer", "default": 1e309 },
                    "constObj": { "const": { "multipleOf": 1e309 } }
                },
                "$defs": {
                    "BigStep": { "type": "number", "multipleOf": 1e309 }
                }
            }
        }"##,
    );
    let registry = ToolRegistry::from_entries([Ok(((), listing, false))]).unwrap();
    assert!(
        registry
            .arguments("Extreme", parse(r#"{"bigStep": 2e309}"#))
            .is_ok()
    );
    assert!(
        registry
            .arguments("Extreme", parse(r#"{"refStep": 2e309}"#))
            .is_ok()
    );
    assert_eq!(
        registry
            .arguments("Extreme", parse(r#"{"refStep": 1e308}"#))
            .unwrap_err(),
        "/refStep does not satisfy the schema's `multipleOf`"
    );
    assert!(
        registry
            .arguments("Extreme", parse(r#"{"constObj": {"multipleOf": 1e309}}"#))
            .is_ok()
    );
    assert_eq!(
        registry
            .arguments("Extreme", parse(r#"{"constObj": {"multipleOf": 1}}"#))
            .unwrap_err(),
        "/constObj does not satisfy the schema's `const`"
    );
    assert_eq!(
        registry
            .arguments("Extreme", parse(r#"{"bigStep": 1e308}"#))
            .unwrap_err(),
        "/bigStep does not satisfy the schema's `multipleOf`"
    );
    assert!(
        registry
            .arguments("Extreme", parse(r#"{"tinyStep": 5e-325}"#))
            .is_ok()
    );
    assert_eq!(
        registry
            .arguments("Extreme", parse(r#"{"tinyStep": 5e-326}"#))
            .unwrap_err(),
        "/tinyStep does not satisfy the schema's `multipleOf`"
    );
    assert!(
        registry
            .arguments("Extreme", parse(r#"{"bigMin": 1e309}"#))
            .is_ok()
    );
    assert_eq!(
        registry
            .arguments("Extreme", parse(r#"{"bigMin": 1e308}"#))
            .unwrap_err(),
        "/bigMin does not satisfy the schema's `minimum`"
    );
    assert!(
        registry
            .arguments("Extreme", parse(r#"{"bigDefault": 1e309}"#))
            .is_ok()
    );

    // Invalid schemas with extreme numbers are still rejected at compile time.
    for bad in [
        r#"{"name":"Bad","description":"","inputSchema":{"type":"object","properties":{"x":{"multipleOf":-1e309}}}}"#,
        r#"{"name":"Bad","description":"","inputSchema":{"type":"object","properties":{"x":{"multipleOf":-1e-325}}}}"#,
        r#"{"name":"Bad","description":"","inputSchema":{"type":"object","properties":{"x":{"minLength":1e-325}}}}"#,
    ] {
        assert!(
            ToolRegistry::from_entries([Ok(((), parse(bad), false))]).is_err(),
            "{bad}"
        );
    }
}

/// Independent exact-decimal oracle using `bigdecimal::BigDecimal` (within reasonable
/// exponent range where `BigDecimal::is_integer()` and exact division are cheap).
fn oracle_is_integer(d: &BigDecimal) -> bool {
    d.is_integer()
}

fn oracle_is_multiple_of(value: &BigDecimal, divisor: &BigDecimal) -> bool {
    // Exact check: `value = a * 10^-sa`, `divisor = b * 10^-sb`.
    // `value / divisor` is an integer iff `(a * 10^max(0, sb - sa)) % (b * 10^max(0, sa - sb)) == 0`.
    let (a, sa) = value.as_bigint_and_scale();
    let (b, sb) = divisor.as_bigint_and_scale();
    let a = a.into_owned();
    let b = b.into_owned();
    if a == bigdecimal::num_bigint::BigInt::ZERO {
        return true;
    }
    let ten = bigdecimal::num_bigint::BigInt::from(10);
    let num = if sb > sa {
        a * ten.pow(u32::try_from(sb - sa).unwrap())
    } else {
        a
    };
    let den = if sa > sb {
        b * ten.pow(u32::try_from(sa - sb).unwrap())
    } else {
        b
    };
    (&num % &den) == bigdecimal::num_bigint::BigInt::ZERO
}

fn number_table() -> Vec<String> {
    let mut numbers: Vec<String> = [
        "0",
        "-0",
        "0.0",
        "-0.0",
        "0.00000",
        "0e0",
        "0e100",
        "0e-100",
        "1",
        "-1",
        "1.0",
        "-1.0",
        "1.000",
        "1e0",
        "1e+0",
        "1e-0",
        "10e-1",
        "100e-2",
        "0.1e1",
        "0.01e2",
        "0.1",
        "-0.1",
        "0.2",
        "0.3",
        "0.30",
        "0.30000000000000004",
        "0.25",
        "-0.25",
        "0.04",
        "0.08",
        "0.125",
        "0.5",
        "1.5",
        "-1.5",
        "2.5",
        "3",
        "-3",
        "4",
        "6",
        "-6",
        "7",
        "10",
        "12",
        "15",
        "25",
        "100",
        "-100",
        "1e2",
        "-1e2",
        "1.5e2",
        "1.5e1",
        "1.25e2",
        "1.25e1",
        "125e-2",
        "125e-3",
        "125e-1",
        "9007199254740991",
        "9007199254740992",
        "9007199254740992.0",
        "9007199254740992.1",
        "9007199254740992.5",
        "9007199254740993",
        "9007199254740993.0",
        "9007199254740993.1",
        "-9007199254740993",
        "-9007199254740993.1",
        "9223372036854775807",
        "9223372036854775808",
        "-9223372036854775808",
        "-9223372036854775809",
        "18446744073709551615",
        "18446744073709551615.1",
        "18446744073709551616",
        "18446744073709551617",
        "1e-5",
        "1e-10",
        "1e-50",
        "1e-308",
        "5e-324",
        "1e-325",
        "-1e-325",
        "1e-400",
        "-1e-400",
        "1e-999",
        "1e308",
        "1.7976931348623157e308",
        "1.7976931348623159e308",
        "1e309",
        "-1e309",
        "1.5e309",
        "3e309",
        "1e400",
        "-1e400",
        "1.0000000000000000000000000000001",
        "0.9999999999999999999999999999999",
        "-1.0000000000000000000000000000001",
        "-0.9999999999999999999999999999999",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();

    // Generate systematic combinations of signs, mantissas, and exponents (~300+ total numbers).
    for sign in ["", "-"] {
        for mantissa in [
            "1", "2", "3", "4", "5", "6", "7", "8", "12", "15", "25", "100", "1.2", "1.25", "2.5",
            "0.04", "0.08", "0.1", "0.3",
        ] {
            for exp in [-4, -2, -1, 0, 1, 2, 4, 20, 310] {
                numbers.push(format!("{sign}{mantissa}e{exp}"));
            }
        }
    }
    numbers
}

#[test]
fn validator_matches_exact_decimal_oracle_across_number_table() {
    let numbers = number_table();
    assert!(
        numbers.len() >= 300,
        "expected >= 300 test numbers, got {}",
        numbers.len()
    );
    let parsed: Vec<(String, BigDecimal)> = numbers
        .into_iter()
        .map(|raw| {
            let dec = BigDecimal::from_str(&raw).unwrap();
            (raw, dec)
        })
        .collect();

    // 1. type: integer
    let int_reg = ToolRegistry::from_entries([Ok((
        (),
        json!({"name": "T", "description": "", "inputSchema": {"type": "object", "properties": {"v": {"type": "integer"}}}}),
        false,
    ))])
    .unwrap();
    for (raw, dec) in &parsed {
        let got = int_reg
            .arguments("T", parse(&format!(r#"{{"v": {raw}}}"#)))
            .is_ok();
        assert_eq!(got, oracle_is_integer(dec), "integer mismatch for {raw}");
    }

    // 2. minimum / maximum / exclusiveMinimum / exclusiveMaximum
    for bound_raw in [
        "-1e309",
        "-9223372036854775808",
        "-1",
        "0",
        "0.1",
        "1",
        "9007199254740993",
        "1e309",
    ] {
        let bound_dec = BigDecimal::from_str(bound_raw).unwrap();
        let make_reg = |kw: &str| {
            let listing = parse(&format!(
                r#"{{"name":"T","description":"","inputSchema":{{"type":"object","properties":{{"v":{{"{kw}":{bound_raw}}}}}}}}}"#
            ));
            ToolRegistry::from_entries([Ok(((), listing, false))]).unwrap()
        };
        let min_reg = make_reg("minimum");
        let max_reg = make_reg("maximum");
        let emin_reg = make_reg("exclusiveMinimum");
        let emax_reg = make_reg("exclusiveMaximum");
        for (raw, dec) in &parsed {
            let arg = parse(&format!(r#"{{"v": {raw}}}"#));
            assert_eq!(
                min_reg.arguments("T", arg.clone()).is_ok(),
                dec >= &bound_dec,
                "minimum {bound_raw} vs {raw}"
            );
            assert_eq!(
                max_reg.arguments("T", arg.clone()).is_ok(),
                dec <= &bound_dec,
                "maximum {bound_raw} vs {raw}"
            );
            assert_eq!(
                emin_reg.arguments("T", arg.clone()).is_ok(),
                dec > &bound_dec,
                "exclusiveMinimum {bound_raw} vs {raw}"
            );
            assert_eq!(
                emax_reg.arguments("T", arg).is_ok(),
                dec < &bound_dec,
                "exclusiveMaximum {bound_raw} vs {raw}"
            );
        }
    }

    // 3. multipleOf
    for div_raw in [
        "0.04", "0.08", "0.1", "0.25", "1", "1.5", "2", "3", "7", "10",
    ] {
        let div_dec = BigDecimal::from_str(div_raw).unwrap();
        let listing = parse(&format!(
            r#"{{"name":"T","description":"","inputSchema":{{"type":"object","properties":{{"v":{{"multipleOf":{div_raw}}}}}}}}}"#
        ));
        let reg = ToolRegistry::from_entries([Ok(((), listing, false))]).unwrap();
        for (raw, dec) in &parsed {
            let got = reg
                .arguments("T", parse(&format!(r#"{{"v": {raw}}}"#)))
                .is_ok();
            let want = oracle_is_multiple_of(dec, &div_dec);
            assert_eq!(got, want, "multipleOf {div_raw} vs {raw}");
        }
    }

    // 4. const / enum
    for target_raw in ["0", "1", "0.1", "9007199254740993", "1e309"] {
        let target_dec = BigDecimal::from_str(target_raw).unwrap();
        let const_listing = parse(&format!(
            r#"{{"name":"T","description":"","inputSchema":{{"type":"object","properties":{{"v":{{"const":{target_raw}}}}}}}}}"#
        ));
        let enum_listing = parse(&format!(
            r#"{{"name":"T","description":"","inputSchema":{{"type":"object","properties":{{"v":{{"enum":[{target_raw}]}}}}}}}}"#
        ));
        let const_reg = ToolRegistry::from_entries([Ok(((), const_listing, false))]).unwrap();
        let enum_reg = ToolRegistry::from_entries([Ok(((), enum_listing, false))]).unwrap();
        for (raw, dec) in &parsed {
            let arg = parse(&format!(r#"{{"v": {raw}}}"#));
            let want = dec == &target_dec;
            assert_eq!(
                const_reg.arguments("T", arg.clone()).is_ok(),
                want,
                "const {target_raw} vs {raw}"
            );
            assert_eq!(
                enum_reg.arguments("T", arg).is_ok(),
                want,
                "enum {target_raw} vs {raw}"
            );
        }
    }
}

#[test]
fn huge_digit_exponents_stay_linear_and_exact() {
    let registry = ToolRegistry::new(&TOOLS).unwrap();
    let big_exp = format!("1{}", "0".repeat(200_000));
    let near_big_exp = format!("1{}5", "0".repeat(199_999));

    let pos_huge = format!("1e{big_exp}");
    let neg_huge = format!("1e-{big_exp}");
    let pos_near = format!("1e{near_big_exp}");

    // `type: integer`, `minimum`/`maximum`, `multipleOf`, `const`, `enum`, `uniqueItems`
    // all handle a 200,000-digit exponent in linear time without quadratic BigInt parsing.
    assert!(
        registry
            .arguments("Check", parse(&format!(r#"{{"int": {pos_huge}}}"#)))
            .is_ok()
    );
    assert_eq!(
        registry
            .arguments("Check", parse(&format!(r#"{{"int": {neg_huge}}}"#)))
            .unwrap_err(),
        "/int does not satisfy the schema's `type`"
    );
    assert_eq!(
        registry
            .arguments("Check", parse(&format!(r#"{{"bounded": {pos_huge}}}"#)))
            .unwrap_err(),
        "/bounded does not satisfy the schema's `maximum`"
    );
    assert!(
        registry
            .arguments("Check", parse(&format!(r#"{{"step": {pos_huge}}}"#)))
            .is_ok()
    );
    assert_eq!(
        registry
            .arguments("Check", parse(&format!(r#"{{"choice": {pos_huge}}}"#)))
            .unwrap_err(),
        "/choice does not satisfy the schema's `enum`"
    );

    // Exact ordering and bounded subtraction across two 200,000-digit exponents.
    let listing = parse(&format!(
        r#"{{"name":"Huge","description":"","inputSchema":{{"type":"object","properties":{{"v":{{"minimum":{pos_huge},"multipleOf":4e{big_exp}}}}}}}}}"#
    ));
    let huge_reg = ToolRegistry::from_entries([Ok(((), listing, false))]).unwrap();
    assert!(
        huge_reg
            .arguments("Huge", parse(&format!(r#"{{"v": {pos_near}}}"#)))
            .is_ok()
    );
    assert_eq!(
        huge_reg
            .arguments("Huge", parse(&format!(r#"{{"v": 2e{big_exp}}}"#)))
            .unwrap_err(),
        "/v does not satisfy the schema's `multipleOf`"
    );
    assert!(
        huge_reg
            .arguments("Huge", parse(&format!(r#"{{"v": 4e{big_exp}}}"#)))
            .is_ok()
    );

    // Non-zero mantissa shifts on >i128 exponents exercise `add_mag` and `sub_mag_u128`.
    let e40 = "10000000000000000000000000000000000000000";
    let e40_plus1 = "10000000000000000000000000000000000000001";
    let e40_minus1 = "9999999999999999999999999999999999999999";
    assert_eq!(
        registry
            .arguments(
                "Check",
                parse(&format!(r#"{{"unique": [10e{e40}, 1e{e40_plus1}]}}"#))
            )
            .unwrap_err(),
        "/unique does not satisfy the schema's `uniqueItems`"
    );
    assert_eq!(
        registry
            .arguments(
                "Check",
                parse(&format!(r#"{{"unique": [0.1e{e40}, 1e{e40_minus1}]}}"#))
            )
            .unwrap_err(),
        "/unique does not satisfy the schema's `uniqueItems`"
    );
    assert!(
        registry
            .arguments("Check", parse(&format!(r#"{{"exclusive": 1e-{e40}}}"#)))
            .is_ok()
    );
    assert_eq!(
        registry
            .arguments("Check", parse(&format!(r#"{{"exclusive": -1e-{e40}}}"#)))
            .unwrap_err(),
        "/exclusive does not satisfy the schema's `exclusiveMinimum`"
    );
}

#[test]
fn nested_combinator_and_dependency_schemas_with_extreme_multiple_of_compile() {
    let listing = parse(
        r#"{
            "name": "NestedExtreme",
            "description": "",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "opt": { "anyOf": [{ "type": "number", "multipleOf": 1e309 }, { "type": "null" }] },
                    "arr": { "type": "array", "items": { "type": "number", "multipleOf": 1e309 } },
                    "map": { "type": "object", "additionalProperties": { "type": "number", "multipleOf": 1e309 } },
                    "trigger": { "type": "boolean" }
                },
                "dependencies": {
                    "trigger": { "properties": { "dep": { "type": "number", "multipleOf": 1e309 } } }
                }
            }
        }"#,
    );
    let reg = ToolRegistry::from_entries([Ok(((), listing, false))]).unwrap();
    assert!(
        reg.arguments(
            "NestedExtreme",
            parse(r#"{"opt": 2e309, "arr": [1e309], "map": {"a": 3e309}, "trigger": true, "dep": 4e309}"#)
        )
        .is_ok()
    );
    assert_eq!(
        reg.arguments("NestedExtreme", parse(r#"{"opt": 1e308}"#))
            .unwrap_err(),
        "/opt does not satisfy the schema's `anyOf`"
    );
    assert_eq!(
        reg.arguments("NestedExtreme", parse(r#"{"arr": [1e308]}"#))
            .unwrap_err(),
        "/arr/0 does not satisfy the schema's `multipleOf`"
    );
    assert_eq!(
        reg.arguments("NestedExtreme", parse(r#"{"map": {"k": 1e308}}"#))
            .unwrap_err(),
        "/map/[key] does not satisfy the schema's `multipleOf`"
    );
    assert_eq!(
        reg.arguments("NestedExtreme", parse(r#"{"trigger": true, "dep": 1e308}"#))
            .unwrap_err(),
        "/[key] does not satisfy the schema's `multipleOf`"
    );
}

#[test]
fn internal_multiple_of_key_in_input_schema_cannot_override_multiple_of() {
    // Both without and with another rewritten node in the same schema, a pre-existing
    // NUL-prefixed annotation key must not override the real `multipleOf` divisor.
    for listing in [
        parse(
            r#"{"name":"Spoof1","description":"","inputSchema":{"type":"object","properties":{"v":{"type":"number","multipleOf":3,"\u0000crucible_exact_multiple_of":"1"}}}}"#,
        ),
        parse(
            r#"{"name":"Spoof2","description":"","inputSchema":{"type":"object","properties":{"big":{"type":"number","multipleOf":1e309},"v":{"type":"number","multipleOf":3,"\u0000crucible_exact_multiple_of":"1"}}}}"#,
        ),
    ] {
        let name = listing["name"].as_str().unwrap().to_owned();
        let reg = ToolRegistry::from_entries([Ok(((), listing, false))]).unwrap();
        assert_eq!(
            reg.arguments(&name, parse(r#"{"v": 2}"#)).unwrap_err(),
            "/v does not satisfy the schema's `multipleOf`",
            "{name}"
        );
        assert!(reg.arguments(&name, parse(r#"{"v": 6}"#)).is_ok(), "{name}");
    }
}

static FLOATS: [ToolDescriptor; 1] = [ToolDescriptor::new(
    "Floats",
    "Check float arguments",
    r##"{
        "type": "object",
        "properties": {
            "single": { "type": "number", "format": "float" },
            "double": { "type": "number", "format": "double" },
            "nullable": { "type": ["number", "null"], "format": "double" },
            "optional": { "anyOf": [{ "type": "number", "format": "double" }, { "type": "null" }] },
            "list": { "type": "array", "items": { "type": "number", "format": "double" } },
            "decimal": { "type": "number" }
        },
        "additionalProperties": false
    }"##,
)];

#[test]
fn numbers_too_large_for_a_float_or_double_are_refused() {
    let registry = ToolRegistry::new(&FLOATS).unwrap();
    for (arguments, at) in [
        (r#"{"double": 1e309}"#, "/double"),
        (r#"{"double": -1e309}"#, "/double"),
        (r#"{"double": 1.7976931348623159e308}"#, "/double"),
        (r#"{"nullable": 1e309}"#, "/nullable"),
        (r#"{"list": [1, 1e309]}"#, "/list/1"),
        (r#"{"single": 1e39}"#, "/single"),
        (r#"{"single": -1e39}"#, "/single"),
        (r#"{"single": 1e309}"#, "/single"),
    ] {
        assert_eq!(
            registry.arguments("Floats", parse(arguments)),
            Err(format!("{at} does not satisfy the schema's `format`")),
            "{arguments}"
        );
    }
    // Generated schemas wrap an optional member, whose refusal then names the
    // wrapper, as its other refusals do.
    assert_eq!(
        registry.arguments("Floats", parse(r#"{"optional": 1e309}"#)),
        Err("/optional does not satisfy the schema's `anyOf`".to_owned())
    );
    for arguments in [
        r#"{"optional": 1e308}"#,
        r#"{"optional": null}"#,
        r#"{"double": 1.7976931348623157e308}"#,
        r#"{"double": -1e308}"#,
        r#"{"double": 1e-400}"#,
        r#"{"double": 0e999999999999}"#,
        r#"{"double": 1e39}"#,
        r#"{"single": 3.4028235e38}"#,
        r#"{"single": 1e-50}"#,
        r#"{"nullable": null}"#,
        r#"{"decimal": 1e309}"#,
    ] {
        assert!(
            registry.arguments("Floats", parse(arguments)).is_ok(),
            "{arguments}"
        );
    }
}

#[test]
fn a_custom_tool_reads_its_own_numbers() {
    let listing = json!({"name": "Custom", "inputSchema": {
        "type": "object",
        "properties": { "value": { "type": "number", "format": "double" } }
    }});
    let registry = ToolRegistry::from_entries([Ok(((), listing, false))]).unwrap();
    let arguments = parse(r#"{"value": 1e309}"#);
    assert_eq!(
        registry.arguments("Custom", arguments.clone()),
        Ok(arguments)
    );
}
