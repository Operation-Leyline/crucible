#![cfg(feature = "all-outputs")]

use crucible_codegen::{Audience, Generator};
use serde_json::{Value, json};

#[path = "common/clients.rs"]
mod clients;
mod common;

#[test]
fn every_sdk_keeps_public_operations_on_resources_with_internal_lifecycle() {
    let service = common::load("internal-resource-lifecycle");
    for (language, client) in clients::clients() {
        let external = client
            .surface(&service, Audience::External)
            .unwrap_or_else(|error| panic!("{language}: {error}"));
        assert_eq!(
            external
                .operations
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            [
                "example.lifecycle#GetBook",
                "example.lifecycle#GetShelfStatus"
            ],
            "{language}"
        );
        let internal = client
            .surface(&service, Audience::Internal)
            .unwrap_or_else(|error| panic!("{language}: {error}"));
        assert_eq!(
            internal.operations.len(),
            service.operations.len(),
            "{language}"
        );
    }
}

#[test]
fn the_external_reference_preserves_the_resource_hierarchy() {
    let service = common::load("internal-resource-lifecycle");
    let files = Generator::Docs.emit(&service).unwrap();
    let describe = files
        .iter()
        .find(|file| file.path == "describe.json")
        .unwrap();
    let describe: Value = serde_json::from_str(&describe.contents).unwrap();
    assert_eq!(
        describe["navigation"],
        json!([
            {"resource": "example.lifecycle#Shelf", "level": 0, "operations": ["example.lifecycle#GetShelfStatus"]},
            {"resource": "example.lifecycle#Book", "level": 1, "operations": ["example.lifecycle#GetBook"]}
        ])
    );
    let book = &describe["resources"]["example.lifecycle#Book"];
    assert_eq!(book["identifiers"]["shelfId"], "example.lifecycle#ShelfId");
    assert_eq!(book["lifecycle"]["read"], "example.lifecycle#GetBook");
    assert_eq!(book["lifecycle"]["put"], Value::Null);
}

#[test]
fn the_external_openapi_keeps_child_paths_and_omits_internal_methods() {
    let service = common::load("internal-resource-lifecycle");
    let files = Generator::OpenApi(Default::default())
        .emit(&service)
        .unwrap();
    let openapi: Value = serde_json::from_str(&files[0].contents).unwrap();
    let paths = openapi["paths"].as_object().unwrap();
    assert_eq!(paths.len(), 2);
    let book = &paths["/shelves/{shelfId}/books/{bookId}"];
    assert_eq!(book["get"]["operationId"], "GetBook");
    assert_eq!(book["get"]["parameters"][0]["name"], "shelfId");
    assert!(book.get("put").is_none());
    assert!(book.get("delete").is_none());
    assert_eq!(
        paths["/shelves/{shelfId}/status"]["get"]["operationId"],
        "GetShelfStatus"
    );
}
