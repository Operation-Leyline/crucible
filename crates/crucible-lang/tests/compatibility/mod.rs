use crucible_policy::Finding;

/// `model` with `from` replaced by `to`, which must occur.
pub fn edit(model: &str, from: &str, to: &str) -> String {
    assert!(model.contains(from), "no {from:?} in the model");
    model.replacen(from, to, 1)
}

#[track_caller]
pub fn none_of(findings: &[Finding], rules: &[&str]) {
    let found: Vec<&Finding> = findings
        .iter()
        .filter(|f| rules.contains(&f.rule.as_str()))
        .collect();
    assert!(found.is_empty(), "{found:#?}");
}
