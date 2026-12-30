//! Writing the linear radiance EXR.
//!
//! The file holds 32-bit float RGB scanlines. Its first row is the row a glTF
//! mesh samples at `v = 0`, which is the image's top row. Null3D's encoder reads
//! scanline files; it refuses tiled ones.

use std::path::Path;

use ::exr::image::{Blocks, Encoding, Image, SpecificChannels};
use ::exr::math::Vec2;
use ::exr::meta::attribute::{Compression, LineOrder};
use ::exr::prelude::WritableImage;
use thiserror::Error;

/// A radiance file that the baker cannot write.
#[derive(Debug, Error)]
pub enum ExrError {
    #[error("the image has {actual} texels, but the page holds {expected}")]
    Size { actual: usize, expected: usize },
    #[error("could not write {path}: {source}")]
    Write {
        path: String,
        source: ::exr::error::Error,
    },
}

/// Write a page's linear radiance as a 32-bit float RGB scanline OpenEXR.
pub fn write_radiance(
    path: impl AsRef<Path>,
    width: usize,
    height: usize,
    data: &[[f32; 4]],
) -> Result<(), ExrError> {
    write_rgb(path, width, height, data)
}

/// Write a page's direction map as a 32-bit float RGB scanline OpenEXR.
///
/// Each pixel holds a unit vector in the scene's world frame, or zero. The
/// channels are the vector's x, y and z. Null3D's encoder reads this file with
/// `--direction-axis y-up`.
pub fn write_direction(
    path: impl AsRef<Path>,
    width: usize,
    height: usize,
    data: &[[f32; 4]],
) -> Result<(), ExrError> {
    write_rgb(path, width, height, data)
}

fn write_rgb(
    path: impl AsRef<Path>,
    width: usize,
    height: usize,
    data: &[[f32; 4]],
) -> Result<(), ExrError> {
    let expected = width * height;
    if data.len() != expected {
        return Err(ExrError::Size {
            actual: data.len(),
            expected,
        });
    }
    let path = path.as_ref();
    let channels = SpecificChannels::rgb(|Vec2(x, y)| {
        let pixel: [f32; 4] = data[y * width + x];
        (pixel[0], pixel[1], pixel[2])
    });
    let encoding = Encoding {
        compression: Compression::ZIP16,
        blocks: Blocks::ScanLines,
        line_order: LineOrder::Increasing,
    };
    Image::from_encoded_channels((width, height), encoding, channels)
        .write()
        .to_file(path)
        .map_err(|source| ExrError::Write {
            path: path.display().to_string(),
            source,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mismatched_page_is_refused() {
        let result = write_radiance("/tmp/tandoor-never-written.exr", 2, 2, &[[0.0; 4]; 3]);
        assert!(matches!(result, Err(ExrError::Size { .. })));
    }

    #[test]
    fn a_direction_map_keeps_its_signed_vectors() {
        let path =
            std::env::temp_dir().join(format!("tandoor-direction-{}.exr", std::process::id()));
        let data = [[0.6, -0.8, 0.0, 1.0], [0.0, 0.28, -0.96, 1.0]];
        write_direction(&path, 2, 1, &data).expect("write the direction");
        let image = ::exr::prelude::read_first_rgba_layer_from_file(
            &path,
            |size, _| vec![[0.0_f32; 3]; size.area()],
            |pixels, place, (x, y, z, _): (f32, f32, f32, f32)| pixels[place.x()] = [x, y, z],
        )
        .expect("read the direction");
        let _ = std::fs::remove_file(&path);
        assert_eq!(
            image.layer_data.channel_data.pixels,
            [[0.6, -0.8, 0.0], [0.0, 0.28, -0.96]]
        );
    }
}
