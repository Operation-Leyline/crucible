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
        // The first clear method takes the natural name of the method for description3.
        for file in &mut package.files {
            file.text = file.text.replace(
                "other?: string",
                "clearDescription?: string\n        clearDescription2?: string\n        clearable description3?: string\n        clearable titlePresence?: string\n        clearTitle?: string",
            );
        }
    });
    for (language, client) in clients::clients() {
        let expected: &[&str] = match language {
            "dart" => &[
                "clearDescription3()",
                "clearDescription32()",
                "get clearTitlePresence =>",
                "clearTitlePresence2()",
            ],
            "swift" => &[
                "clearDescription3()",
                "clearDescription32()",
                "var `clearTitlePresence`:",
                "clearTitlePresence2()",
            ],
            "cpp" => &["clear_description3()", "clear_description32()"],
            _ => continue,
        };
        let files = client.emit(&service).unwrap();
        for &name in expected {
            assert!(
                files.iter().any(|file| file.contents.contains(name)),
                "{language}: expected {name}"
            );
        }
    }
}

#[cfg(feature = "all-clients")]
#[test]
fn clear_methods_keep_custom_input_type_names() {
    for (language, client) in clients::clients() {
        let (operation, naming, declaration, method) = match language {
            "dart" => (
                "Description",
                "clear{Operation}",
                "class clearDescription ",
                "clearDescription clearDescription2()",
            ),
            "cpp" => (
                "description",
                "clear_{Operation}",
                "struct clear_description {",
                "void clear_description2()",
            ),
            _ => continue,
        };
        let service = common::load_with("clearable", |package| {
            package.naming.input = naming.to_owned();
            for file in &mut package.files {
                file.text = file
                    .text
                    .replace("operations [Update]", &format!("operations [{operation}]"))
                    .replace("operation Update {", &format!("operation {operation} {{"));
            }
        });
        assert!(
            client
                .emit(&service)
                .unwrap()
                .iter()
                .any(|file| file.contents.contains(declaration) && file.contents.contains(method)),
            "{language}: expected {method} in {declaration}"
        );
    }
}

#[cfg(feature = "all-clients")]
#[test]
fn dart_clear_methods_keep_referenced_type_names() {
    let service = common::load_with("clearable", |package| {
        for file in &mut package.files {
            file.text = file
                .text
                .replace("other?: string", "sibling?: clearDescription");
            file.text
                .push_str("\nstructure clearDescription { text: string }\n");
        }
    });
    let (_, dart) = clients::clients()
        .into_iter()
        .find(|(language, _)| *language == "dart")
        .unwrap();
    assert!(dart.emit(&service).unwrap().iter().any(|file| {
        file.contents.contains("clearDescription? get sibling")
            && file.contents.contains("UpdateInput clearDescription2()")
    }));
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

    let service = common::load("clearable");
    let schema = crucible_codegen_common::schema(&service, str::to_owned);
    let request = &schema["operations"]["Update"]["request"];
    assert_eq!(request["body"], serde_json::json!(["description", "other"]));
    assert!(request.get("clearablePayload").is_none());
}
