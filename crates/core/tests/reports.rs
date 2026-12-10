//! The page audit's report, its model summary and the EXR write failure.

use std::sync::atomic::{AtomicU32, Ordering};

use tandoor_core::exr::{ExrError, write_radiance};
use tandoor_core::raster::{
    MARGIN_TEXELS, MarginConflict, ModelAudit, PageAudit, SizeAudit, TriangleOverlap,
    ZeroAreaTriangle,
};

fn overlap(index: u32) -> TriangleOverlap {
    TriangleOverlap {
        first: index,
        second: index + 1,
        first_material: 0,
        second_material: 1,
        texels: 2,
    }
}

fn size(size: u32, charts: u64, models: Vec<ModelAudit>) -> SizeAudit {
    SizeAudit {
        size,
        margin_texels: MARGIN_TEXELS,
        charts,
        sub_texel_shares: None,
        overlaps: Vec::new(),
        margin_conflicts: Vec::new(),
        models,
        worst_margin_texels: None,
    }
}

#[test]
fn the_message_names_each_fault_kind() {
    let margin = PageAudit {
        sizes: vec![SizeAudit {
            margin_conflicts: vec![MarginConflict {
                first_chart: 0,
                second_chart: 1,
                distance: 4,
                first_triangle: 2,
                first_material: 0,
                second_triangle: 3,
                second_material: 1,
            }],
            ..size(64, 2, Vec::new())
        }],
        zero_area: vec![ZeroAreaTriangle {
            triangle: 3,
            material: 1,
        }],
    };
    let message = margin.message();
    assert!(
        message.contains("charts 0 and 1 are 4 texels apart"),
        "{message}"
    );
    assert!(
        message.contains("closer than the 8-texel margin"),
        "{message}"
    );
    assert!(
        message.contains("triangles 2/material 0 and 3/material 1"),
        "{message}"
    );
    assert!(
        message.contains("triangle 3 (material 1) has no light-map area"),
        "{message}"
    );
}

#[test]
fn the_message_stops_after_twelve_faults() {
    let audit = PageAudit {
        sizes: vec![SizeAudit {
            overlaps: (0..13).map(overlap).collect(),
            ..size(64, 1, Vec::new())
        }],
        zero_area: Vec::new(),
    };
    let message = audit.message();
    assert_eq!(message.matches("claim").count(), 12, "{message}");
    assert!(message.contains("1 more fault(s)"), "{message}");
    assert!(!audit.is_clean());
}

#[test]
fn the_audit_reports_the_shipped_density_and_the_coarsest_margin() {
    let shipped_models = vec![ModelAudit {
        mesh: 0,
        name: "floor".to_owned(),
        density: 2.0,
        worst_margin_texels: Some(20.0),
    }];
    let coarse_models = vec![ModelAudit {
        mesh: 0,
        name: "floor".to_owned(),
        density: 0.5,
        worst_margin_texels: Some(9.0),
    }];
    let audit = PageAudit {
        sizes: vec![
            SizeAudit {
                worst_margin_texels: Some(9.0),
                ..size(32, 1, coarse_models)
            },
            SizeAudit {
                worst_margin_texels: Some(20.0),
                ..size(1024, 2, shipped_models)
            },
        ],
        zero_area: Vec::new(),
    };

    assert_eq!(audit.coarsest().expect("a coarsest size").size, 32);
    assert_eq!(audit.shipped(1024).expect("the shipped size").size, 1024);
    assert!(audit.shipped(7).is_none());
    assert_eq!(audit.worst_margin_texels(), Some(9.0));
    assert_eq!(audit.charts(1024), 2);
    assert_eq!(
        audit.charts(7),
        1,
        "an unsampled size falls back to the coarsest"
    );

    let models = audit.models(1024);
    assert_eq!(models.len(), 1);
    assert_eq!(
        models[0].density, 2.0,
        "the density comes from the shipped size"
    );
    assert_eq!(
        models[0].worst_margin_texels,
        Some(9.0),
        "the margin comes from the coarsest size"
    );
    assert!(
        audit.models(7).is_empty(),
        "an unsampled shipped size has no models"
    );
}

static COUNTER: AtomicU32 = AtomicU32::new(0);

fn temp_path(tag: &str) -> std::path::PathBuf {
    let count = COUNTER.fetch_add(1, Ordering::SeqCst);
    std::env::temp_dir().join(format!(
        "tandoor-reports-{tag}-{}-{count}",
        std::process::id()
    ))
}

#[test]
fn a_radiance_path_that_cannot_be_written_is_named() {
    let directory = temp_path("directory");
    std::fs::create_dir(&directory).expect("create a directory");
    let error =
        write_radiance(&directory, 1, 1, &[[0.0; 4]]).expect_err("a directory is not an EXR file");
    let _ = std::fs::remove_dir(&directory);
    match error {
        ExrError::Write { path, .. } => assert!(path.contains("tandoor-reports-directory")),
        other => panic!("expected a write error, got {other:?}"),
    }
}
