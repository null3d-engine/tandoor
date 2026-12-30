//! The lookup tables: how they are read, and the curves that read them.

use super::math_tests::near;
use super::*;

/// A function that a read between the nodes must give back exactly, because it
/// is linear along each axis.
fn linear(x: f32, y: f32, z: f32) -> f32 {
    1.0 + 2.0 * x + 3.0 * y + 5.0 * z + 7.0 * x * y + 11.0 * x * z + 13.0 * y * z + 17.0 * x * y * z
}

/// The nodes of one axis, from zero to one.
fn nodes(size: usize) -> impl Iterator<Item = f32> + Clone {
    (0..size).map(move |index| index as f32 / (size - 1) as f32)
}

/// A read between the nodes of a table joins them by straight lines, and a read
/// outside of the table stays at its edge. The values around the table are not
/// numbers, so a read past either end shows.
#[test]
fn a_table_read_joins_the_nodes_by_straight_lines() {
    const X: usize = 3;
    const Y: usize = 4;
    const Z: usize = 5;
    const START: usize = 6;
    let table = |values: &mut dyn Iterator<Item = f32>| {
        let mut data = vec![f32::NAN; START];
        data.extend(values);
        data.extend([f32::NAN; 2]);
        data
    };
    let line = table(&mut nodes(X).map(|x| linear(x, 0.0, 0.0)));
    let plane = table(&mut nodes(Y).flat_map(|y| nodes(X).map(move |x| linear(x, y, 0.0))));
    let volume = table(
        &mut nodes(Z)
            .flat_map(|z| nodes(Y).flat_map(move |y| nodes(X).map(move |x| linear(x, y, z)))),
    );
    let places = [-0.4_f32, 0.0, 0.17, 0.5, 0.71, 0.93, 1.0, 1.6];
    for x in places {
        let inside_x = x.clamp(0.0, 1.0);
        near(
            &[lookup_table_read(&line, x, START, X)],
            &[linear(inside_x, 0.0, 0.0)],
            &format!("line at {x}"),
        );
        for y in places {
            let inside_y = y.clamp(0.0, 1.0);
            near(
                &[lookup_table_read_2d(&plane, x, y, START, X, Y)],
                &[linear(inside_x, inside_y, 0.0)],
                &format!("plane at {x} {y}"),
            );
            for z in places {
                near(
                    &[lookup_table_read_3d(&volume, x, y, z, START, X, Y, Z)],
                    &[linear(inside_x, inside_y, z.clamp(0.0, 1.0))],
                    &format!("volume at {x} {y} {z}"),
                );
            }
        }
    }
}

/// Each curve at a roughness, a view cosine and an index between the nodes. The
/// values are reads of the Cycles 5.3.0 kernel, compiled for the CPU, through
/// its `lookup_table_read_*`, `mu_to_y_index` and `ior_to_z_index`.
#[test]
fn the_table_curves_are_those_of_cycles() {
    struct Curves {
        at: [f32; 3],
        energy: [f32; 2],
        interpolation: [f32; 2],
        glass: [f32; 2],
        glass_from_inside: [f32; 2],
        sheen: [f32; 3],
    }
    let cases = [
        Curves {
            at: [0.37, 0.23, 1.7],
            energy: [0.886_261_7, 0.953_191_3],
            interpolation: [0.185_440_7, 0.177_400_5],
            glass: [0.945_483_1, 0.986_143_7],
            glass_from_inside: [0.875_283_7, 0.945_487_8],
            sheen: [0.298_466_1, -0.040_141_07, 0.276_096_2],
        },
        Curves {
            at: [0.81, 0.64, 2.6],
            energy: [0.581_469_1, 0.593_841_2],
            interpolation: [0.009_805_417, 0.006_517_522],
            glass: [0.827_853, 0.835_974_2],
            glass_from_inside: [0.566_878_9, 0.581_024_1],
            sheen: [0.762_420_3, -0.056_990_94, 0.315_934_4],
        },
    ];
    for case in cases {
        let [roughness, cosine, ior] = case.at;
        let label = format!("{:?}", case.at);
        let single = ggx_directional_reflectance(roughness, cosine);
        near(
            &[single, ggx_average_reflectance(roughness)],
            &case.energy,
            &format!("energy at {label}"),
        );
        near(
            &[
                ggx_dielectric_interpolation(roughness, cosine, ior),
                ggx_metal_interpolation(roughness, cosine),
            ],
            &case.interpolation,
            &format!("interpolation at {label}"),
        );
        // An index below one reads the tables of the other side at its inverse.
        for (index, expected) in [(ior, case.glass), (1.0 / ior, case.glass_from_inside)] {
            let (energy, mean) = ggx_glass_energy(roughness, cosine, index);
            near(&[energy, mean], &expected, &format!("glass at {label}"));
        }
        let (a, b, albedo) = sheen_ltc(cosine, roughness);
        near(&[a, b, albedo], &case.sheen, &format!("sheen at {label}"));

        // The scaled lobe returns all of its light: what one bounce returns,
        // and the share of it that the later bounces add.
        let (scale, missing) = ggx_energy_terms(roughness, cosine);
        near(
            &[scale * single],
            &[1.0],
            &format!("full energy at {label}"),
        );
        near(&[(1.0 + missing) * single], &[1.0], &label);
    }
}

/// `iridescence_lookup_sensitivity_channel` of the Cycles 5.3.0 kernel, compiled
/// for the CPU, at two path differences in nanometres.
#[test]
fn the_film_sensitivity_is_that_of_cycles() {
    let expected = [
        [(0.286_893_9, -0.960_837_2), (1.083_057, 0.267_665_1)],
        [(0.071_640_57, -0.999_912_7), (0.721_152_3, -0.750_333_1)],
        [(-0.283_046_8, -0.963_210_8), (-0.735_471_5, -0.753_971_6)],
    ];
    for (channel, pairs) in expected.into_iter().enumerate() {
        for (path, (real, imaginary)) in [130.0, 611.0].into_iter().zip(pairs) {
            let actual = thin_film_sensitivity(channel, path);
            let label = format!("channel {channel} at {path}");
            near(&[actual.0, actual.1], &[real, imaginary], &label);
        }
    }
}

/// The one buffer that the shader reads holds each table at its own offset.
#[test]
fn the_table_buffer_holds_each_table_at_its_offset() {
    let buffer = closure_table_values();
    let tables: [(usize, &[f32]); 12] = [
        (TABLE_GGX_E_OFFSET, &TABLE_GGX_E),
        (TABLE_GGX_E_AVG_OFFSET, &TABLE_GGX_E_AVG),
        (
            TABLE_GGX_GEN_SCHLICK_IOR_S_OFFSET,
            &TABLE_GGX_GEN_SCHLICK_IOR_S,
        ),
        (
            TABLE_GGX_GEN_SCHLICK_S_OFFSET,
            &TABLE_GGX_GEN_SCHLICK_S_Z15_Z16,
        ),
        (TABLE_GGX_GLASS_E_OFFSET, &TABLE_GGX_GLASS_E),
        (TABLE_GGX_GLASS_E_AVG_OFFSET, &TABLE_GGX_GLASS_E_AVG),
        (TABLE_GGX_GLASS_INV_E_OFFSET, &TABLE_GGX_GLASS_INV_E),
        (TABLE_GGX_GLASS_INV_E_AVG_OFFSET, &TABLE_GGX_GLASS_INV_E_AVG),
        (TABLE_SHEEN_LTC_OFFSET, &TABLE_SHEEN_LTC),
        (TABLE_THIN_FILM_CMF_OFFSET, &TABLE_THIN_FILM_CMF),
        (TABLE_CIE_COLOR_MATCH_OFFSET, &TABLE_CIE_COLOR_MATCH),
        (TABLE_CIE_D65_SPD_OFFSET, &TABLE_CIE_D65_SPD),
    ];
    let mut end = 0;
    for (offset, table) in tables {
        assert_eq!(offset, end, "a table starts where the last one ends");
        end = offset + table.len();
        assert!(buffer[offset..end] == *table, "the table at {offset}");
    }
    assert_eq!(buffer.len(), end);
    assert_eq!(CLOSURE_TABLE_FLOATS, end);
}
