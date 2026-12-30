//! Cycles' blue-noise pure path sampler.
//!
//! The clean bake uses Cycles' automatic sampling pattern, which becomes
//! `SAMPLING_PATTERN_BLUE_NOISE_PURE` in background Blender. Each path
//! dimension is a Sobol-Burley sample indexed by the global sample and a
//! per-pixel blue-noise offset, matching `kernel/sample/pattern.h`,
//! `kernel/sample/sobol_burley.h`, `kernel/tables.h`, `kernel/sample/util.h`
//! and `util/hash.h` in Blender 5.3.

/// The maximum sample count Cycles' blue-noise sequence length uses.
pub const MAX_SAMPLES: u32 = 1 << 24;

/// The path dimension block size. Every bounce and transparent pass advances
/// the path's dimension offset by this many entries.
pub const PRNG_BOUNCE_NUM: u32 = 16;
/// Early termination / Russian roulette within a bounce.
pub const PRNG_TERMINATE: u32 = 0;
/// Light selection and emitter sample (three coordinates).
pub const PRNG_LIGHT: u32 = 1;
/// Light termination within a bounce.
pub const PRNG_LIGHT_TERMINATE: u32 = 2;
/// BSDF direction and closure pick (three coordinates).
pub const PRNG_SURFACE_BSDF: u32 = 3;
/// Engine transparent pre-branch within a bounce.
pub const PRNG_SURFACE_ALPHA: u32 = 4;
/// Engine legacy multiple-scatter mixture within a bounce.
pub const PRNG_SURFACE_MIX: u32 = 5;
/// Per-path wavelength for dispersion, fixed outside the bounce blocks.
pub const PRNG_WAVELENGTH: u32 = 12;
/// Subsurface entry/phase dimension within a subsurface block.
pub const PRNG_SUBSURFACE_BSDF: u32 = 0;
/// Subsurface colour-channel dimension.
pub const PRNG_SUBSURFACE_COLOR_CHANNEL: u32 = 1;
/// Subsurface scatter-distance dimension.
pub const PRNG_SUBSURFACE_SCATTER_DISTANCE: u32 = 2;
/// Subsurface guide-strategy dimension.
pub const PRNG_SUBSURFACE_GUIDE_STRATEGY: u32 = 3;
/// Subsurface guide-direction dimension.
pub const PRNG_SUBSURFACE_GUIDE_DIRECTION: u32 = 4;
/// Subsurface disk radius and height sample.
pub const PRNG_SUBSURFACE_DISK: u32 = 0;
/// Subsurface disk resample pick.
pub const PRNG_SUBSURFACE_DISK_RESAMPLE: u32 = 1;

/// A uniform in `[0, 1)` from a 32-bit word, as Cycles' `uint_to_float_excl`.
pub fn uint_to_float_excl(n: u32) -> f32 {
    n as f32 * (1.0_f32 / 4_294_967_808.0_f32)
}

/// A uniform in `[0, 1]` from a 32-bit word, as Cycles' `uint_to_float_incl`.
pub fn uint_to_float_incl(n: u32) -> f32 {
    n as f32 * (1.0_f32 / 4_294_967_295.0_f32)
}

/// Cycles' Hash Prospector 32-bit hash.
pub fn hash_hp_uint(i: u32) -> u32 {
    let mut i = i;
    i ^= i >> 16;
    i = i.wrapping_mul(0x21f0_aaad);
    i ^= i >> 15;
    i = i.wrapping_mul(0xd35a_2d97);
    i ^= i >> 15;
    i ^ 0xe6fe_3beb
}

/// Cycles' seeded Hash Prospector 32-bit hash.
pub fn hash_hp_seeded_uint(i: u32, seed: u32) -> u32 {
    let seed = seed ^ (seed << 19);
    hash_hp_uint(i ^ seed)
}

/// Cycles' Jenkins lookup3 finaliser.
fn jenkins_final(mut a: u32, mut b: u32, mut c: u32) -> u32 {
    c ^= b;
    c = c.wrapping_sub(b.rotate_left(14));
    a ^= c;
    a = a.wrapping_sub(c.rotate_left(11));
    b ^= a;
    b = b.wrapping_sub(a.rotate_left(25));
    c ^= b;
    c = c.wrapping_sub(b.rotate_left(16));
    a ^= c;
    a = a.wrapping_sub(c.rotate_left(4));
    b ^= a;
    b = b.wrapping_sub(a.rotate_left(14));
    c ^= b;
    c = c.wrapping_sub(b.rotate_left(24));
    c
}

/// Cycles' Jenkins lookup3 hash for one word, used to hash the scene seed for
/// the blue-noise patterns.
pub fn hash_uint(kx: u32) -> u32 {
    let start = 0xdead_beef_u32.wrapping_add((1 << 2) + 13);
    jenkins_final(start.wrapping_add(kx), start, start)
}

/// Cycles' Jenkins lookup3 hash for two words.
pub fn hash_uint2(kx: u32, ky: u32) -> u32 {
    let start = 0xdead_beef_u32.wrapping_add((2 << 2) + 13);
    jenkins_final(start.wrapping_add(kx), start.wrapping_add(ky), start)
}

/// Cycles' Jenkins lookup3 hash for three words.
pub fn hash_uint3(kx: u32, ky: u32, kz: u32) -> u32 {
    let start = 0xdead_beef_u32.wrapping_add((3 << 2) + 13);
    jenkins_final(
        start.wrapping_add(kx),
        start.wrapping_add(ky),
        start.wrapping_add(kz),
    )
}

/// Cycles' `hash_float2_to_float2`: two floats in `[0, 1]` from the bit
/// patterns of a two-component float.
pub fn hash_float2_to_float2(value: [f32; 2]) -> [f32; 2] {
    let x = value[0].to_bits();
    let y = value[1].to_bits();
    [
        uint_to_float_incl(hash_uint2(x, y)),
        uint_to_float_incl(hash_uint3(x, y, 1.0_f32.to_bits())),
    ]
}

/// Reverse the bits of a 32-bit word.
fn reverse_integer_bits(value: u32) -> u32 {
    value.reverse_bits()
}

/// Base-2 Owen scrambling of a reversed-bit index.
fn reversed_bit_owen(mut n: u32, seed: u32) -> u32 {
    n ^= n.wrapping_mul(0x3d20_adea);
    n = n.wrapping_add(seed);
    n = n.wrapping_mul((seed >> 16) | 1);
    n ^= n.wrapping_mul(0x0552_6c56);
    n ^= n.wrapping_mul(0x53a2_2864);
    n
}

/// Base-4 Owen scrambling of a reversed-bit index.
fn reversed_bit_owen_base4(mut n: u32, seed: u32) -> u32 {
    n ^= n.wrapping_mul(0x3d20_adea);
    n ^= (n >> 1) & (n << 1) & 0x5555_5555;
    n = n.wrapping_add(seed);
    n = n.wrapping_mul((seed >> 16) | 1);
    n ^= (n >> 1) & (n << 1) & 0x5555_5555;
    n ^= n.wrapping_mul(0x0552_6c56);
    n ^= n.wrapping_mul(0x53a2_2864);
    n
}

/// Cycles' nested base-4 uniform scramble.
pub fn nested_uniform_scramble_base4(i: u32, seed: u32) -> u32 {
    reverse_integer_bits(reversed_bit_owen_base4(reverse_integer_bits(i), seed))
}

/// Spread the low 16 bits of `x` into even bit positions.
fn expand_bits(mut x: u32) -> u32 {
    x &= 0x0000_ffff;
    x = (x ^ (x << 8)) & 0x00ff_00ff;
    x = (x ^ (x << 4)) & 0x0f0f_0f0f;
    x = (x ^ (x << 2)) & 0x3333_3333;
    x = (x ^ (x << 1)) & 0x5555_5555;
    x
}

/// The Morton curve index of an image pixel.
pub fn morton2d(x: u32, y: u32) -> u32 {
    (expand_bits(x) << 1) | expand_bits(y)
}

/// The per-texel blue-noise sequence offset Cycles uses for an image bake,
/// keyed by Cycles film coordinates (row zero is the bottom row).
pub fn path_rng_pixel(x: u32, y: u32, scene_seed: u32) -> u32 {
    nested_uniform_scramble_base4(morton2d(x, y), hash_uint(scene_seed))
}

/// The per-texel key for an engine page texel. Engine row zero is the top row,
/// so the film row is the vertical mirror.
pub fn page_rng_pixel(page_x: u32, page_y: u32, height: u32, scene_seed: u32) -> u32 {
    path_rng_pixel(page_x, height - 1 - page_y, scene_seed)
}

/// The blue-noise sequence length for a page's sample count.
pub fn blue_noise_sequence_length(samples: u32) -> u32 {
    samples.min(MAX_SAMPLES)
}

/// The Sobol-Burley sequence index for one sample.
pub fn blue_noise_index(rng_pixel: u32, sample: u32, sequence_length: u32) -> u32 {
    sample.wrapping_add(rng_pixel.wrapping_mul(sequence_length))
}

/// The four direction-vector rows of Cycles' Sobol-Burley table, stored with
/// reversed bits.
const SOBOL_BURLEY_TABLE: [[u32; 32]; 4] = [
    [
        0x0000_0001,
        0x0000_0002,
        0x0000_0004,
        0x0000_0008,
        0x0000_0010,
        0x0000_0020,
        0x0000_0040,
        0x0000_0080,
        0x0000_0100,
        0x0000_0200,
        0x0000_0400,
        0x0000_0800,
        0x0000_1000,
        0x0000_2000,
        0x0000_4000,
        0x0000_8000,
        0x0001_0000,
        0x0002_0000,
        0x0004_0000,
        0x0008_0000,
        0x0010_0000,
        0x0020_0000,
        0x0040_0000,
        0x0080_0000,
        0x0100_0000,
        0x0200_0000,
        0x0400_0000,
        0x0800_0000,
        0x1000_0000,
        0x2000_0000,
        0x4000_0000,
        0x8000_0000,
    ],
    [
        0x0000_0001,
        0x0000_0003,
        0x0000_0005,
        0x0000_000f,
        0x0000_0011,
        0x0000_0033,
        0x0000_0055,
        0x0000_00ff,
        0x0000_0101,
        0x0000_0303,
        0x0000_0505,
        0x0000_0f0f,
        0x0000_1111,
        0x0000_3333,
        0x0000_5555,
        0x0000_ffff,
        0x0001_0001,
        0x0003_0003,
        0x0005_0005,
        0x000f_000f,
        0x0011_0011,
        0x0033_0033,
        0x0055_0055,
        0x00ff_00ff,
        0x0101_0101,
        0x0303_0303,
        0x0505_0505,
        0x0f0f_0f0f,
        0x1111_1111,
        0x3333_3333,
        0x5555_5555,
        0xffff_ffff,
    ],
    [
        0x0000_0001,
        0x0000_0003,
        0x0000_0006,
        0x0000_0009,
        0x0000_0017,
        0x0000_003a,
        0x0000_0071,
        0x0000_00a3,
        0x0000_0116,
        0x0000_0339,
        0x0000_0677,
        0x0000_09aa,
        0x0000_1601,
        0x0000_3903,
        0x0000_7706,
        0x0000_aa09,
        0x0001_0117,
        0x0003_033a,
        0x0006_0671,
        0x0009_09a3,
        0x0017_1616,
        0x003a_3939,
        0x0071_7777,
        0x00a3_aaaa,
        0x0117_0001,
        0x033a_0003,
        0x0671_0006,
        0x09a3_0009,
        0x1616_0017,
        0x3939_003a,
        0x7777_0071,
        0xaaaa_00a3,
    ],
    [
        0x0000_0001,
        0x0000_0003,
        0x0000_0004,
        0x0000_000a,
        0x0000_001f,
        0x0000_002e,
        0x0000_0045,
        0x0000_00c9,
        0x0000_011b,
        0x0000_02a4,
        0x0000_079a,
        0x0000_0b67,
        0x0000_101e,
        0x0000_302d,
        0x0000_4041,
        0x0000_a0c3,
        0x0001_f104,
        0x0002_e28a,
        0x0004_57df,
        0x000c_9bae,
        0x0011_a105,
        0x002a_7289,
        0x0079_e7db,
        0x00b6_dba4,
        0x0100_011a,
        0x0300_02a7,
        0x0400_079e,
        0x0a00_0b6d,
        0x1f00_1001,
        0x2e00_3003,
        0x4500_4004,
        0xc900_a00a,
    ],
];

/// One coordinate of Cycles' Sobol-Burley sample.
pub fn sobol_burley(rev_bit_index: u32, dimension: usize, scramble_seed: u32) -> f32 {
    let mut result = 0_u32;
    if dimension == 0 {
        result = reverse_integer_bits(rev_bit_index);
    } else {
        let mut i = 0_usize;
        let mut index = rev_bit_index;
        while index != 0 {
            let j = index.leading_zeros() as usize;
            result ^= SOBOL_BURLEY_TABLE[dimension][i + j];
            i += j + 1;
            index <<= j;
            index <<= 1;
        }
    }
    let scrambled = reverse_integer_bits(reversed_bit_owen(result, scramble_seed));
    uint_to_float_excl(scrambled)
}

/// Cycles' 1D shuffled Sobol-Burley sample.
pub fn sobol_burley_sample_1d(index: u32, dimension_set: u32, seed_in: u32, mask: u32) -> f32 {
    let seed = seed_in ^ hash_hp_uint(dimension_set);
    let index = reversed_bit_owen(reverse_integer_bits(index), seed ^ 0xbff9_5bfe) & mask;
    sobol_burley(index, 0, seed ^ 0x635c_77bd)
}

/// Cycles' 2D shuffled Sobol-Burley sample.
pub fn sobol_burley_sample_2d(index: u32, dimension_set: u32, seed_in: u32, mask: u32) -> [f32; 2] {
    let seed = seed_in ^ hash_hp_uint(dimension_set);
    let index = reversed_bit_owen(reverse_integer_bits(index), seed ^ 0xf8ad_e99a) & mask;
    [
        sobol_burley(index, 0, seed ^ 0xe0aa_af76),
        sobol_burley(index, 1, seed ^ 0x9496_4d4e),
    ]
}

/// Cycles' 3D shuffled Sobol-Burley sample.
pub fn sobol_burley_sample_3d(index: u32, dimension_set: u32, seed_in: u32, mask: u32) -> [f32; 3] {
    let seed = seed_in ^ hash_hp_uint(dimension_set);
    let index = reversed_bit_owen(reverse_integer_bits(index), seed ^ 0xcaa7_26ac) & mask;
    [
        sobol_burley(index, 0, seed ^ 0x9e78_e391),
        sobol_burley(index, 1, seed ^ 0x67c3_3241),
        sobol_burley(index, 2, seed ^ 0x78c3_95c5),
    ]
}

/// Cycles' 4D shuffled Sobol-Burley sample.
pub fn sobol_burley_sample_4d(index: u32, dimension_set: u32, seed_in: u32, mask: u32) -> [f32; 4] {
    let seed = seed_in ^ hash_hp_uint(dimension_set);
    let index = reversed_bit_owen(reverse_integer_bits(index), seed ^ 0xc2c1_a055) & mask;
    [
        sobol_burley(index, 0, seed ^ 0x3946_8210),
        sobol_burley(index, 1, seed ^ 0xe9d8_a845),
        sobol_burley(index, 2, seed ^ 0x5f32_b482),
        sobol_burley(index, 3, seed ^ 0x1524_cc56),
    ]
}

/// One blue-noise-pure path sample coordinate. Blue-noise pure uses seed zero
/// and the full index mask.
pub fn path_rng_1d(index: u32, dimension: u32) -> f32 {
    sobol_burley_sample_1d(index, dimension, 0, u32::MAX)
}

/// Two blue-noise-pure path sample coordinates.
pub fn path_rng_2d(index: u32, dimension: u32) -> [f32; 2] {
    sobol_burley_sample_2d(index, dimension, 0, u32::MAX)
}

/// Three blue-noise-pure path sample coordinates.
pub fn path_rng_3d(index: u32, dimension: u32) -> [f32; 3] {
    sobol_burley_sample_3d(index, dimension, 0, u32::MAX)
}

/// Four blue-noise-pure path sample coordinates.
pub fn path_rng_4d(index: u32, dimension: u32) -> [f32; 4] {
    sobol_burley_sample_4d(index, dimension, 0, u32::MAX)
}

/// The pixel filter sample. Cycles fixes the first sample at the texel centre
/// and reads the path filter dimension for later samples.
pub fn primary_filter(index: u32, sample: u32) -> [f32; 2] {
    if sample == 0 {
        [0.5, 0.5]
    } else {
        path_rng_2d(index, 0)
    }
}

/// The pixel filter offset in engine page coordinates: film y increases up
/// while engine page rows increase down.
pub fn page_footprint_offset(index: u32, sample: u32) -> [f32; 2] {
    let filter = primary_filter(index, sample);
    [filter[0], 1.0 - filter[1]]
}

/// Raw barycentric weights at a point in a light-map chart.
fn chart_weights_raw(point: [f32; 2], uvs: [[f32; 2]; 3]) -> Option<[f32; 3]> {
    let first = [uvs[1][0] - uvs[0][0], uvs[1][1] - uvs[0][1]];
    let second = [uvs[2][0] - uvs[0][0], uvs[2][1] - uvs[0][1]];
    let offset = [point[0] - uvs[0][0], point[1] - uvs[0][1]];
    let denominator = first[0] * second[1] - second[0] * first[1];
    if denominator.abs() < 1e-20 {
        return None;
    }
    let l1 = (offset[0] * second[1] - second[0] * offset[1]) / denominator;
    let l2 = (first[0] * offset[1] - offset[0] * first[1]) / denominator;
    Some([1.0 - l1 - l2, l1, l2])
}

/// The primary footprint weights for one sample, with Cycles'
/// `bake_jitter_barycentric` retry and centre fallback.
///
/// Sample zero starts at the texel centre; other samples use the path filter
/// dimension zero. A point outside the triangle is retried up to ten times by
/// hashing the filter offset, then falls back to the texel centre. Returns
/// `None` when the fallback centre is outside the engine's coverage tolerance.
pub fn primary_footprint_weights(
    uvs: [[f32; 2]; 3],
    page: [u32; 2],
    size: [u32; 2],
    sample: u32,
    samples: u32,
    scene_seed: u32,
) -> Option<[f32; 3]> {
    let page_x = page[0];
    let page_y = page[1];
    let width = size[0];
    let height = size[1];
    let rng_pixel = page_rng_pixel(page_x, page_y, height, scene_seed);
    let sequence_length = blue_noise_sequence_length(samples);
    let index = blue_noise_index(rng_pixel, sample, sequence_length);
    let mut filter = primary_filter(index, sample);
    let to_point = |offset: [f32; 2]| {
        [
            (page_x as f32 + offset[0]) / width as f32,
            (page_y as f32 + offset[1]) / height as f32,
        ]
    };
    for attempt in 0..10 {
        let page_filter = [filter[0], 1.0 - filter[1]];
        let weights = chart_weights_raw(to_point(page_filter), uvs)?;
        if weights.iter().all(|weight| *weight > 0.0) {
            let sum: f32 = weights.iter().sum();
            return Some(weights.map(|weight| weight / sum));
        }
        if attempt < 9 {
            filter = hash_float2_to_float2(filter);
        }
    }
    let weights = chart_weights_raw(to_point([0.5, 0.5]), uvs)?;
    if weights.iter().any(|weight| *weight < -1e-6) {
        None
    } else {
        let sum: f32 = weights.iter().sum();
        Some(weights.map(|weight| weight / sum))
    }
}

/// The scrambled dimension offset Cycles uses for a subsurface random walk.
pub fn subsurface_walk_offset(rng_offset: u32) -> u32 {
    hash_hp_seeded_uint(rng_offset, 0xdead_beef) & !0x3
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(value: f32) -> u32 {
        value.to_bits()
    }

    #[test]
    fn the_scene_seed_hash_matches_cycles() {
        assert_eq!(hash_uint(0), 0x9519_dc65);
        assert_eq!(hash_uint(1), 0x4ad7_c6a0);
    }

    #[test]
    fn the_per_pixel_keys_match_the_cycles_reference() {
        let pixels = [(0, 0), (1, 0), (0, 1), (1234, 567), (4095, 4095)];
        let expected = [
            [
                0xf2f2_cf06,
                0xf2f2_cf04,
                0xf2f2_cf07,
                0xf2c8_b3d2,
                0xf215_f956,
            ],
            [
                0x053a_cb92,
                0x053a_cb91,
                0x053a_cb90,
                0x0505_d6c6,
                0x0598_bc7a,
            ],
        ];
        for (seed, row) in expected.iter().enumerate() {
            for ((x, y), want) in pixels.iter().zip(row.iter()) {
                assert_eq!(
                    path_rng_pixel(*x, *y, seed as u32),
                    *want,
                    "seed {seed} pixel ({x},{y})"
                );
            }
        }
    }

    #[test]
    fn the_blue_noise_vectors_match_cycles() {
        // seed 0, pixel (0, 0), sample 0
        let index = blue_noise_index(path_rng_pixel(0, 0, 0), 0, 1024);
        assert_eq!(bits(path_rng_1d(index, 0)), 0x3d7c_f800);
        assert_eq!(bits(path_rng_1d(index, 1)), 0x3f6d_5e38);
        assert_eq!(bits(path_rng_1d(index, 17)), 0x3f60_f78c);
        assert_eq!(path_rng_2d(index, 0).map(bits), [0x3f4e_5872, 0x3f0c_2953]);
        assert_eq!(
            path_rng_3d(index, 17).map(bits),
            [0x3f23_5d73, 0x3f5d_88dc, 0x3f00_33a1]
        );
        assert_eq!(
            path_rng_3d(index, 19).map(bits),
            [0x3ef0_3a81, 0x3f0b_3042, 0x3f75_6fab]
        );
    }

    #[test]
    fn the_sequence_length_follows_the_cycles_bound() {
        assert_eq!(blue_noise_sequence_length(1), 1);
        assert_eq!(blue_noise_sequence_length(64), 64);
        assert_eq!(blue_noise_sequence_length(1024), 1024);
        assert_eq!(blue_noise_sequence_length(MAX_SAMPLES + 5), MAX_SAMPLES);
    }

    #[test]
    fn the_pixel_filter_fixes_the_centre_for_sample_zero() {
        let index = blue_noise_index(path_rng_pixel(12, 34, 0), 0, 1024);
        assert_eq!(primary_filter(index, 0), [0.5, 0.5]);
        let later = blue_noise_index(path_rng_pixel(12, 34, 0), 7, 1024);
        assert_eq!(primary_filter(later, 7), path_rng_2d(later, 0));
    }

    #[test]
    fn the_four_dimension_apis_are_independent_at_one_slot() {
        let index = blue_noise_index(path_rng_pixel(5, 7, 1), 42, 1024);
        let one = bits(path_rng_1d(index, 17));
        let two = path_rng_2d(index, 17).map(bits);
        let three = path_rng_3d(index, 17).map(bits);
        let four = path_rng_4d(index, 17).map(bits);
        assert_ne!(one, two[0]);
        assert_ne!(two[0], three[0]);
        assert_ne!(three[0], four[0]);
        assert_ne!(two[1], three[1]);
        assert_ne!(three[2], four[2]);
    }

    #[test]
    fn page_keys_map_to_the_vertical_film_row() {
        assert_eq!(page_rng_pixel(0, 0, 1024, 0), path_rng_pixel(0, 1023, 0));
        assert_eq!(
            page_rng_pixel(1234, 456, 1024, 1),
            path_rng_pixel(1234, 567, 1)
        );
        assert_ne!(page_rng_pixel(0, 0, 1024, 0), path_rng_pixel(0, 0, 0));
    }

    #[test]
    fn the_pixel_filter_flips_its_vertical_offset_for_page_rows() {
        let index = blue_noise_index(page_rng_pixel(7, 9, 1024, 0), 11, 1024);
        let film = primary_filter(index, 11);
        let page = page_footprint_offset(index, 11);
        assert_eq!(page[0], film[0]);
        assert_eq!(page[1], 1.0 - film[1]);
        assert_eq!(page_footprint_offset(index, 0), [0.5, 0.5]);
    }

    #[test]
    fn the_float_hash_matches_cycles() {
        assert_eq!(
            hash_float2_to_float2([0.5, 0.5]).map(f32::to_bits),
            [0x3f37_4cd9, 0x3de6_8e12]
        );
        assert_eq!(
            hash_float2_to_float2([0.25, 0.75]).map(f32::to_bits),
            [0x3ea0_21d9, 0x3dd7_3e92]
        );
    }

    #[test]
    fn the_primary_footprint_centres_sample_zero_and_retries_edge_samples() {
        let inside = [[0.0_f32, 0.0], [1.0, 0.0], [0.5, 1.0]];
        let centre = primary_footprint_weights(inside, [0, 0], [16, 16], 0, 1, 0).unwrap();
        assert!(centre.iter().all(|weight| *weight > 0.0), "{centre:?}");
        let corner = [[0.0_f32, 0.0], [0.05, 0.0], [0.0, 0.05]];
        let retried = primary_footprint_weights(corner, [0, 0], [16, 16], 0, 1, 0);
        assert!(retried.is_some(), "the retry must find the covered corner");
        let absent = [[0.5_f32, 0.5], [0.6, 0.5], [0.5, 0.6]];
        assert_eq!(
            primary_footprint_weights(absent, [0, 0], [16, 16], 0, 1, 0),
            None
        );
    }

    #[test]
    fn late_vectors_match_cycles_for_late_dimensions_and_4d() {
        let rp = page_rng_pixel(1234, 456, 1024, 1);
        assert_eq!(rp, 0x0505_d6c6);
        let index = blue_noise_index(rp, 1023, 1024);
        let expected = [
            (
                0,
                [0x3ebf_08bb],
                [0x3e6c_38f2, 0x3ea7_a259],
                [0x3e1d_6088, 0x3f03_acfa, 0x3ed3_f3eb],
                [0x3e32_4ab0, 0x3f68_420c, 0x3f54_ed81, 0x3e85_3903],
            ),
            (
                19,
                [0x3e04_387b],
                [0x3f72_400a, 0x3e57_8c6a],
                [0x3f5e_e819, 0x3ee0_3f5a, 0x3e9e_2ceb],
                [0x3dd4_7588, 0x3f72_e272, 0x3ef0_844e, 0x3e6e_cb25],
            ),
            (
                33,
                [0x3e8c_166a],
                [0x3f32_7119, 0x3f0f_6bcd],
                [0x3f2a_e9d7, 0x3ee1_51e6, 0x3ecb_ff26],
                [0x3cd0_47b1, 0x3f2d_83a0, 0x3f5d_254e, 0x3f65_4901],
            ),
            (
                35,
                [0x3f2f_3e80],
                [0x3ec8_1849, 0x3e9d_98a4],
                [0x3f22_84f6, 0x3f66_7b82, 0x3eff_4243],
                [0x3f65_dc56, 0x3deb_44e1, 0x3f29_587d, 0x3dcb_dac1],
            ),
            (
                49,
                [0x3f26_e77d],
                [0x3e02_0572, 0x3efe_843f],
                [0x3dad_4d96, 0x3f0e_5792, 0x3ee7_9d1e],
                [0x3f4f_a659, 0x3ed8_9a5d, 0x3f67_e404, 0x3d42_d23a],
            ),
            (
                51,
                [0x3eb8_6483],
                [0x3f2f_5d86, 0x3a23_684f],
                [0x3f73_7a15, 0x3f44_f487, 0x3deb_8009],
                [0x3e9f_e859, 0x3f7c_a526, 0x3e93_2d64, 0x3ee3_99e7],
            ),
            (
                147,
                [0x3e7f_f9c6],
                [0x3e74_5b80, 0x3e1e_72f5],
                [0x3f07_da5f, 0x3ea1_5219, 0x3f5c_6f1a],
                [0x3eee_ae64, 0x3c66_df2e, 0x3d23_b6eb, 0x3e34_f632],
            ),
        ];
        for (dim, one, two, three, four) in expected {
            assert_eq!(path_rng_1d(index, dim).to_bits(), one[0], "1D dim {dim}");
            assert_eq!(
                path_rng_2d(index, dim).map(f32::to_bits),
                two,
                "2D dim {dim}"
            );
            assert_eq!(
                path_rng_3d(index, dim).map(f32::to_bits),
                three,
                "3D dim {dim}"
            );
            assert_eq!(
                path_rng_4d(index, dim).map(f32::to_bits),
                four,
                "4D dim {dim}"
            );
        }
    }

    #[test]
    fn path_dimensions_are_batch_invariant() {
        let rng_pixel = page_rng_pixel(123, 45, 1024, 1);
        let sequence_length = blue_noise_sequence_length(1024);
        type Key = (u32, u32, u32);
        type Values = Vec<(Key, Vec<u32>)>;
        let gather = |ranges: &[(u32, u32)]| -> Values {
            let mut values = Vec::new();
            let mut push = |sample: u32, dimension: u32, bits: Vec<u32>| {
                values.push(((sample, dimension, 0), bits));
            };
            for (start, end) in ranges {
                for sample in *start..*end {
                    let index = blue_noise_index(rng_pixel, sample, sequence_length);
                    // Pixel filter: 2D at dimension 0.
                    push(sample, 0, path_rng_2d(index, 0).map(f32::to_bits).to_vec());
                    // Primary: light 3D at 17, BSDF 3D at 19, wavelength 1D at 28.
                    push(
                        sample,
                        17,
                        path_rng_3d(index, 17).map(f32::to_bits).to_vec(),
                    );
                    push(
                        sample,
                        19,
                        path_rng_3d(index, 19).map(f32::to_bits).to_vec(),
                    );
                    push(sample, 28, vec![path_rng_1d(index, 28).to_bits()]);
                    for bounce in 0..8_u32 {
                        let offset = PRNG_BOUNCE_NUM * (bounce + 2);
                        push(
                            sample,
                            offset + PRNG_LIGHT,
                            path_rng_3d(index, offset + PRNG_LIGHT)
                                .map(f32::to_bits)
                                .to_vec(),
                        );
                        push(
                            sample,
                            offset + PRNG_SURFACE_BSDF,
                            path_rng_3d(index, offset + PRNG_SURFACE_BSDF)
                                .map(f32::to_bits)
                                .to_vec(),
                        );
                        push(
                            sample,
                            offset + PRNG_SURFACE_ALPHA,
                            vec![path_rng_1d(index, offset + PRNG_SURFACE_ALPHA).to_bits()],
                        );
                        push(
                            sample,
                            offset + PRNG_SURFACE_MIX,
                            vec![path_rng_1d(index, offset + PRNG_SURFACE_MIX).to_bits()],
                        );
                    }
                    // A transparent crossing advances the block by 16.
                    push(
                        sample,
                        64 + PRNG_SURFACE_BSDF,
                        path_rng_3d(index, 64 + PRNG_SURFACE_BSDF)
                            .map(f32::to_bits)
                            .to_vec(),
                    );
                }
            }
            values.sort_by_key(|entry| entry.0);
            values
        };
        let single = gather(&[(0, 1024)]);
        let batched = gather(&[(0, 7), (7, 300), (300, 1024)]);
        assert_eq!(single, batched);
        assert!(
            single
                .iter()
                .any(|entry| entry.0.1 == 64 + PRNG_SURFACE_BSDF)
        );
        assert!(single.iter().any(|entry| entry.0.1 == 147));
    }

    /// The values come from `hash_hp_uint` and `hash_hp_seeded_uint` of the
    /// Cycles source (`intern/cycles/util/hash.h`, Blender 4.5), compiled as C.
    #[test]
    fn the_hash_prospector_hashes_match_the_cycles_source() {
        for (word, expected) in [
            (0x0000_0001, 0xe02d_c198),
            (0x0000_0011, 0x043b_329f),
            (0x1234_5678, 0x1018_8d56),
            (0xdead_beef, 0x6cd5_b119),
            (0xffff_ffff, 0x3f4b_5d68),
        ] {
            assert_eq!(hash_hp_uint(word), expected, "{word:#x}");
        }
        for (word, seed, expected) in [
            (0x0000_0000, 0x0000_0001, 0x3d9e_4e87),
            (0x0000_0001, 0xdead_beef, 0x2769_b876),
            (0x0000_0021, 0xdead_beef, 0x20f2_7d27),
            (0x1234_5678, 0xa771_f873, 0x8b4c_c7a4),
        ] {
            assert_eq!(hash_hp_seeded_uint(word, seed), expected, "{word:#x}");
        }
    }

    /// Cycles hashes the offset with the seed `0xdeadbeef` and clears the two
    /// low bits. The hashes are those of the Cycles source, as above.
    #[test]
    fn a_subsurface_walk_starts_on_a_block_of_four() {
        for (offset, hash) in [(1, 0x2769_b876), (16, 0xaff2_4fc2), (33, 0x20f2_7d27)] {
            assert_eq!(subsurface_walk_offset(offset), hash / 4 * 4);
        }
    }

    /// The samplers read their seed and their dimension only as `seed ^
    /// hash(dimension)`. So a seed that swaps one dimension's hash for
    /// another's gives the other dimension's samples.
    #[test]
    fn a_seed_can_stand_in_for_another_dimension() {
        let index = blue_noise_index(path_rng_pixel(5, 7, 1), 42, 1024);
        let mask = u32::MAX;
        for (dimension, other) in [(3, 17), (19, 0), (33, 35)] {
            let seed = hash_hp_uint(dimension) ^ hash_hp_uint(other);
            assert_eq!(
                sobol_burley_sample_1d(index, dimension, seed, mask),
                path_rng_1d(index, other)
            );
            assert_eq!(
                sobol_burley_sample_2d(index, dimension, seed, mask),
                path_rng_2d(index, other)
            );
            assert_eq!(
                sobol_burley_sample_3d(index, dimension, seed, mask),
                path_rng_3d(index, other)
            );
            assert_eq!(
                sobol_burley_sample_4d(index, dimension, seed, mask),
                path_rng_4d(index, other)
            );
        }
    }

    /// Barycentric weights sum to one and put the triangle's corners back
    /// together at the point, inside the triangle and outside it.
    #[test]
    fn chart_weights_rebuild_their_point() {
        let uvs = [[0.2_f32, 0.1], [0.9, 0.3], [0.4, 0.8]];
        for point in [[0.45_f32, 0.4], [0.7, 0.35], [0.1, 0.9]] {
            let weights = chart_weights_raw(point, uvs).expect("a chart with an area");
            assert!((weights.iter().sum::<f32>() - 1.0).abs() < 1e-6);
            for axis in 0..2 {
                let rebuilt: f32 = (0..3)
                    .map(|corner| weights[corner] * uvs[corner][axis])
                    .sum();
                assert!(
                    (rebuilt - point[axis]).abs() < 1e-6,
                    "{point:?}: {weights:?}"
                );
            }
        }
    }

    #[test]
    fn a_chart_without_an_area_has_no_weights() {
        let line = [[0.25_f32, 0.25], [0.5, 0.5], [0.75, 0.75]];
        assert_eq!(chart_weights_raw([0.5, 0.5], line), None);
        // Twice the area is the product of the two legs, here the limit itself.
        let sliver = |leg: f32| [[0.0, 0.0], [leg, 0.0], [0.0, 1.0]];
        assert_eq!(
            chart_weights_raw([0.0, 0.25], sliver(1e-20)),
            Some([0.75, 0.0, 0.25])
        );
        assert_eq!(chart_weights_raw([0.0, 0.25], sliver(9e-21)), None);
    }

    /// One sample of the texel (5, 2) on a page of 16 by 8 texels, for a chart
    /// whose corners are given in texels.
    fn footprint(corners: [[f32; 2]; 3], sample: u32) -> Option<[f32; 3]> {
        let uvs = corners.map(|[x, y]| [x / 16.0, y / 8.0]);
        primary_footprint_weights(uvs, [5, 2], [16, 8], sample, 64, 0)
    }

    /// A chart that covers a whole texel takes each sample where the pixel
    /// filter puts it, so the weights rebuild that place.
    #[test]
    fn a_covered_texel_takes_every_sample_at_its_filter_point() {
        let corners = [[4.0_f32, 1.0], [9.0, 1.5], [4.5, 6.0]];
        for sample in 0..16 {
            let index = blue_noise_index(page_rng_pixel(5, 2, 8, 0), sample, 64);
            let offset = page_footprint_offset(index, sample);
            let weights = footprint(corners, sample).expect("a covered texel");
            for (axis, texel) in [5.0, 2.0].into_iter().enumerate() {
                let rebuilt: f32 = (0..3)
                    .map(|corner| weights[corner] * corners[corner][axis])
                    .sum();
                assert!(
                    (rebuilt - texel - offset[axis]).abs() < 1e-5,
                    "sample {sample}: {rebuilt} against {offset:?}"
                );
            }
        }
    }

    /// Cycles takes a point only when it is strictly inside the triangle, so a
    /// centre on an edge moves inside.
    #[test]
    fn a_centre_on_a_chart_edge_moves_inside() {
        let corners = [[5.5_f32, 2.0], [5.5, 3.0], [7.0, 2.5]];
        let weights = footprint(corners, 0).expect("half the texel is covered");
        assert!(weights.iter().all(|weight| *weight > 0.0), "{weights:?}");
    }

    /// The weights at a corner are one for the corner and zero for the others.
    #[test]
    fn a_sample_at_a_chart_corner_takes_that_corner() {
        // Every retry misses this chart, whose corner is the texel's centre.
        let tiny = [[5.5_f32, 2.5], [5.503, 2.5], [5.5, 2.503]];
        assert_eq!(footprint(tiny, 7), Some([1.0, 0.0, 0.0]));

        // On a page this wide the first centre lies inside the chart, at a
        // distance from the corner that is lost beside one.
        let side = 1 << 30;
        let centre = 0.5 / side as f32;
        let chart = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
        assert_eq!(
            primary_footprint_weights(chart, [0, 0], [side, side], 0, 1, 0),
            Some([1.0, centre, centre])
        );
    }

    /// Every retry misses a chart this small, so the sample falls back to the
    /// centre. A centre on the chart's edge still counts, up to a weight of
    /// one millionth below zero.
    #[test]
    fn a_chart_that_every_retry_misses_takes_the_centre() {
        let around = [[5.499_f32, 2.499], [5.503, 2.499], [5.499, 2.502]];
        let weights = footprint(around, 7).expect("the centre is inside");
        for (weight, expected) in weights.into_iter().zip([5.0, 3.0, 4.0]) {
            // The centre lies a quarter along one leg and a third along the
            // other: 1 - 1/4 - 1/3, 1/4 and 1/3, in twelfths.
            assert!((weight - expected / 12.0).abs() < 1e-3, "{weights:?}");
        }
        let edge = [[5.5_f32, 2.499], [5.503, 2.499], [5.5, 2.502]];
        assert!(footprint(edge, 7).is_some(), "the centre is on the edge");
        let beside = [[5.501_f32, 2.499], [5.504, 2.499], [5.501, 2.502]];
        assert_eq!(footprint(beside, 7), None, "the centre is outside");

        // A page this wide puts its first centre close enough to zero for a
        // weight of exactly the tolerance. The chart starts a gap above the
        // centre and ends at one, so the weight is -gap / (1 - gap).
        let side = 1 << 30;
        let centre = 0.5 / side as f32;
        let chart = |gap: f32| [[-0.5, centre + gap], [0.5, centre + gap], [-0.5, 1.0]];
        let weights = |gap| primary_footprint_weights(chart(gap), [0, 0], [side, side], 0, 1, 0);
        let limit = 9.99999e-7;
        let raw = chart_weights_raw([centre; 2], chart(limit)).expect("a chart with an area");
        assert_eq!(raw[2], -1e-6);
        assert!(weights(limit).is_some(), "at the tolerance");
        assert_eq!(weights(1.1e-6), None, "past the tolerance");
    }
}
