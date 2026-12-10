//! The distance from each page texel to the nearest chart texel.
//!
//! The footprint diagnostic needs one lookup for an outside-chart hit, so the
//! host builds an exact squared Euclidean distance map from the packed chart
//! mask and uploads it. The map is in square texels: a chart texel is zero, and
//! the value at any other texel is the squared distance from its centre to the
//! nearest chart texel's centre.

/// The squared distance, in texels, from each page texel to the nearest chart
/// texel. The result is row-major and parallel to the covered mask.
pub fn chart_distance_squared(covered: &[u8], width: u32, height: u32) -> Vec<u32> {
    let w = width as usize;
    let h = height as usize;
    assert!(
        covered.len() >= (w * h).div_ceil(8),
        "the covered mask is smaller than the page"
    );
    // A finite sentinel keeps every parabola finite. A page with one chart
    // texel never needs a value above the page's diagonal.
    let far = (w * w + h * h) as f64;
    let mut grid: Vec<u32> = (0..w * h)
        .map(|index| {
            if covered[index / 8] & (1 << (index % 8)) != 0 {
                0
            } else {
                u32::MAX
            }
        })
        .collect();

    let mut line = vec![0.0_f64; w.max(h)];
    for y in 0..h {
        for x in 0..w {
            let value = grid[y * w + x];
            line[x] = if value == u32::MAX {
                far
            } else {
                f64::from(value)
            };
        }
        let transformed = edt_1d(&line[..w]);
        for x in 0..w {
            grid[y * w + x] = transformed[x];
        }
    }
    for x in 0..w {
        for y in 0..h {
            line[y] = f64::from(grid[y * w + x]);
        }
        let transformed = edt_1d(&line[..h]);
        for y in 0..h {
            grid[y * w + x] = transformed[y];
        }
    }
    grid
}

/// The exact squared Euclidean distance transform of one line, after
/// Felzenszwalb and Huttenlocher. The input values are the squared distance
/// already accumulated on the other axis.
fn edt_1d(values: &[f64]) -> Vec<u32> {
    let count = values.len();
    if count == 0 {
        return Vec::new();
    }
    let mut sites = vec![0_usize; count];
    let mut bounds = vec![0.0_f64; count + 1];
    let mut last = 0_usize;
    bounds[0] = f64::NEG_INFINITY;
    bounds[1] = f64::INFINITY;
    for position in 1..count {
        let mut intersection;
        loop {
            let site = sites[last];
            let position_squared = (position * position) as f64;
            let site_squared = (site * site) as f64;
            intersection = ((values[position] + position_squared) - (values[site] + site_squared))
                / (2.0 * (position as f64 - site as f64));
            if intersection <= bounds[last] {
                if last == 0 {
                    break;
                }
                last -= 1;
            } else {
                break;
            }
        }
        last += 1;
        sites[last] = position;
        bounds[last] = intersection;
        bounds[last + 1] = f64::INFINITY;
    }

    let mut result = vec![0_u32; count];
    last = 0;
    for (position, value) in result.iter_mut().enumerate() {
        while bounds[last + 1] < position as f64 {
            last += 1;
        }
        let site = sites[last];
        let delta = position as f64 - site as f64;
        *value = (delta * delta + values[site]).round() as u32;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn covered(width: u32, height: u32, points: &[(u32, u32)]) -> Vec<u8> {
        let mut mask = vec![0_u8; (width as usize * height as usize).div_ceil(8)];
        for &(x, y) in points {
            let index = (y * width + x) as usize;
            mask[index / 8] |= 1 << (index % 8);
        }
        mask
    }

    #[test]
    fn a_single_chart_texel_sets_the_squared_distance_around_it() {
        let mask = covered(5, 5, &[(2, 2)]);
        let distance = chart_distance_squared(&mask, 5, 5);
        assert_eq!(distance[2 * 5 + 2], 0);
        assert_eq!(distance[2 * 5 + 3], 1);
        assert_eq!(distance[3 * 5 + 3], 2);
        assert_eq!(distance[0], 8);
        assert_eq!(distance[4 * 5 + 4], 8);
    }

    #[test]
    fn the_nearest_of_several_chart_texels_wins() {
        let mask = covered(7, 3, &[(1, 1), (5, 1)]);
        let distance = chart_distance_squared(&mask, 7, 3);
        for x in 0..7 {
            let expected = if x <= 2 {
                (x as i32 - 1).pow(2) as u32
            } else {
                (x as i32 - 5).pow(2) as u32
            };
            assert_eq!(distance[7 + x], expected, "x {x}");
        }
        assert_eq!(distance[0], 2);
    }

    #[test]
    fn a_full_mask_is_all_zero_and_an_empty_mask_is_far() {
        let full = vec![0xff_u8; (6 * 6_usize).div_ceil(8)];
        assert!(chart_distance_squared(&full, 6, 6).iter().all(|&d| d == 0));
        let empty = vec![0_u8; (6 * 6_usize).div_ceil(8)];
        let distance = chart_distance_squared(&empty, 6, 6);
        assert!(distance.iter().all(|&d| d > 64), "{distance:?}");
    }
}
