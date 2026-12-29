use super::{BuildError, Builder, Crucible, JsonProtocol, Operations, Unversioned};
use crate::__generated::service_info;
use crate::operation::ServiceInfo;
use std::sync::Arc;

const DEFAULT: ServiceInfo = service_info(
    "test#Service",
    "v1",
    None,
    &[],
    &[],
    |_| None,
    None,
    None,
    None,
);
static OLDEST: ServiceInfo = DEFAULT.with_version_header("Acme-Version");
static REQUIRED: ServiceInfo = DEFAULT
    .with_version_header("Acme-Version")
    .with_unversioned_required();
static INVALID: ServiceInfo = DEFAULT.with_version_header("bad header");

fn builder(info: &'static ServiceInfo) -> Builder {
    Crucible::builder(Operations::builder(info).build().unwrap())
        .protocol(JsonProtocol)
        .on_rejection(|_| unreachable!("no requests in builder tests"))
}

#[test]
fn model_oldest_is_the_default() {
    let service = builder(&OLDEST).build().unwrap();
    assert!(matches!(service.inner.unversioned, Unversioned::Oldest));
}

#[test]
fn model_required_is_the_default() {
    let service = builder(&REQUIRED).build().unwrap();
    assert!(matches!(service.inner.unversioned, Unversioned::Required));
}

#[test]
fn an_explicit_required_override_agrees_with_the_model() {
    assert!(
        builder(&REQUIRED)
            .api_version(Unversioned::Required)
            .build()
            .is_ok()
    );
}

#[test]
fn an_explicit_oldest_override_cannot_weaken_required() {
    assert!(matches!(
        builder(&REQUIRED).api_version(Unversioned::Oldest).build(),
        Err(BuildError::UnversionedRequired)
    ));
}

#[test]
fn an_explicit_resolver_cannot_weaken_required() {
    assert!(matches!(
        builder(&REQUIRED)
            .api_version(Unversioned::Resolve(Arc::new(|_| None)))
            .build(),
        Err(BuildError::UnversionedRequired)
    ));
}

#[test]
fn an_oldest_model_allows_an_explicit_required_override() {
    let service = builder(&OLDEST)
        .api_version(Unversioned::Required)
        .build()
        .unwrap();
    assert!(matches!(service.inner.unversioned, Unversioned::Required));
}

#[test]
fn the_header_is_parsed_once_at_build() {
    let service = builder(&OLDEST).build().unwrap();
    assert_eq!(service.inner.version_header.as_str(), "acme-version");
    assert_eq!(service.inner.version_vary, "acme-version");
}

#[test]
fn an_invalid_header_is_a_build_error() {
    assert!(matches!(
        builder(&INVALID).build(),
        Err(BuildError::InvalidVersionHeader)
    ));
}
