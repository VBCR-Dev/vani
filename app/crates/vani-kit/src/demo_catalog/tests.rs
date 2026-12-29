//! Swift's check that its catalog is the Go tool's has no counterpart: this one is read from the same file.

use std::collections::HashSet;

use super::*;

#[test]
fn ids_are_unique_and_point_at_surfaces() {
    let c = DemoCatalog::current();
    let ids: [Vec<&str>; 4] = [
        c.surfaces.iter().map(|s| s.id.as_str()).collect(),
        c.controls.iter().map(|s| s.id.as_str()).collect(),
        c.actions.iter().map(|s| s.id.as_str()).collect(),
        c.anchors.iter().map(|s| s.id.as_str()).collect(),
    ];
    let shape = regex::Regex::new(r"\A[a-z0-9_]+(\.[a-z0-9_]+)*\z").unwrap();
    for ids in &ids {
        assert!(!ids.is_empty());
        assert_eq!(
            ids.len(),
            ids.iter().collect::<HashSet<_>>().len(),
            "{ids:?}"
        );
        for id in ids {
            assert!(shape.is_match(id), "{id}");
        }
    }
    for s in &c.surfaces {
        use DemoCatalogSurfaceKind::*;
        assert_eq!(
            s.kind == Pane,
            s.parent.is_none() && s.kind != Sheet && s.kind != Window,
            "{}",
            s.id
        );
        if let Some(p) = &s.parent {
            assert!(c.surface(p).is_some(), "{}", s.id);
        }
        assert_eq!(c.path(&s.id).last(), Some(&s));
        if s.kind == Section {
            assert!(
                c.anchor(&s.id).is_some(),
                "a section is found by its anchor: {}",
                s.id
            );
        }
    }
    let controls = c.controls.iter().map(|x| (&x.id, &x.surface));
    let actions = c.actions.iter().map(|x| (&x.id, &x.surface));
    let anchors = c.anchors.iter().map(|x| (&x.id, &x.surface));
    for (id, surface) in controls.chain(actions).chain(anchors) {
        assert!(c.surface(surface).is_some(), "{id}");
    }
}
