//! Comparisons that the closure tests share.

use super::*;

pub(super) const NO_FILM: FresnelThinFilm = FresnelThinFilm {
    thickness: 0.0,
    ior: 0.0,
};

/// Two lists of numbers agree, each number to `tolerance` of its own size. A
/// number below `floor` may be as far off as one of that size.
#[track_caller]
pub(super) fn within(actual: &[f32], expected: &[f32], tolerance: f32, floor: f32, label: &str) {
    assert_eq!(actual.len(), expected.len(), "{label}");
    for (index, (a, e)) in actual.iter().zip(expected).enumerate() {
        assert!(
            (a - e).abs() <= tolerance * e.abs().max(floor),
            "{label} [{index}]: {actual:?} against {expected:?}"
        );
    }
}

/// Two vectors agree within a few parts in a hundred thousand of the largest
/// component.
#[track_caller]
pub(super) fn near(actual: &[f32], expected: &[f32], label: &str) {
    let largest = |size: f32, value: &f32| size.max(value.abs());
    within(
        actual,
        expected,
        4e-5,
        expected.iter().fold(1e-3, largest),
        label,
    );
}
