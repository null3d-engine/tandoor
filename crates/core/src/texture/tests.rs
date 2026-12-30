use super::*;

const WRAP_MODES: [WrapMode; 3] = [
    WrapMode::Repeat,
    WrapMode::MirroredRepeat,
    WrapMode::ClampToEdge,
];

/// An image whose bytes all differ, in every texel and channel: 37 steps
/// through all the residues of the prime 251.
fn varied_image(width: u32, height: u32) -> TextureImage {
    assert!(width * height * 4 <= 251);
    TextureImage {
        name: "varied".to_owned(),
        width,
        height,
        rgba: (0..width * height * 4)
            .map(|at| ((at * 37 + 11) % 251) as u8)
            .collect(),
    }
}

/// The stored texel that a wrap mode shows at a position of the endless
/// texel grid, counted in whole texels.
fn tiled_index(position: i64, side: u32, mode: WrapMode) -> usize {
    let side = i64::from(side);
    let index = match mode {
        WrapMode::Repeat => position.rem_euclid(side),
        // A copy and its mirror image make one period.
        WrapMode::MirroredRepeat => {
            let within = position.rem_euclid(2 * side);
            within.min(2 * side - 1 - within)
        }
        WrapMode::ClampToEdge => position.max(0).min(side - 1),
    };
    index as usize
}

/// The bytes that a texel of the endless grid shows, on a scale of one.
fn tiled_texel(level: &MipLevel, x: i64, y: i64, wrap: [WrapMode; 2]) -> [f64; 4] {
    let row = tiled_index(y, level.height, wrap[1]);
    let column = tiled_index(x, level.width, wrap[0]);
    let at = 4 * (row * level.width as usize + column);
    std::array::from_fn(|channel| f64::from(level.rgba[at + channel]) / 255.0)
}

/// Bilinear filtering by its definition: every texel of the endless grid
/// near the point counts with a tent, one texel wide to each side, around
/// its centre.
fn tent_sample(level: &MipLevel, uv: [f64; 2], wrap: [WrapMode; 2]) -> [f64; 4] {
    let point = [
        uv[0] * f64::from(level.width),
        uv[1] * f64::from(level.height),
    ];
    let tent = |axis: usize, index: i64| (1.0 - (point[axis] - index as f64 - 0.5).abs()).max(0.0);
    let mut total = [0.0; 4];
    for y in point[1].floor() as i64 - 1..=point[1].floor() as i64 + 1 {
        for x in point[0].floor() as i64 - 1..=point[0].floor() as i64 + 1 {
            let weight = tent(0, x) * tent(1, y);
            for (sum, value) in total.iter_mut().zip(tiled_texel(level, x, y, wrap)) {
                *sum += weight * value;
            }
        }
    }
    total
}

/// A blend of the two whole levels around a mip level.
fn mip_sample(chain: &[MipLevel], uv: [f64; 2], wrap: [WrapMode; 2], level: f64) -> [f64; 4] {
    let level = level.clamp(0.0, chain.len() as f64 - 1.0);
    let fine = tent_sample(&chain[level.floor() as usize], uv, wrap);
    let coarse = tent_sample(&chain[level.ceil() as usize], uv, wrap);
    std::array::from_fn(|channel| fine[channel] + (coarse[channel] - fine[channel]) * level.fract())
}

fn assert_filtered<const N: usize>(actual: [f32; N], expected: [f64; N], label: &str) {
    for channel in 0..N {
        assert!(
            (f64::from(actual[channel]) - expected[channel]).abs() < 5e-6,
            "{label} channel {channel}: {actual:?} against {expected:?}"
        );
    }
}

/// The reference reader of each channel set and the point sampler agree
/// with the endless tiled grid, inside the image, across both seams and
/// several copies away, for every pair of wrap modes.
#[test]
fn level_zero_filters_match_the_endless_tiled_grid() {
    let image = varied_image(3, 5);
    let level = &image.mip_chain(0)[0];
    let identity = TextureTransform::default();
    for wrap_u in WRAP_MODES {
        for wrap_v in WRAP_MODES {
            let wrap = [wrap_u, wrap_v];
            for (u, v) in [
                (0.41_f32, 0.57_f32),
                (0.07, 0.93),
                (-0.06, 1.04),
                (1.09, -0.03),
                (-1.32, 2.71),
                (2.44, -1.87),
            ] {
                let uv = [u, v];
                let label = format!("{wrap:?} at {uv:?}");
                let exact = uv.map(f64::from);
                let expected = tent_sample(level, exact, wrap);
                assert_filtered(
                    image.sample_linear(uv, wrap, &identity),
                    [expected[1], expected[2]],
                    &label,
                );
                assert_filtered(
                    [image.sample_alpha(uv, wrap, &identity)],
                    [expected[3]],
                    &label,
                );
                assert_filtered(
                    std::array::from_fn(|channel| {
                        image.sample_channel(uv, wrap, &identity, channel)
                    }),
                    expected,
                    &label,
                );
                let stored = |filter| {
                    image.sample_encoded_filtered(
                        uv,
                        wrap,
                        &identity,
                        &UvDerivatives::ZERO,
                        filter,
                        0.0,
                    )
                };
                assert_filtered(
                    stored(TextureFilter::Level0EncodedBilinear),
                    expected,
                    &label,
                );
                let under = [exact[0] * 3.0, exact[1] * 5.0].map(|at| at.floor() as i64);
                assert_filtered(
                    stored(TextureFilter::Nearest),
                    tiled_texel(level, under[0], under[1], wrap),
                    &label,
                );
            }
        }
    }
    // One value by hand. Texel centres are at (i + 1/2) / side, so
    // (7/12, 0.34) is a quarter of the way from column 1 to column 2 and
    // 0.2 of the way from row 1 to row 2. Their alpha bytes, at places
    // 19, 23, 31 and 35 of the image, are 212, 109, 154 and 51.
    let by_hand = 0.8 * (0.75 * 212.0 + 0.25 * 109.0) + 0.2 * (0.75 * 154.0 + 0.25 * 51.0);
    assert_filtered(
        [image.sample_alpha([7.0 / 12.0, 0.34], [WrapMode::Repeat; 2], &identity)],
        [by_hand / 255.0],
        "by hand",
    );
}

/// Every level is the plain box average of the one before it, after an odd
/// side repeats its last texel to become even. The chain runs until one
/// texel is left on both sides, or to the asked level.
#[test]
fn every_mip_level_is_the_box_average_of_the_even_image_before_it() {
    for (width, height, shapes) in [
        (5, 3, vec![(5, 3), (3, 2), (2, 1), (1, 1)]),
        (3, 7, vec![(3, 7), (2, 4), (1, 2), (1, 1)]),
        (1, 6, vec![(1, 6), (1, 3), (1, 2), (1, 1)]),
        (6, 1, vec![(6, 1), (3, 1), (2, 1), (1, 1)]),
    ] {
        let image = varied_image(width, height);
        let chain = image.mip_chain(u32::MAX);
        let built: Vec<_> = chain
            .iter()
            .map(|level| (level.width, level.height))
            .collect();
        assert_eq!(built, shapes);
        assert_eq!(image.mip_chain(2), chain[..3]);
        for pair in chain.windows(2) {
            let mut rows: Vec<Vec<[u8; 4]>> = pair[0]
                .rgba
                .chunks(4 * pair[0].width as usize)
                .map(|row| {
                    let mut row: Vec<_> = row
                        .chunks(4)
                        .map(|texel| texel.try_into().expect("four channels"))
                        .collect();
                    if row.len() % 2 == 1 {
                        row.extend(row.last().copied());
                    }
                    row
                })
                .collect();
            if rows.len() % 2 == 1 {
                rows.extend(rows.last().cloned());
            }
            let mut expected = Vec::new();
            for block in rows.chunks(2) {
                for (upper, lower) in block[0].chunks(2).zip(block[1].chunks(2)) {
                    for channel in 0..4 {
                        let sum: f64 = upper
                            .iter()
                            .chain(lower)
                            .map(|texel| f64::from(texel[channel]))
                            .sum();
                        expected.push((sum / 4.0 + 0.5).floor() as u8);
                    }
                }
            }
            assert_eq!(pair[1].rgba, expected, "{width} x {height}");
        }
    }
}

/// Each filter mode against its definition, with footprints that turn, so
/// that both screen axes add to both coordinates. A footprint's span in
/// texels is its length along a coordinate times the side.
///
/// Trilinear filtering reads the level where the longer span is one texel.
/// Anisotropic filtering reads the level of the shorter span, but never
/// finer than a sixteenth of the longer one, and averages evenly spaced
/// samples along the longer axis, one for each started multiple of the
/// shorter span.
#[test]
fn mip_filters_match_the_definition_of_their_footprint() {
    let image = varied_image(7, 5);
    let chain = image.mip_chain(8);
    let identity = TextureTransform::default();
    let wrap = [WrapMode::Repeat, WrapMode::MirroredRepeat];
    let uv = [0.43_f32, 0.81_f32];
    // The spans, in texels, and the number of samples they take.
    for (span_u, span_v, samples) in [
        (1.3, 1.7, 2),
        (4.3, 1.6, 3),
        (1.2, 5.6, 5),
        (2.7, 2.6, 2),
        (60.0, 2.3, 16),
        (2.3, 60.0, 16),
        (30.0, 0.0, 16),
        (0.3, 0.2, 2),
    ] {
        // A 3-4-5 split of one span and a 5-12-13 split of the other.
        let derivatives = UvDerivatives {
            du: [0.6 * span_u / 7.0, -0.8 * span_u / 7.0],
            dv: [12.0 / 13.0 * span_v / 5.0, 5.0 / 13.0 * span_v / 5.0],
        };
        let (long, short) = (f64::from(span_u.max(span_v)), f64::from(span_u.min(span_v)));
        for bias in [0.0_f32, 0.4] {
            let label = format!("spans {span_u} and {span_v}, bias {bias}");
            let sample = |filter| {
                image.sample_encoded_filtered(uv, wrap, &identity, &derivatives, filter, bias)
            };
            let point = uv.map(f64::from);
            assert_filtered(
                sample(TextureFilter::Trilinear),
                mip_sample(&chain, point, wrap, long.log2() + f64::from(bias)),
                &label,
            );

            let level = short.max(long / 16.0).log2() + f64::from(bias);
            let mut mean = [0.0; 4];
            for at in 0..samples {
                let along = (f64::from(at) + 0.5) / f64::from(samples) - 0.5;
                let place = if span_u > span_v {
                    [point[0] + along * f64::from(span_u) / 7.0, point[1]]
                } else {
                    [point[0], point[1] + along * f64::from(span_v) / 5.0]
                };
                for (sum, value) in mean.iter_mut().zip(mip_sample(&chain, place, wrap, level)) {
                    *sum += value / f64::from(samples);
                }
            }
            assert_filtered(sample(TextureFilter::Anisotropic), mean, &label);
        }
    }
}

/// A ray without a footprint reads the finest level, whatever the bias.
#[test]
fn a_zero_footprint_reads_level_zero_under_any_bias() {
    for bias in [-3.0, 0.0, 3.0] {
        for flevel in [isotropic_flevel, cycles_anisotropic_flevel] {
            let level = flevel([0.0; 2], [0.0; 2], 7.0, 5.0, bias);
            assert_eq!(mip_level_index(level, 3), 0, "bias {bias}: {level}");
        }
    }
}

/// An image keeps its place at the layer's origin. The column and the row
/// after it hold its nearest texel, so that a bilinear tap past the edge
/// reads the edge, and the rest of the layer stays empty.
#[test]
fn a_padded_layer_holds_the_nearest_texel_one_step_past_each_edge() {
    for (width, height, side) in [(3, 2, 6), (2, 3, 4), (5, 3, 5), (3, 5, 5), (1, 4, 5)] {
        let image = varied_image(width, height);
        let layer = pad_layer(width, height, &image.rgba, side).expect("a padded layer");
        let mut expected = Vec::new();
        for y in 0..side {
            for x in 0..side {
                expected.extend(if x <= width && y <= height {
                    image.texel(x.min(width - 1), y.min(height - 1))
                } else {
                    [0; 4]
                });
            }
        }
        assert_eq!(layer, expected, "{width} x {height} in {side}");
    }
    assert_eq!(pad_layer(4, 4, &varied_image(4, 4).rgba, 4), None);
}

#[test]
fn a_filter_prints_the_name_that_parses_back() {
    for filter in [
        TextureFilter::Level0EncodedBilinear,
        TextureFilter::Trilinear,
        TextureFilter::Anisotropic,
        TextureFilter::Nearest,
    ] {
        assert_eq!(filter.to_string().parse(), Ok(filter));
    }
    assert_eq!(TextureFilter::Anisotropic.to_string(), "anisotropic");
}

/// A two-by-two image whose four texels are red, green, blue and mid grey.
fn quadrant_image() -> TextureImage {
    TextureImage {
        name: "quadrants".to_owned(),
        width: 2,
        height: 2,
        rgba: vec![
            255, 0, 0, 255, // u 0, v 0: red
            0, 255, 0, 255, // u 1, v 0: green
            0, 0, 255, 255, // u 0, v 1: blue
            128, 128, 128, 255, // u 1, v 1: mid grey
        ],
    }
}

#[test]
fn a_two_by_two_texture_samples_its_known_linear_value() {
    let image = quadrant_image();
    let identity = TextureTransform::default();
    let wrap = [WrapMode::Repeat; 2];

    let red = image.sample_base([0.25, 0.25], wrap, &identity);
    assert!((red[0] - 1.0).abs() < 1e-6 && red[1] < 1e-6 && red[2] < 1e-6);
    let green = image.sample_base([0.75, 0.25], wrap, &identity);
    assert!((green[1] - 1.0).abs() < 1e-6 && green[0] < 1e-6);
    let blue = image.sample_base([0.25, 0.75], wrap, &identity);
    assert!((blue[2] - 1.0).abs() < 1e-6 && blue[0] < 1e-6);

    let grey = image.sample_base([0.75, 0.75], wrap, &identity);
    let expected = srgb_to_linear(128.0 / 255.0);
    assert!(
        (grey[0] - expected).abs() < 1e-6,
        "the mid grey decodes to {grey:?}, expected {expected}"
    );
    assert!(
        expected > 0.2 && expected < 0.22,
        "sRGB byte 128 is {expected}"
    );
}

#[test]
fn the_centre_filters_the_encoded_taps_then_decodes() {
    let image = quadrant_image();
    let identity = TextureTransform::default();
    let wrap = [WrapMode::Repeat; 2];
    let centre = image.sample_base([0.5, 0.5], wrap, &identity);
    // Each channel averages one full byte, two zero bytes and the grey
    // byte in the stored sRGB encoding.
    let expected = srgb_to_linear((255.0 + 128.0) / (4.0 * 255.0));
    for channel in 0..3 {
        assert!(
            (centre[channel] - expected).abs() < 1e-6,
            "channel {channel}: {centre:?} against {expected}"
        );
    }
    // Decoding each tap before blending would average one full texel and
    // one decoded grey texel instead.
    let decode_then_blend = 0.25 * (1.0 + srgb_to_linear(128.0 / 255.0));
    assert!(
        (centre[0] - decode_then_blend).abs() > 0.1,
        "the encoded blend decoded to {} while decode-then-blend gives {decode_then_blend}",
        centre[0]
    );
}

#[test]
fn a_corner_wrap_filters_the_encoded_taps_before_decoding() {
    // Four very different sRGB corners. At (0, 0) with repeat wrap the
    // filter footprint crosses both seams, so all four corners contribute
    // one quarter.
    let image = TextureImage {
        name: "corners".to_owned(),
        width: 2,
        height: 2,
        rgba: vec![
            0, 0, 0, 255, // u 0, v 0: black
            255, 0, 0, 255, // u 1, v 0: red
            0, 255, 0, 255, // u 0, v 1: green
            0, 0, 255, 255, // u 1, v 1: blue
        ],
    };
    let identity = TextureTransform::default();
    let corner = image.sample_base([0.0, 0.0], [WrapMode::Repeat; 2], &identity);
    let expected = srgb_to_linear(0.25);
    for channel in 0..3 {
        assert!(
            (corner[channel] - expected).abs() < 1e-6,
            "channel {channel}: {corner:?} against {expected}"
        );
    }
    // Decoding each tap before blending would leave a quarter in every
    // channel instead.
    assert!(
        (corner[0] - 0.25).abs() > 0.1,
        "the corner sample matched decode-then-blend: {corner:?}"
    );
}

#[test]
fn wrap_modes_fold_a_coordinate_into_the_unit_interval() {
    for (value, expected) in [
        (0.25, 0.25),
        (1.25, 0.25),
        (-0.25, 0.75),
        (-1.75, 0.25),
        (3.0, 0.0),
    ] {
        assert!(
            (WrapMode::Repeat.apply(value) - expected).abs() < 1e-6,
            "repeat {value}"
        );
    }
    for (value, expected) in [
        (0.25, 0.25),
        (0.75, 0.75),
        (1.25, 0.75),
        (-0.25, 0.25),
        (-1.25, 0.75),
        (2.25, 0.25),
    ] {
        assert!(
            (WrapMode::MirroredRepeat.apply(value) - expected).abs() < 1e-6,
            "mirror {value}: {} against {expected}",
            WrapMode::MirroredRepeat.apply(value)
        );
    }
    assert_eq!(WrapMode::ClampToEdge.apply(-0.5), 0.0);
    assert_eq!(WrapMode::ClampToEdge.apply(1.5), 1.0);
    assert_eq!(WrapMode::ClampToEdge.apply(0.5), 0.5);
}

#[test]
fn a_repeated_coordinate_reads_the_opposite_edge() {
    // A horizontally striped one-by-two image: the left texel is black and
    // the right texel is white. Wrapping the coordinate past one repeats to
    // the left edge.
    let image = TextureImage {
        name: "stripes".to_owned(),
        width: 2,
        height: 1,
        rgba: vec![0, 0, 0, 255, 255, 255, 255, 255],
    };
    let identity = TextureTransform::default();
    let at_one = image.sample_base([1.0, 0.5], [WrapMode::Repeat; 2], &identity);
    let at_zero = image.sample_base([0.0, 0.5], [WrapMode::Repeat; 2], &identity);
    assert!((at_one[0] - at_zero[0]).abs() < 1e-6, "1.0 and 0.0 agree");
    // The filter footprint crosses the seam, so both coordinates blend the
    // white right edge and the black left edge in their stored sRGB
    // encoding before decoding. Wrapping the coordinate before filtering
    // would read only the left edge.
    let seam = srgb_to_linear(0.5);
    assert!(
        (at_zero[0] - seam).abs() < 1e-6,
        "the seam blends the edge texels to {seam}: {at_zero:?}"
    );
    let middling = image.sample_base([0.25, 0.5], [WrapMode::ClampToEdge; 2], &identity);
    assert!(middling[0] < 1e-6, "the first texel centre is black");
}

#[test]
fn the_transform_rotates_and_scales_before_wrapping() {
    let transform = TextureTransform {
        offset: [0.5, 0.25],
        rotation: std::f32::consts::FRAC_PI_2,
        scale: [2.0, 2.0],
    };
    // Scale first: (0.25, 0.0) becomes (0.5, 0.0). A quarter turn maps it
    // to (0.0, 0.5), then the offset gives (0.5, 0.75).
    let mapped = transform.apply([0.25, 0.0]);
    assert!((mapped[0] - 0.5).abs() < 1e-6, "{mapped:?}");
    assert!((mapped[1] - 0.75).abs() < 1e-6, "{mapped:?}");
}

#[test]
fn the_transform_matches_the_spec_matrix_product() {
    // `KHR_texture_transform` defines the mapping as
    // uv' = T(offset) * R(rotation) * S(scale) * uv. Build that product
    // from the spec's own matrices, independently of `apply`, so a shared
    // misreading of the order cannot cancel.
    let transform = TextureTransform {
        offset: [0.3, -0.2],
        rotation: 0.7,
        scale: [1.5, 0.6],
    };
    let (sin, cos) = 0.7_f32.sin_cos();
    let translation = [[1.0, 0.0, 0.3], [0.0, 1.0, -0.2], [0.0, 0.0, 1.0]];
    let rotation = [[cos, -sin, 0.0], [sin, cos, 0.0], [0.0, 0.0, 1.0]];
    let scale = [[1.5, 0.0, 0.0], [0.0, 0.6, 0.0], [0.0, 0.0, 1.0]];
    let matrix = multiply(translation, multiply(rotation, scale));

    for uv in [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [0.2, 0.8], [-0.5, 2.0]] {
        let expected = apply(matrix, uv);
        let actual = transform.apply(uv);
        for axis in 0..2 {
            assert!(
                (actual[axis] - expected[axis]).abs() < 1e-6,
                "uv {uv:?} axis {axis}: {actual:?} against {expected:?}"
            );
        }
    }

    // A quarter turn about the origin maps the +u axis onto +v. With no
    // scale and no offset the value is exact.
    let quarter = TextureTransform {
        offset: [0.0, 0.0],
        rotation: std::f32::consts::FRAC_PI_2,
        scale: [1.0, 1.0],
    };
    let mapped = quarter.apply([1.0, 0.0]);
    assert!(
        mapped[0].abs() < 1e-6 && (mapped[1] - 1.0).abs() < 1e-6,
        "{mapped:?}"
    );
}

fn multiply(a: [[f32; 3]; 3], b: [[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let mut product = [[0.0_f32; 3]; 3];
    for (row, product_row) in product.iter_mut().enumerate() {
        for (column, product_value) in product_row.iter_mut().enumerate() {
            *product_value = (0..3).map(|k| a[row][k] * b[k][column]).sum();
        }
    }
    product
}

fn apply(matrix: [[f32; 3]; 3], uv: [f32; 2]) -> [f32; 2] {
    [
        matrix[0][0] * uv[0] + matrix[0][1] * uv[1] + matrix[0][2],
        matrix[1][0] * uv[0] + matrix[1][1] * uv[1] + matrix[1][2],
    ]
}

#[test]
fn the_srgb_curve_round_trips() {
    for byte in 0..=255_u16 {
        let linear = srgb_to_linear(f32::from(byte) / 255.0);
        let back = linear_to_srgb(linear);
        assert!(
            (back - f32::from(byte) / 255.0).abs() < 1e-5,
            "byte {byte} round trips to {back}"
        );
    }
    assert!((srgb_to_linear(1.0) - 1.0).abs() < 1e-6);
    assert!(
        srgb_to_linear(0.5) < 0.25,
        "sRGB 0.5 is darker than linear 0.5"
    );
}
#[test]
fn the_mip_chain_averages_stored_bytes_and_reaches_one() {
    // A two-by-two encoded image with widely spaced bytes. The level-one
    // texel is the box average of the stored bytes, not their linear
    // decode; round half up applies to the sum.
    let image = TextureImage {
        name: "mip".to_owned(),
        width: 2,
        height: 2,
        rgba: vec![
            0, 10, 100, 255, 1, 21, 201, 255, 2, 30, 250, 255, 3, 41, 255, 255,
        ],
    };
    assert_eq!(image.max_mip_level(), 1);
    let chain = image.mip_chain(4);
    assert_eq!(chain.len(), 2);
    assert_eq!((chain[0].width, chain[0].height), (2, 2));
    assert_eq!(chain[0].rgba, image.rgba);
    assert_eq!((chain[1].width, chain[1].height), (1, 1));
    // Channel sums: red 6 -> 1.5 rounds up to 2; green 102 -> 25.5 rounds
    // up to 26; blue 806 -> 201.5 rounds up to 202; alpha 1020 -> 255.
    assert_eq!(chain[1].rgba, vec![2, 26, 202, 255]);
    let linear_average = (srgb_to_linear(100.0 / 255.0)
        + srgb_to_linear(201.0 / 255.0)
        + srgb_to_linear(250.0 / 255.0)
        + srgb_to_linear(255.0 / 255.0))
        / 4.0;
    assert!(
        (srgb_to_linear(202.0 / 255.0) - linear_average).abs() > 0.05,
        "encoded averaging must not equal linear averaging"
    );
}

#[test]
fn odd_dimensions_repeat_the_edge_texel_and_halve_by_ceil() {
    let image = TextureImage {
        name: "odd".to_owned(),
        width: 3,
        height: 2,
        rgba: vec![
            1, 0, 0, 255, 2, 0, 0, 255, 4, 0, 0, 255, // bottom row
            10, 0, 0, 255, 20, 0, 0, 255, 40, 0, 0, 255, // top row
        ],
    };
    assert_eq!(image.max_mip_level(), 2);
    let chain = image.mip_chain(3);
    let shapes: Vec<(u32, u32)> = chain
        .iter()
        .map(|level| (level.width, level.height))
        .collect();
    assert_eq!(shapes, vec![(3, 2), (2, 1), (1, 1)]);
    // Level one samples (0,0),(1,0),(0,1),(1,1) for the first texel:
    // (1+2+10+20)/4 = 8.25 -> 8. The second texel repeats column 2:
    // (4+4+40+40)/4 = 22. Red only; blue and green average zero.
    assert_eq!(chain[1].rgba[0], 8);
    assert_eq!(chain[1].rgba[4], 22);
    // Level two averages (8,22,8,22): 60/4 = 15.
    assert_eq!(chain[2].rgba[0], 15);
    // Alpha averages 255.
    assert!(chain[1].rgba.chunks(4).all(|texel| texel[3] == 255));
    assert_eq!(chain[2].rgba[3], 255);
}

#[test]
fn mip_level_selection_matches_the_cycles_formula() {
    // Unit texel footprint on both axes is level zero.
    let du = [1.0 / 64.0, 0.0];
    let dv = [0.0, 1.0 / 32.0];
    assert!((isotropic_flevel(du, dv, 64.0, 32.0, 0.0)).abs() < 1e-6);
    assert!((cycles_anisotropic_flevel(du, dv, 64.0, 32.0, 0.0)).abs() < 1e-6);

    // A derivative spanning eight texels along u and one along v: the
    // shorter axis selects level zero in the Cycles formula.
    let du_stretched = [8.0 / 64.0, 0.0];
    assert!((isotropic_flevel(du_stretched, dv, 64.0, 32.0, 0.0) - 3.0).abs() < 1e-6);
    assert!(cycles_anisotropic_flevel(du_stretched, dv, 64.0, 32.0, 0.0).abs() < 1e-6);

    // A 32:1 stretched derivative is clamped to 16:1: major/16 = 2 texels
    // sets level one rather than the unclamped level five.
    let du_32 = [32.0 / 64.0, 0.0];
    let clamped = cycles_anisotropic_flevel(du_32, dv, 64.0, 32.0, 0.0);
    assert!((clamped - 1.0).abs() < 1e-6, "{clamped}");
    assert!((isotropic_flevel(du_32, dv, 64.0, 32.0, 0.0) - 5.0).abs() < 1e-6);

    // Minor span two texels and major span 64 texels after the clamp:
    // major/16 = 4 texels, level two.
    let du_major = [64.0 / 64.0, 0.0];
    let dv_minor = [0.0, 2.0 / 32.0];
    let clamped = cycles_anisotropic_flevel(du_major, dv_minor, 64.0, 32.0, 0.0);
    assert!((clamped - 2.0).abs() < 1e-6, "{clamped}");

    // Bias shifts the level; zero derivatives select level zero after the
    // clamp.
    assert!((isotropic_flevel(du, dv, 64.0, 32.0, 0.5) - 0.5).abs() < 1e-6);
    assert_eq!(
        mip_level_index(isotropic_flevel([0.0; 2], dv, 64.0, 32.0, 0.0), 8),
        0
    );
    assert_eq!(
        mip_level_index(isotropic_flevel(du_32, dv, 64.0, 32.0, 0.0), 4),
        4
    );
    assert_eq!(
        mip_level_index(isotropic_flevel(du_32, dv, 64.0, 32.0, 0.0), 8),
        5
    );
    assert_eq!(mip_level_index(-3.0, 4), 0);
}

#[test]
fn the_reference_filter_is_bit_identical_to_level_zero_sample() {
    let image = TextureImage {
        name: "varied".to_owned(),
        width: 3,
        height: 2,
        rgba: (0..24).map(|value| (value * 10) as u8).collect(),
    };
    let transform = TextureTransform {
        offset: [0.17, -0.21],
        rotation: 0.63,
        scale: [1.7, 0.8],
    };
    let wraps = [
        [WrapMode::Repeat; 2],
        [WrapMode::MirroredRepeat; 2],
        [WrapMode::ClampToEdge; 2],
        [WrapMode::Repeat, WrapMode::ClampToEdge],
    ];
    let derivatives = UvDerivatives {
        du: [0.3, -0.2],
        dv: [0.1, 0.4],
    };
    for wrap in wraps {
        for uv in [
            [0.0_f32, 0.0],
            [0.25, 0.75],
            [0.5, 0.5],
            [0.999, 0.001],
            [1.25, -0.3],
        ] {
            let base = image.sample_base(uv, wrap, &transform);
            let filtered = image.sample_base_filtered(
                uv,
                wrap,
                &transform,
                &derivatives,
                TextureFilter::Level0EncodedBilinear,
                0.0,
            );
            for channel in 0..3 {
                assert_eq!(
                    base[channel].to_bits(),
                    filtered[channel].to_bits(),
                    "base channel {channel} at {uv:?} wrap {wrap:?}"
                );
            }
            let linear = image.sample_linear(uv, wrap, &transform);
            let linear_filtered = image.sample_linear_filtered(
                uv,
                wrap,
                &transform,
                &derivatives,
                TextureFilter::Level0EncodedBilinear,
                0.0,
            );
            assert_eq!(linear[0].to_bits(), linear_filtered[0].to_bits());
            assert_eq!(linear[1].to_bits(), linear_filtered[1].to_bits());
            let alpha = image.sample_alpha(uv, wrap, &transform);
            let alpha_filtered = image.sample_alpha_filtered(
                uv,
                wrap,
                &transform,
                &derivatives,
                TextureFilter::Level0EncodedBilinear,
                0.0,
            );
            assert_eq!(alpha.to_bits(), alpha_filtered.to_bits());
        }
    }
}

#[test]
fn trilinear_samples_adjacent_levels_and_anisotropic_uses_the_major_axis() {
    // A four-by-four ramp in red with constant green and alpha. The mip
    // levels keep the same ramp at half resolution.
    let mut rgba = Vec::new();
    for y in 0..4_u32 {
        for x in 0..4_u32 {
            rgba.extend([(x as u8) * 60, (y as u8) * 40, 10, 255]);
        }
    }
    let image = TextureImage {
        name: "ramp".to_owned(),
        width: 4,
        height: 4,
        rgba,
    };
    let identity = TextureTransform::default();
    let wrap = [WrapMode::Repeat; 2];
    // Level one exactly: derivatives span two texels on both axes.
    let level_one = UvDerivatives {
        du: [2.0 / 4.0, 0.0],
        dv: [0.0, 2.0 / 4.0],
    };
    let sample_one = image.sample_encoded_filtered(
        [0.375, 0.375],
        wrap,
        &identity,
        &level_one,
        TextureFilter::Trilinear,
        0.0,
    );
    // Level one texels: red column0 = (0+60+0+60)/4=30, column1=(120+180)*2/4=150,
    // green row0=(0+0+40+40)/4=20, row1=(80+80+120+120)/4=100.
    let x = 0.375 * 2.0 - 0.5; // -0.5? handle actual bilinear taps below
    let _ = x;
    let expected = image.mip_chain(1);
    let expected_level = &expected[1];
    let expected = sample_bilinear_encoded(
        expected_level.width,
        expected_level.height,
        &expected_level.rgba,
        [0.375, 0.375],
        wrap,
    );
    for channel in 0..4 {
        assert!(
            (sample_one[channel] - expected[channel]).abs() < 1e-6,
            "channel {channel}: {sample_one:?} against {expected:?}"
        );
    }
    // Halfway between levels zero and one: the trilinear value is the mix
    // of the two bilinear samples at the same coordinate.
    let du = [2.0_f32.sqrt() / 4.0, 0.0];
    let dv = [0.0, 2.0_f32.sqrt() / 4.0];
    let halfway = image.sample_encoded_filtered(
        [0.375, 0.375],
        wrap,
        &identity,
        &UvDerivatives { du, dv },
        TextureFilter::Trilinear,
        0.0,
    );
    let level_zero = sample_bilinear_encoded(4, 4, &image.rgba, [0.375, 0.375], wrap);
    let mixed: [f32; 4] = std::array::from_fn(|c| 0.5 * level_zero[c] + 0.5 * expected[c]);
    for channel in 0..4 {
        assert!(
            (halfway[channel] - mixed[channel]).abs() < 1e-5,
            "channel {channel}: {halfway:?} against {mixed:?}"
        );
    }
    // Continuity: changing the derivative across the level boundary moves
    // the sample continuously.
    let below = image.sample_encoded_filtered(
        [0.375, 0.375],
        wrap,
        &identity,
        &UvDerivatives {
            du: [1.999 / 4.0, 0.0],
            dv: [0.0, 1.999 / 4.0],
        },
        TextureFilter::Trilinear,
        0.0,
    );
    let above = image.sample_encoded_filtered(
        [0.375, 0.375],
        wrap,
        &identity,
        &UvDerivatives {
            du: [2.001 / 4.0, 0.0],
            dv: [0.0, 2.001 / 4.0],
        },
        TextureFilter::Trilinear,
        0.0,
    );
    for channel in 0..4 {
        assert!((below[channel] - above[channel]).abs() < 2e-3);
    }
    // Anisotropic along u with a 4:1 ratio: the four taps along the major
    // axis all see the ramp, and a constant image must stay constant.
    let stretched = UvDerivatives {
        du: [4.0 / 4.0, 0.0],
        dv: [0.0, 1.0 / 4.0],
    };
    let anisotropic = image.sample_encoded_filtered(
        [0.5, 0.5],
        wrap,
        &identity,
        &stretched,
        TextureFilter::Anisotropic,
        0.0,
    );
    assert!(anisotropic[3] == 1.0 && anisotropic[2] > 0.0);
    // A repeated seam stays continuous for both mip modes.
    for filter in [TextureFilter::Trilinear, TextureFilter::Anisotropic] {
        for (a, b) in [([0.0, 0.3], [1.0, 0.3]), ([0.3, 0.0], [0.3, 1.0])] {
            let first = image.sample_encoded_filtered(
                a,
                [WrapMode::Repeat; 2],
                &identity,
                &stretched,
                filter,
                0.0,
            );
            let second = image.sample_encoded_filtered(
                b,
                [WrapMode::Repeat; 2],
                &identity,
                &stretched,
                filter,
                0.0,
            );
            for channel in 0..4 {
                assert!(
                    (first[channel] - second[channel]).abs() < 1e-5,
                    "{filter} seam {a:?} {b:?} channel {channel}: {first:?} {second:?}"
                );
            }
        }
    }
}

#[test]
fn nearest_sampling_reads_the_texel_under_the_coordinate() {
    let image = quadrant_image();
    let identity = TextureTransform::default();
    let wrap = [WrapMode::Repeat; 2];
    let red = image.sample_encoded_filtered(
        [0.25, 0.25],
        wrap,
        &identity,
        &UvDerivatives::ZERO,
        TextureFilter::Nearest,
        0.0,
    );
    assert_eq!(red, [1.0, 0.0, 0.0, 1.0]);
    let blue = image.sample_encoded_filtered(
        [0.25, 0.75],
        wrap,
        &identity,
        &UvDerivatives::ZERO,
        TextureFilter::Nearest,
        0.0,
    );
    assert_eq!(blue, [0.0, 0.0, 1.0, 1.0]);
    // Repeat wraps a coordinate past the edge.
    let wrapped = image.sample_encoded_filtered(
        [1.25, 0.25],
        wrap,
        &identity,
        &UvDerivatives::ZERO,
        TextureFilter::Nearest,
        0.0,
    );
    assert_eq!(wrapped, [1.0, 0.0, 0.0, 1.0]);
}

#[test]
fn transform_derivatives_apply_the_linear_matrix() {
    let transform = TextureTransform {
        offset: [0.4, -0.3],
        rotation: 0.5,
        scale: [2.0, 0.5],
    };
    let derivatives = UvDerivatives {
        du: [0.3, 0.7],
        dv: [-0.2, 0.4],
    };
    let moved = transform.apply_derivatives(derivatives);
    let (sin, cos) = 0.5_f32.sin_cos();
    // A small finite-difference check about a point: moving by each screen
    // axis changes the coordinate by the transformed derivative.
    let base = transform.apply([0.1, 0.2]);
    let step = 1e-4_f32;
    let along_x = transform.apply([
        0.1 + derivatives.du[0] * step,
        0.2 + derivatives.dv[0] * step,
    ]);
    let along_y = transform.apply([
        0.1 + derivatives.du[1] * step,
        0.2 + derivatives.dv[1] * step,
    ]);
    assert!((moved.du[0] - (along_x[0] - base[0]) / step).abs() < 1e-3);
    assert!((moved.dv[0] - (along_x[1] - base[1]) / step).abs() < 1e-3);
    assert!((moved.du[1] - (along_y[0] - base[0]) / step).abs() < 1e-3);
    assert!((moved.dv[1] - (along_y[1] - base[1]) / step).abs() < 1e-3);
    let by_hand = [
        cos * 2.0 * derivatives.du[0] - sin * 0.5 * derivatives.dv[0],
        cos * 2.0 * derivatives.du[1] - sin * 0.5 * derivatives.dv[1],
    ];
    assert!((moved.du[0] - by_hand[0]).abs() < 1e-6);
    assert!((moved.du[1] - by_hand[1]).abs() < 1e-6);
}
#[test]
fn base_colour_mips_decode_once_after_the_encoded_average() {
    let image = TextureImage {
        name: "red".to_owned(),
        width: 2,
        height: 2,
        rgba: vec![255, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 0, 0, 255],
    };
    // Derivatives spanning two texels select mip level one.
    let derivatives = UvDerivatives {
        du: [1.0, 0.0],
        dv: [0.0, 1.0],
    };
    let sample = image.sample_base_filtered(
        [0.5, 0.5],
        [WrapMode::Repeat; 2],
        &TextureTransform::default(),
        &derivatives,
        TextureFilter::Trilinear,
        0.0,
    );
    let encoded_average = (255.0 * 2.0 + 2.0) / 4.0 / 255.0;
    let expected = srgb_to_linear(encoded_average);
    assert!(
        (sample[0] - expected).abs() < 1e-5,
        "{sample:?} against {expected}"
    );
    // Decoding each level-zero texel before averaging would give 0.5.
    assert!(
        (sample[0] - 0.5).abs() > 0.2,
        "the mip decoded in linear space: {sample:?}"
    );
    assert!(sample[1] < 1e-6 && sample[2] < 1e-6);
}
