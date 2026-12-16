//! Material textures and the CPU sampler that the kernel mirrors.
//!
//! A material reads its base colour from an sRGB image and its metallic and
//! roughness from a linear image. The loader decodes both to eight-bit RGBA and
//! this module keeps the values, the sampler's wrap modes and the texture
//! coordinate transform. The kernel applies the same transform, wrap and
//! bilinear filter in `trace.wgsl`; base colour blends its encoded taps before
//! decoding the result. The analytic tests here pin the CPU side, and a GPU
//! test compares the two.
//!
//! The sampler reads level zero with bilinear filtering. A bake shades a point
//! at a light-map texel centre and has no ray differentials to pick a mip, so a
//! mip would blur the albedo by an amount that follows the light-map density
//! instead of the surface.

/// A decoded image, as straight eight-bit RGBA bytes.
#[derive(Debug, Clone)]
pub struct TextureImage {
    /// The glTF image's name, for messages.
    pub name: String,
    /// The image's texels across.
    pub width: u32,
    /// The image's texels down.
    pub height: u32,
    /// Row-major RGBA bytes. Base colour bytes are sRGB; other roles are
    /// linear.
    pub rgba: Vec<u8>,
}

impl TextureImage {
    /// Sample the base colour and return linear light.
    ///
    /// The four taps blend in their stored sRGB encoding and the blended colour
    /// decodes to linear light once. The GPU kernel follows the same order.
    pub fn sample_base(
        &self,
        uv: [f32; 2],
        wrap: [WrapMode; 2],
        transform: &TextureTransform,
    ) -> [f32; 3] {
        let (x0, x1, y0, y1, fx, fy) = taps(self.width, self.height, transform.apply(uv), wrap);
        let mut encoded = [0.0_f32; 3];
        for (x, y, weight) in [
            (x0, y0, (1.0 - fx) * (1.0 - fy)),
            (x1, y0, fx * (1.0 - fy)),
            (x0, y1, (1.0 - fx) * fy),
            (x1, y1, fx * fy),
        ] {
            let texel = self.texel(x, y);
            for (channel, total) in encoded.iter_mut().enumerate() {
                *total += f32::from(texel[channel]) / 255.0 * weight;
            }
        }
        encoded.map(srgb_to_linear)
    }

    /// Sample the green and blue channels as linear factors.
    ///
    /// glTF packs roughness in green and metallic in blue. The bytes are
    /// already linear, so the taps blend directly.
    pub fn sample_linear(
        &self,
        uv: [f32; 2],
        wrap: [WrapMode; 2],
        transform: &TextureTransform,
    ) -> [f32; 2] {
        let (x0, x1, y0, y1, fx, fy) = taps(self.width, self.height, transform.apply(uv), wrap);
        let mut total = [0.0_f32; 2];
        for (x, y, weight) in [
            (x0, y0, (1.0 - fx) * (1.0 - fy)),
            (x1, y0, fx * (1.0 - fy)),
            (x0, y1, (1.0 - fx) * fy),
            (x1, y1, fx * fy),
        ] {
            let texel = self.texel(x, y);
            total[0] += f32::from(texel[1]) / 255.0 * weight;
            total[1] += f32::from(texel[2]) / 255.0 * weight;
        }
        total
    }

    /// Sample the alpha channel.
    ///
    /// Alpha is not colour-encoded, so the taps blend directly. The kernel
    /// reads the same channel from its array for mask coverage and blend
    /// weighting.
    pub fn sample_alpha(
        &self,
        uv: [f32; 2],
        wrap: [WrapMode; 2],
        transform: &TextureTransform,
    ) -> f32 {
        let (x0, x1, y0, y1, fx, fy) = taps(self.width, self.height, transform.apply(uv), wrap);
        let mut total = 0.0_f32;
        for (x, y, weight) in [
            (x0, y0, (1.0 - fx) * (1.0 - fy)),
            (x1, y0, fx * (1.0 - fy)),
            (x0, y1, (1.0 - fx) * fy),
            (x1, y1, fx * fy),
        ] {
            total += f32::from(self.texel(x, y)[3]) / 255.0 * weight;
        }
        total
    }

    /// One texel's RGBA bytes, with the coordinates already in range.
    fn texel(&self, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * self.width + x) * 4) as usize;
        self.rgba[at..at + 4]
            .try_into()
            .expect("four channels per texel")
    }
}

/// A sampler's wrap mode for one axis, with glTF's numeric values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum WrapMode {
    /// Tile the image.
    Repeat = 0,
    /// Tile the image, mirroring every other copy.
    MirroredRepeat = 1,
    /// Hold the edge texel outside the unit interval.
    ClampToEdge = 2,
}

impl WrapMode {
    /// Wrap one coordinate into `[0, 1]`.
    pub fn apply(self, value: f32) -> f32 {
        match self {
            Self::Repeat => value - value.floor(),
            Self::MirroredRepeat => {
                let folded = value - 2.0 * (value * 0.5).floor();
                if folded > 1.0 { 2.0 - folded } else { folded }
            }
            Self::ClampToEdge => value.clamp(0.0, 1.0),
        }
    }

    /// The glTF sampler's mode.
    pub fn from_gltf(mode: gltf::texture::WrappingMode) -> Self {
        match mode {
            gltf::texture::WrappingMode::Repeat => Self::Repeat,
            gltf::texture::WrappingMode::MirroredRepeat => Self::MirroredRepeat,
            gltf::texture::WrappingMode::ClampToEdge => Self::ClampToEdge,
        }
    }
}

/// The affine transform that `KHR_texture_transform` applies to texture
/// coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextureTransform {
    /// The translation, as a fraction of the image size.
    pub offset: [f32; 2],
    /// The rotation in radians, counter-clockwise about the origin.
    pub rotation: f32,
    /// The scale factor for each axis.
    pub scale: [f32; 2],
}

impl Default for TextureTransform {
    fn default() -> Self {
        Self {
            offset: [0.0, 0.0],
            rotation: 0.0,
            scale: [1.0, 1.0],
        }
    }
}

impl TextureTransform {
    /// Apply the transform without wrapping.
    pub fn apply(&self, uv: [f32; 2]) -> [f32; 2] {
        let scaled = [uv[0] * self.scale[0], uv[1] * self.scale[1]];
        let (sin, cos) = self.rotation.sin_cos();
        [
            cos * scaled[0] - sin * scaled[1] + self.offset[0],
            sin * scaled[0] + cos * scaled[1] + self.offset[1],
        ]
    }

    /// Apply the transform and then each axis's wrap mode.
    pub fn apply_wrapped(&self, uv: [f32; 2], wrap: [WrapMode; 2]) -> [f32; 2] {
        let transformed = self.apply(uv);
        [wrap[0].apply(transformed[0]), wrap[1].apply(transformed[1])]
    }
}

/// The image and sampling settings that one material texture slot reads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaterialTextureRef {
    /// The index of the image in the scene's texture list.
    pub image: u32,
    /// The texture coordinate set, which the bake requires to be zero.
    pub uv_set: u32,
    /// The sampler's wrap mode for the u and v axes.
    pub wrap: [WrapMode; 2],
    /// The coordinate transform.
    pub transform: TextureTransform,
}

/// The sRGB transfer function, byte to linear light.
pub fn srgb_to_linear(value: f32) -> f32 {
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// The inverse of [`srgb_to_linear`].
pub fn linear_to_srgb(value: f32) -> f32 {
    if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

/// The bilinear taps and weights for one coordinate.
///
/// The mapping puts the first texel's centre at half a texel and holds the edge
/// texels outside the image, which is the sampler's clamp-to-edge behaviour.
fn taps(
    width: u32,
    height: u32,
    uv: [f32; 2],
    wrap: [WrapMode; 2],
) -> (u32, u32, u32, u32, f32, f32) {
    let x = uv[0] * width as f32 - 0.5;
    let y = uv[1] * height as f32 - 0.5;
    let base_x = x.floor();
    let base_y = y.floor();
    let fx = x - base_x;
    let fy = y - base_y;
    // Wrap each tap separately. A sampler wraps the filter footprint, not the
    // coordinate, so the taps that cross the repeat or mirror seam read the
    // texels on the other side instead of clamping to the edge.
    let tap = |index: f32, side: u32, mode: WrapMode| -> u32 {
        let coordinate = (index + 0.5) / side as f32;
        let wrapped = mode.apply(coordinate);
        ((wrapped * side as f32).floor() as i64).clamp(0, side as i64 - 1) as u32
    };
    (
        tap(base_x, width, wrap[0]),
        tap(base_x + 1.0, width, wrap[0]),
        tap(base_y, height, wrap[1]),
        tap(base_y + 1.0, height, wrap[1]),
        fx,
        fy,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
