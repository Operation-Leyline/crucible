//! Command spelling uses the same word boundaries as the Rust SDK.

pub(crate) use crucible_codegen_rust::snake;

pub(crate) fn kebab(name: &str) -> String {
    snake(name).replace('_', "-")
}

pub(crate) fn function(name: &str) -> String {
    let name = snake(name);
    match name.as_str() {
        "self" | "super" | "crate" => format!("{name}_"),
        _ if name.starts_with(|c: char| c.is_ascii_digit()) => format!("_{name}"),
        // Raw identifiers also work for ordinary non-keyword names.
        _ => format!("r#{name}"),
    }
}

pub(crate) fn client(name: &str) -> String {
    let mut name: String = snake(name)
        .split('_')
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map_or(String::new(), |first| {
                first.to_ascii_uppercase().to_string() + chars.as_str()
            })
        })
        .collect();
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
        name.insert(0, 'V');
    }
    if name == "Self" {
        name.push('_');
    }
    format!("{name}Client")
}
