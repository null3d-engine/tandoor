//! The padded-chart footprint acceptance rule.
//!
//! The loader pads the loaded light map with a ring of texels. A secondary hit
//! whose light-map coordinate falls outside a packed chart is harmless while it
//! lies inside that ring: the engine's sampler reads a padded edge value. The
//! rule therefore allows a UV distance of `ring_texels / loaded_size`, and
//! fails a page, or one target, only when more than an epsilon share of its
//! checked hits lies beyond that distance.
//!
//! The distance the kernel measures is the containing page texel's centre to
//! the nearest chart texel's centre, in bake-page texels. The page-size
//! conversion keeps one UV band across sizes: at a 512 page an 8-texel ring on
//! a 2048 loaded map is 2 page texels, at 2048 it is 8, and at 4096 it is 16.

use crate::manifest::{FootprintPageCheck, TARGET_MIN_CHECKED_HITS};

/// The loader's padding ring when the description does not state one, in
/// texels at the loaded map's side.
pub const DEFAULT_RING_TEXELS: u32 = 8;

/// The loaded map side that the default ring is measured at.
pub const DEFAULT_LOADED_SIZE: u32 = 2048;

/// The share of the page's checked hits allowed beyond the ring. A few gutter
/// hits in a page's millions stay under it, while a lost chart's share is far
/// larger.
pub const DEFAULT_EPSILON: f64 = 2e-6;

/// The share of one target's checked hits allowed beyond the ring. A target can
/// carry a page's whole accepted residual on a small fraction of the page's
/// hits, so the page epsilon would fail it. One per thousand accepts that
/// concentration while a lost chart stays far above it.
pub const DEFAULT_TARGET_EPSILON: f64 = 1e-3;

/// The least page checked hits at which the page epsilon can resolve a failure.
///
/// The epsilon allows `epsilon * checked` beyond hits. Below this count that
/// allowance is under the per-target floor of [`TARGET_MIN_CHECKED_HITS`], so
/// one hit swings the page status. A zero epsilon allows no beyond hit at all,
/// so it resolves exactly and needs no floor.
pub fn page_resolution_floor(epsilon: f64) -> f64 {
    if epsilon > 0.0 {
        TARGET_MIN_CHECKED_HITS as f64 / epsilon
    } else {
        0.0
    }
}

/// Why the page check runs, or why it does not.
///
/// The page check needs at least two contributing targets: with one target the
/// page share is that target's share, so the page rule is redundant. It also
/// needs enough checked hits for the epsilon to resolve the target floor.
pub fn page_check_reason(
    contributing_targets: usize,
    checked_hits: u64,
    epsilon: f64,
) -> FootprintPageCheck {
    if contributing_targets < 2 {
        if contributing_targets == 1 {
            FootprintPageCheck::SingleTarget
        } else {
            FootprintPageCheck::BelowResolutionFloor
        }
    } else if (checked_hits as f64) < page_resolution_floor(epsilon) {
        FootprintPageCheck::BelowResolutionFloor
    } else {
        FootprintPageCheck::Checked
    }
}

/// The allowed UV distance for a ring measured at the loaded map's side.
pub fn allowed_uv_distance(ring_texels: u32, loaded_size: u32) -> f64 {
    f64::from(ring_texels) / f64::from(loaded_size.max(1))
}

/// The allowed band in bake-page texels.
pub fn band_texels(ring_texels: u32, loaded_size: u32, page_side: u32) -> f64 {
    allowed_uv_distance(ring_texels, loaded_size) * f64::from(page_side)
}

/// The squared band the kernel's distance map is compared against. The map
/// holds squared distances in bake-page texels.
pub fn band_squared(ring_texels: u32, loaded_size: u32, page_side: u32) -> f32 {
    let band = band_texels(ring_texels, loaded_size, page_side);
    (band * band) as f32
}

/// True when a page's beyond-band hits exceed the epsilon share.
///
/// The comparison is strictly greater: a share at the epsilon passes.
pub fn band_share_fails(checked_hits: u64, beyond_band_hits: u64, epsilon: f64) -> bool {
    checked_hits > 0 && beyond_band_hits as f64 > epsilon * checked_hits as f64
}

/// True when one target's beyond-band hits exceed its target epsilon share.
///
/// The denominator is the target's own checked hits, so a residual that a page
/// accepts can still fail the one target that carries it. The description's
/// target epsilon is therefore larger than its page epsilon.
///
/// A target with fewer than [`TARGET_MIN_CHECKED_HITS`] checked hits cannot
/// fail; its lost light is below the page rule's resolution.
pub fn target_band_fails(checked_hits: u64, beyond_band_hits: u64, epsilon: f64) -> bool {
    checked_hits >= TARGET_MIN_CHECKED_HITS
        && beyond_band_hits as f64 > epsilon * checked_hits as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_uv_band_converts_across_page_sizes() {
        let allowed = allowed_uv_distance(8, 2048);
        assert!((allowed - 1.0 / 256.0).abs() < 1e-12, "{allowed}");
        assert_eq!(band_texels(8, 2048, 512), 2.0);
        assert_eq!(band_texels(8, 2048, 2048), 8.0);
        assert_eq!(band_texels(8, 2048, 4096), 16.0);
        assert_eq!(band_squared(8, 2048, 512), 4.0);
        assert_eq!(band_squared(8, 2048, 2048), 64.0);
        assert_eq!(band_squared(8, 2048, 4096), 256.0);
    }

    #[test]
    fn a_share_at_the_epsilon_passes_and_one_hit_above_fails() {
        // A million checked hits and 2e-6 allow exactly two beyond hits.
        assert!(!band_share_fails(1_000_000, 2, 2e-6));
        assert!(band_share_fails(1_000_000, 3, 2e-6));
        // No checked hits cannot fail.
        assert!(!band_share_fails(0, 1, 2e-6));
    }

    #[test]
    fn a_small_page_residual_passes_the_page_epsilon_but_needs_its_target_epsilon() {
        // Three beyond-ring hits of 30,000,000 checked are 1e-7, under the page
        // epsilon.
        assert!(!band_share_fails(30_000_000, 3, 2e-6));
        // The same three hits sit on one target, where its own 5,000 checked
        // hits make the share 6e-4: above the page epsilon and under the target
        // epsilon.
        assert!(target_band_fails(5_000, 3, 2e-6));
        assert!(!target_band_fails(5_000, 3, 1e-3));
        assert_eq!(DEFAULT_EPSILON, 2e-6);
        assert_eq!(DEFAULT_TARGET_EPSILON, 1e-3);
    }

    #[test]
    fn a_page_needs_two_targets_and_the_resolution_floor() {
        // The floor is where the epsilon allows the target's 16-hit minimum. A
        // zero epsilon is exact, so it needs no floor.
        assert_eq!(page_resolution_floor(2e-6), 8_000_000.0);
        assert_eq!(page_resolution_floor(0.0), 0.0);

        assert_eq!(
            page_check_reason(2, 8_000_000, 2e-6),
            FootprintPageCheck::Checked
        );
        assert_eq!(
            page_check_reason(2, 7_999_999, 2e-6),
            FootprintPageCheck::BelowResolutionFloor
        );
        assert_eq!(
            page_check_reason(1, 4_000_000_000, 2e-6),
            FootprintPageCheck::SingleTarget,
            "a billion hits do not create a cross-target aggregate"
        );
        assert_eq!(
            page_check_reason(0, 0, 2e-6),
            FootprintPageCheck::BelowResolutionFloor
        );
        assert_eq!(
            page_check_reason(3, 4_000_000, 0.0),
            FootprintPageCheck::Checked,
            "a zero epsilon is exact, so the page check runs"
        );
    }

    #[test]
    fn a_target_below_the_hit_floor_cannot_fail() {
        assert!(!target_band_fails(15, 15, 0.0));
        assert!(!target_band_fails(0, 0, 0.0));
        assert!(!target_band_fails(16, 0, 0.0));
        // 16 hits, share 0: one beyond fails only above the share.
        assert!(!target_band_fails(16, 0, 1e-6));
        assert!(target_band_fails(16, 1, 0.0));
        assert!(!target_band_fails(1_000_000, 2, 2e-6));
        assert!(target_band_fails(1_000_000, 3, 2e-6));
    }
}
