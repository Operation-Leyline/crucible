#[cfg(feature = "all-clients")]
#[path = "common/clients.rs"]
mod clients;
mod common;

#[cfg(feature = "all-clients")]
#[test]
fn native_generators_expose_clearing_only_on_clearable_members() {
    let service = common::load("clearable");
    for (language, client) in clients::clients() {
        let clear = match language {
            "ruby" => "pass nil to clear it",
            "php" => "pass null to clear",
            "dart" => "clearDescription()",
            "swift" => "clearDescription()",
            "c" => "Clears this input member by sending explicit JSON null.",
            "cpp" => "clear_description()",
            "r" => "pass NULL to clear",
            _ => continue,
        };
        let files = client.emit(&service).unwrap();
        let occurrences: usize = files
            .iter()
            .map(|file| file.contents.matches(clear).count())
            .sum();
        assert_eq!(
            occurrences, 2,
            "{language}: one clear affordance per marked member"
        );
    }
}

#[cfg(feature = "all-clients")]
#[test]
fn clear_methods_keep_existing_model_member_names() {
    let service = common::load_with("clearable", |package| {
        for file in &mut package.files {
            file.text = file
                .text
                .replace("other?: string", "clearDescription?: string");
        }
    });
    for (language, client) in clients::clients() {
        let renamed = match language {
            "dart" | "swift" => "clearDescription2()",
            "cpp" => "clear_description2()",
            _ => continue,
        };
        assert!(
            client
                .emit(&service)
                .unwrap()
                .iter()
                .any(|file| file.contents.contains(renamed)),
            "{language}: the clear method needs a suffix"
        );
    }
}

#[test]
fn bundled_schema_marks_only_clearable_json_payloads() {
    let service = common::load_with("clearable-json-payload", |package| {
        for file in &mut package.files {
            file.text = file.text.replace(
                "@payload clearable value?: document",
                "@payload value?: document",
            );
        }
    });
    let schema = crucible_codegen_common::schema(&service, str::to_owned);
    let operations = &schema["operations"];
    assert!(
        operations["SetDocument"]["request"]
            .get("clearablePayload")
            .is_none()
    );
    for operation in ["SetStructure", "SetUnion"] {
        assert_eq!(operations[operation]["request"]["clearablePayload"], true);
    }
}
