use std::collections::{BTreeMap, BTreeSet};

use crate::Diagnostics;
use crate::ir::{Segment, Service, Shape};

pub(super) fn validate(service: &Service, diagnostics: &mut Diagnostics) {
    let mut ids = BTreeSet::new();
    let mut paths = BTreeMap::new();
    for channel in &service.channels {
        if !ids.insert(&channel.id) {
            diagnostics.push(&channel.id, "channel is declared twice");
        }
        let path_site = channel.id.with_member("path");
        let path = channel.path.as_str();
        if !static_path(path) {
            diagnostics.push(&path_site, "a channel path must be an absolute literal URI path with no empty or dot segments, percent escapes, query, fragment or labels");
        }
        if let Some(previous) = paths.insert(path, &channel.id) {
            diagnostics.push(
                &path_site,
                format!("channel path conflicts with {previous}"),
            );
        }
        let segments = path.split('/').filter(|segment| !segment.is_empty());
        for operation in service.operations.iter().filter(|op| op.method == "GET") {
            if operation
                .uri
                .segments
                .iter()
                .map(|segment| match segment {
                    Segment::Literal(value) => Some(value.as_str()),
                    Segment::Label(_) => None,
                })
                .eq(segments.clone().map(Some))
            {
                diagnostics.push(
                    &path_site,
                    format!(
                        "channel path conflicts with HTTP GET route {}",
                        operation.id
                    ),
                );
            }
        }
        for (direction, id) in [
            ("client", &channel.client_message),
            ("server", &channel.server_message),
        ] {
            if !matches!(service.shape(id), Some(Shape::Union(_))) {
                diagnostics.push(
                    &channel.id,
                    format!("channel {direction} message must name a union: {id}"),
                );
            }
        }
        for scheme in &channel.auth {
            if !service.auth_schemes.contains_key(scheme) {
                diagnostics.push(
                    &channel.id,
                    format!("channel names unknown authentication scheme {scheme}"),
                );
            }
        }
    }
}

fn static_path(path: &str) -> bool {
    let Some(segments) = path.strip_prefix('/') else {
        return false;
    };
    segments.is_empty()
        || segments.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@".contains(&b))
        })
}
