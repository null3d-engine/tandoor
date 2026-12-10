//! Tests on synthetic pages written with the core EXR writer or, for layout
//! cases the core writer does not expose, the EXR crate directly.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ::exr::meta::attribute::LineOrder as ExrLineOrder;
use clap::Parser;

use crate::cli::{Cli, Command, summary};
use crate::error::ParityError;
use crate::heatmap::{BELOW_EPSILON, LEAK_ORANGE, NO_CHANGE, UNCOVERED, legend, write_heatmap};
use crate::image::{Image, Mask, MaskSource, RowOrder};
use crate::stats::{CompareOptions, compare, compare_with};

/// A temporary file that is removed when the test ends.
struct TempPath {
    path: PathBuf,
}

impl TempPath {
    fn new(extension: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let name = format!(
            "tandoor-parity-test-{}-{id}.{extension}",
            std::process::id()
        );
        Self {
            path: std::env::temp_dir().join(name),
        }
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn write_page(
    path: &Path,
    width: usize,
    height: usize,
    pixels: &[[f32; 3]],
    line_order: ExrLineOrder,
    position: (i32, i32),
) {
    use ::exr::image::{Blocks, Encoding, Image as ExrImage, Layer, SpecificChannels};
    use ::exr::math::Vec2 as ExrVec2;
    use ::exr::meta::attribute::Compression;
    use ::exr::meta::header::LayerAttributes;
    use ::exr::prelude::WritableImage;

    let channels = SpecificChannels::build()
        .with_channel::<f32>("R")
        .with_channel::<f32>("G")
        .with_channel::<f32>("B")
        .with_pixel_fn(|position: ExrVec2<usize>| {
            let pixel = pixels[position.y() * width + position.x()];
            (pixel[0], pixel[1], pixel[2])
        });
    let encoding = Encoding {
        compression: Compression::ZIP16,
        blocks: Blocks::ScanLines,
        line_order,
    };
    let attributes = LayerAttributes {
        layer_position: ExrVec2(position.0, position.1),
        ..Default::default()
    };
    let layer = Layer::new((width, height), attributes, encoding, channels);
    ExrImage::from_layer(layer)
        .write()
        .to_file(path)
        .expect("write the page");
}

fn write_page_with_display(
    path: &Path,
    width: usize,
    height: usize,
    pixels: &[[f32; 3]],
    display_width: usize,
    display_height: usize,
) {
    use ::exr::image::{Blocks, Encoding, Image as ExrImage, Layer, SpecificChannels};
    use ::exr::math::Vec2 as ExrVec2;
    use ::exr::meta::attribute::{Compression, IntegerBounds};
    use ::exr::meta::header::{ImageAttributes, LayerAttributes};
    use ::exr::prelude::WritableImage;

    let channels = SpecificChannels::build()
        .with_channel::<f32>("R")
        .with_channel::<f32>("G")
        .with_channel::<f32>("B")
        .with_pixel_fn(|position: ExrVec2<usize>| {
            let pixel = pixels[position.y() * width + position.x()];
            (pixel[0], pixel[1], pixel[2])
        });
    let encoding = Encoding {
        compression: Compression::ZIP16,
        blocks: Blocks::ScanLines,
        line_order: ExrLineOrder::Increasing,
    };
    let layer = Layer::new(
        (width, height),
        LayerAttributes::default(),
        encoding,
        channels,
    );
    let display = IntegerBounds::new(ExrVec2(0, 0), ExrVec2(display_width, display_height));
    ExrImage::from_layers(ImageAttributes::new(display), vec![layer])
        .write()
        .to_file(path)
        .expect("write the page with a display window");
}

fn write_rgb(path: &Path, width: usize, height: usize, value: impl Fn(usize, usize) -> [f32; 3]) {
    let pixels: Vec<[f32; 3]> = (0..width * height)
        .map(|index| value(index % width, index / width))
        .collect();
    write_page(
        path,
        width,
        height,
        &pixels,
        ExrLineOrder::Increasing,
        (0, 0),
    );
}

fn write_mask(path: &Path, width: usize, height: usize, values: &[f32]) {
    use ::exr::image::{Blocks, Encoding, Image as ExrImage, SpecificChannels};
    use ::exr::math::Vec2 as ExrVec2;
    use ::exr::meta::attribute::{Compression, LineOrder};
    use ::exr::prelude::WritableImage;

    let channels = SpecificChannels::build()
        .with_channel::<f32>("Y")
        .with_pixel_fn(|position: ExrVec2<usize>| (values[position.y() * width + position.x()],));
    let encoding = Encoding {
        compression: Compression::ZIP16,
        blocks: Blocks::ScanLines,
        line_order: LineOrder::Increasing,
    };
    ExrImage::from_encoded_channels((width, height), encoding, channels)
        .write()
        .to_file(path)
        .expect("write the mask");
}

fn write_two_channel_mask(
    path: &Path,
    width: usize,
    height: usize,
    first: &[f32],
    second: &[f32],
    line_order: ExrLineOrder,
) {
    use ::exr::image::{Blocks, Encoding, Image as ExrImage, SpecificChannels};
    use ::exr::math::Vec2 as ExrVec2;
    use ::exr::meta::attribute::Compression;
    use ::exr::prelude::WritableImage;

    let channels = SpecificChannels::build()
        .with_channel::<f32>("B")
        .with_channel::<f32>("R")
        .with_pixel_fn(|position: ExrVec2<usize>| {
            let index = position.y() * width + position.x();
            (first[index], second[index])
        });
    let encoding = Encoding {
        compression: Compression::ZIP16,
        blocks: Blocks::ScanLines,
        line_order,
    };
    ExrImage::from_encoded_channels((width, height), encoding, channels)
        .write()
        .to_file(path)
        .expect("write the two-channel mask");
}

fn read_pair(reference: &Path, candidate: &Path) -> (Image, Image) {
    (
        Image::read(reference, "the reference").expect("read the reference"),
        Image::read(candidate, "the candidate").expect("read the candidate"),
    )
}

#[test]
fn identical_pages_give_ratio_one_and_zero_error() {
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    let value = |x: usize, y: usize| {
        let n = (x + y) as f32 * 0.01;
        [0.1 + n, 0.2 + n, 0.3 + n]
    };
    write_rgb(&reference_file.path, 8, 8, value);
    write_rgb(&candidate_file.path, 8, 8, value);
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    let mask = Mask::whole(8, 8);

    let report = compare(&reference, &candidate, &mask, &CompareOptions::default())
        .expect("identical pages compare");

    assert_eq!(report.chart_texels, 64);
    assert_eq!(report.comparable_texels, 64);
    assert_eq!(report.comparable_share, 1.0);
    assert_eq!(report.excluded_share, 0.0);
    assert_eq!(report.reference_near_black_share, 0.0);
    assert_eq!(report.channel_comparable, [64; 3]);
    assert_eq!(report.near_black.texels, 0);
    assert!(report.near_black.worst.is_none());
    for ratio in report.channel_mean_ratio {
        assert!((ratio.expect("a ratio") - 1.0).abs() < 1e-12);
    }
    assert!(report.luminance_error.median.abs() < 1e-12);
    assert!(report.luminance_error.mean.abs() < 1e-12);
    assert!(report.luminance_error.p99_absolute < 1e-12);
    assert!(report.worst_texel.relative_error.abs() < 1e-12);
}

#[test]
fn a_uniform_scale_gives_that_ratio() {
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    let reference_value = |x: usize, _y: usize| [0.5 + x as f32 * 0.01, 0.7, 1.0];
    let candidate_value = |x: usize, y: usize| reference_value(x, y).map(|value| value * 1.01);
    write_rgb(&reference_file.path, 8, 8, reference_value);
    write_rgb(&candidate_file.path, 8, 8, candidate_value);
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    let mask = Mask::whole(8, 8);

    let report = compare(&reference, &candidate, &mask, &CompareOptions::default())
        .expect("a uniform scale compares");

    for ratio in report.channel_mean_ratio {
        assert!((ratio.expect("a ratio") - 1.01).abs() < 1e-6);
    }
    assert!((report.luminance_error.median - 0.01).abs() < 1e-6);
    assert!((report.luminance_error.mean - 0.01).abs() < 1e-6);
    assert!((report.luminance_error.p99_absolute - 0.01).abs() < 1e-6);
}

#[test]
fn one_hot_texel_leaves_the_median_and_moves_the_p99() {
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    write_rgb(&reference_file.path, 10, 5, |_, _| [1.0; 3]);
    write_rgb(&candidate_file.path, 10, 5, |x, y| {
        if (x, y) == (3, 2) { [2.0; 3] } else { [1.0; 3] }
    });
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    let mask = Mask::whole(10, 5);

    let report = compare(&reference, &candidate, &mask, &CompareOptions::default())
        .expect("the hot texel compares");

    assert_eq!(report.comparable_texels, 50);
    assert_eq!(report.luminance_error.median, 0.0);
    assert!((report.luminance_error.mean - 0.02).abs() < 1e-12);
    assert_eq!(report.luminance_error.p99_absolute, 1.0);
    assert_eq!((report.worst_texel.x, report.worst_texel.y), (3, 2));
    assert_eq!(report.worst_texel.relative_error, 1.0);
}

#[test]
fn the_mask_excludes_texels_and_zero_references_are_counted() {
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    write_rgb(&reference_file.path, 8, 8, |x, y| {
        if (x, y) == (0, 0) { [0.0; 3] } else { [1.0; 3] }
    });
    write_rgb(&candidate_file.path, 8, 8, |x, y| {
        if (x, y) == (0, 0) {
            [0.0; 3]
        } else if (x, y) == (7, 7) {
            [1000.0; 3]
        } else {
            [2.0; 3]
        }
    });
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    let mask = Mask::from_chart(8, 8, (0..64).map(|index| index % 8 < 4).collect());

    let report = compare(&reference, &candidate, &mask, &CompareOptions::default())
        .expect("the masked page compares");

    assert_eq!(report.chart_texels, 32);
    assert_eq!(report.page_texels, 64);
    assert_eq!(report.excluded_share, 0.5);
    assert_eq!(report.comparable_texels, 31);
    assert!((report.comparable_share - 31.0 / 32.0).abs() < 1e-12);
    assert_eq!(report.reference_below_epsilon, 1);
    assert_eq!(report.both_below_epsilon, 1);
    assert_eq!(report.near_black.texels, 1);
    assert_eq!(report.near_black.candidate_above_epsilon, 0);
    assert_eq!(report.near_black.candidate_luminance_max, Some(0.0));
    assert_eq!(report.near_black.worst.expect("a near-black texel").x, 0);
    for ratio in report.channel_mean_ratio {
        assert!((ratio.expect("a ratio") - 2.0).abs() < 1e-12);
    }
    // The 1000 in the excluded column must not reach the statistics.
    assert_eq!(report.worst_texel.relative_error, 1.0);
}

#[test]
fn the_block_table_holds_each_block_ratio() {
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    let scale = |x: usize, y: usize| {
        if x >= 64 && y < 64 {
            1.1
        } else if x < 64 && y >= 64 {
            0.9
        } else {
            1.0
        }
    };
    write_rgb(&reference_file.path, 128, 128, |_, _| [1.0; 3]);
    write_rgb(&candidate_file.path, 128, 128, |x, y| [scale(x, y); 3]);
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    let mask = Mask::whole(128, 128);

    let report = compare(&reference, &candidate, &mask, &CompareOptions::default())
        .expect("the blocked page compares");

    assert_eq!(report.blocks.size, 64);
    assert_eq!(report.blocks.columns, 2);
    assert_eq!(report.blocks.rows, 2);
    assert_eq!(report.blocks.count, 4);
    assert_eq!(report.blocks.blocks.len(), 4);
    for block in &report.blocks.blocks {
        let expected = f64::from(scale(block.x * 64, block.y * 64));
        assert_eq!(block.texels, 64 * 64);
        assert_eq!(block.comparable, [64 * 64; 3]);
        for ratio in block.mean_ratio {
            assert!((ratio.expect("a ratio") - expected).abs() < 1e-6);
        }
    }
    let worst = report.blocks.max_deviation.expect("a deviation");
    assert!((worst.deviation.abs() - 0.1).abs() < 1e-6);
    assert_eq!(report.blocks.blocks[worst.y * 2 + worst.x].x, worst.x);
}

#[test]
fn a_bright_candidate_in_a_near_black_reference_is_reported() {
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    write_rgb(&reference_file.path, 8, 2, |_, y| {
        if y == 0 { [1.0; 3] } else { [0.0; 3] }
    });
    write_rgb(&candidate_file.path, 8, 2, |x, y| {
        if y == 0 {
            [1.0; 3]
        } else if x == 0 {
            [0.5; 3]
        } else if x == 1 {
            [0.002; 3]
        } else {
            [0.0; 3]
        }
    });
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    let mask = Mask::whole(8, 2);

    let report = compare(&reference, &candidate, &mask, &CompareOptions::default())
        .expect("the leak page compares");

    assert_eq!(report.comparable_texels, 8);
    assert_eq!(report.comparable_share, 0.5);
    assert_eq!(report.reference_near_black_share, 0.5);
    assert_eq!(report.near_black.texels, 8);
    assert_eq!(report.near_black.candidate_above_epsilon, 2);
    let mean = report.near_black.candidate_luminance_mean.expect("a mean");
    assert!((mean - 0.06275).abs() < 1e-9, "mean {mean}");
    let mean_above = report
        .near_black
        .candidate_luminance_mean_above_epsilon
        .expect("a mean above the epsilon");
    assert!((mean_above - 0.251).abs() < 1e-9, "mean {mean_above}");
    assert_eq!(report.near_black.candidate_luminance_max, Some(0.5));
    let worst = report.near_black.worst.expect("a leak texel");
    assert_eq!((worst.x, worst.y), (0, 1));
    assert_eq!(worst.reference, [0.0; 3]);
    assert_eq!(worst.candidate, [0.5; 3]);

    let heatmap_file = TempPath::new("ppm");
    write_heatmap(
        &heatmap_file.path,
        &reference,
        &candidate,
        &mask,
        CompareOptions::default().epsilon,
        0.0,
    )
    .expect("write the leak heatmap");
    let bytes = std::fs::read(&heatmap_file.path).expect("read the heatmap");
    let header = b"P6\n8 2\n255\n";
    let pixels = &bytes[header.len()..];
    let bright = &pixels[8 * 3..8 * 3 + 3];
    let dim = &pixels[(8 + 1) * 3..(8 + 1) * 3 + 3];
    let dark = &pixels[(8 + 2) * 3..(8 + 2) * 3 + 3];
    for leak in [bright, dim] {
        assert_eq!(leak[0], 255);
        assert!(leak[1] > 128);
        assert!(leak[2] > 0);
        assert_ne!(leak, &BELOW_EPSILON[..]);
    }
    assert!(bright[2] > dim[2], "the brighter leak is closer to white");
    assert_eq!(dark, &BELOW_EPSILON[..]);
}

#[test]
fn a_small_comparable_share_fails_the_run() {
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    write_rgb(&reference_file.path, 10, 10, |x, y| {
        if (x, y) == (0, 0) { [1.0; 3] } else { [0.0; 3] }
    });
    write_rgb(&candidate_file.path, 10, 10, |x, y| {
        if (x, y) == (0, 0) { [1.0; 3] } else { [0.0; 3] }
    });
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    let mask = Mask::whole(10, 10);

    let error = compare(&reference, &candidate, &mask, &CompareOptions::default())
        .expect_err("a one per cent comparable set fails");
    assert!(matches!(
        error,
        ParityError::ComparableShare {
            comparable: 1,
            chart: 100,
            ..
        }
    ));

    let relaxed = CompareOptions {
        min_comparable_share: 0.0,
        ..CompareOptions::default()
    };
    let report = compare(&reference, &candidate, &mask, &relaxed).expect("a relaxed share passes");
    assert!((report.comparable_share - 0.01).abs() < 1e-12);
    assert!((report.reference_near_black_share - 0.99).abs() < 1e-12);
    assert_eq!(report.near_black.texels, 99);

    let stricter = CompareOptions {
        min_comparable_share: 0.2,
        ..CompareOptions::default()
    };
    assert!(matches!(
        compare(&reference, &candidate, &mask, &stricter),
        Err(ParityError::ComparableShare { .. })
    ));

    let invalid = CompareOptions {
        min_comparable_share: 1.5,
        ..CompareOptions::default()
    };
    assert!(matches!(
        compare(&reference, &candidate, &mask, &invalid),
        Err(ParityError::InvalidMinimumShare { .. })
    ));
}

#[test]
fn mismatched_sizes_and_non_finite_values_fail() {
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    write_rgb(&reference_file.path, 8, 8, |_, _| [1.0; 3]);
    write_rgb(&candidate_file.path, 4, 4, |_, _| [1.0; 3]);
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);

    let error = compare(
        &reference,
        &candidate,
        &Mask::whole(8, 8),
        &CompareOptions::default(),
    )
    .expect_err("a size mismatch fails");
    assert!(matches!(
        error,
        ParityError::SizeMismatch {
            image: "the candidate",
            width: 4,
            height: 4,
            reference_width: 8,
            reference_height: 8,
        }
    ));

    let error = compare(
        &reference,
        &reference,
        &Mask::whole(4, 4),
        &CompareOptions::default(),
    )
    .expect_err("a mask size mismatch fails");
    assert!(matches!(
        error,
        ParityError::SizeMismatch {
            image: "the mask",
            ..
        }
    ));

    let mut pixels = reference.pixels.clone();
    pixels[9][1] = f32::NAN;
    let broken = Image::from_pixels(8, 8, pixels);
    let error = compare(
        &broken,
        &reference,
        &Mask::whole(8, 8),
        &CompareOptions::default(),
    )
    .expect_err("a NaN fails");
    assert!(matches!(
        error,
        ParityError::NonFinite {
            image: "the reference",
            x: 1,
            y: 1,
            ..
        }
    ));
}

#[test]
fn a_mask_reads_its_first_channel_and_non_zero_marks_the_chart() {
    let mask_file = TempPath::new("exr");
    let values: Vec<f32> = (0..16)
        .map(|index| if index % 4 < 2 { 1.0 } else { 0.0 })
        .collect();
    write_mask(&mask_file.path, 4, 4, &values);

    let mask = Mask::read(&mask_file.path).expect("read the mask");
    assert_eq!((mask.width, mask.height), (4, 4));
    assert_eq!(mask.chart_texels(), 8);
    assert!(mask.chart[0]);
    assert!(!mask.chart[2]);
    assert_eq!(
        mask.bounds.expect("bounds"),
        crate::image::MaskBounds {
            min_x: 0,
            min_y: 0,
            max_x: 1,
            max_y: 3,
        }
    );
    assert!(mask.describe().contains("line order increasing"));
    assert!(mask.describe().contains("lit texels 8"));
    assert!(mask.describe().contains("glTF mask"));
    assert!(mask.describe().contains("aligned path to prefer"));
    assert!(
        mask.describe()
            .contains("data window at (0, 0) matching the display window")
    );

    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    write_rgb(&reference_file.path, 4, 4, |_, _| [1.0; 3]);
    write_rgb(&candidate_file.path, 4, 4, |_, _| [1.0; 3]);
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    let report = compare(&reference, &candidate, &mask, &CompareOptions::default())
        .expect("the mask compares");
    assert_eq!(report.chart_texels, 8);
    assert_eq!(report.excluded_share, 0.5);
}

#[test]
fn a_multi_channel_mask_uses_the_first_alphabetical_channel() {
    let mask_file = TempPath::new("exr");
    // Channel B holds the pattern and channel R its complement. B is the first
    // alphabetical channel, so reading R instead of B would invert the chart.
    let first: Vec<f32> = (0..16)
        .map(|index| if index % 4 < 2 { 1.0 } else { 0.0 })
        .collect();
    let second: Vec<f32> = first.iter().map(|value| 1.0 - value).collect();
    write_two_channel_mask(
        &mask_file.path,
        4,
        4,
        &first,
        &second,
        ExrLineOrder::Increasing,
    );

    let mask = Mask::read(&mask_file.path).expect("read the mask");
    assert_eq!(mask.width, 4);
    assert_eq!(mask.height, 4);
    assert_eq!(mask.chart_texels(), 8);
    for (index, &value) in first.iter().enumerate() {
        assert_eq!(mask.chart[index], value != 0.0, "texel {index}");
    }
}

#[test]
fn increasing_and_decreasing_line_order_read_identically() {
    let pixels: Vec<[f32; 3]> = (0..32)
        .map(|index| [index as f32 * 0.1, 0.5, 0.25])
        .collect();
    let increasing = TempPath::new("exr");
    let decreasing = TempPath::new("exr");
    write_page(
        &increasing.path,
        8,
        4,
        &pixels,
        ExrLineOrder::Increasing,
        (0, 0),
    );
    write_page(
        &decreasing.path,
        8,
        4,
        &pixels,
        ExrLineOrder::Decreasing,
        (0, 0),
    );

    let top_down = Image::read(&increasing.path, "the reference").expect("read increasing");
    let bottom_up = Image::read(&decreasing.path, "the candidate").expect("read decreasing");

    assert_eq!(top_down.pixels, pixels);
    assert_eq!(bottom_up.pixels, pixels, "a bottom-up file reads the same");
    assert_eq!(top_down.line_order, RowOrder::Increasing);
    assert_eq!(bottom_up.line_order, RowOrder::Decreasing);
    assert!(bottom_up.describe().contains("normalised to top-down"));
}

#[test]
fn a_reversed_file_reads_as_reversed_and_is_not_silently_unflipped() {
    let pixels: Vec<[f32; 3]> = (0..32)
        .map(|index| [index as f32 * 0.1, 0.5, 0.25])
        .collect();
    let mut reversed = Vec::with_capacity(pixels.len());
    for row in (0..4).rev() {
        reversed.extend_from_slice(&pixels[row * 8..(row + 1) * 8]);
    }
    let file = TempPath::new("exr");
    write_page(
        &file.path,
        8,
        4,
        &reversed,
        ExrLineOrder::Increasing,
        (0, 0),
    );

    let page = Image::read(&file.path, "the reference").expect("read the page");
    assert_eq!(page.pixels, reversed);
    assert!(page.describe().contains("rows in image order"));
}

#[test]
fn a_data_window_offset_is_refused() {
    let pixels = vec![[1.0; 3]; 16];
    let file = TempPath::new("exr");
    write_page(&file.path, 4, 4, &pixels, ExrLineOrder::Increasing, (2, 3));

    let error = Image::read(&file.path, "the reference").expect_err("an offset fails");
    assert!(matches!(
        error,
        ParityError::OffsetDataWindow {
            image: "the reference",
            x: 2,
            y: 3,
        }
    ));
}

#[test]
fn a_display_window_that_differs_from_the_data_window_is_refused() {
    let pixels = vec![[1.0; 3]; 16];
    let file = TempPath::new("exr");
    write_page_with_display(&file.path, 4, 4, &pixels, 6, 4);

    let error = Image::read(&file.path, "the reference").expect_err("a display mismatch fails");
    assert!(matches!(
        error,
        ParityError::DisplayWindow {
            image: "the reference",
            width: 6,
            height: 4,
            data_width: 4,
            data_height: 4,
            ..
        }
    ));
}

#[test]
fn the_heatmap_uses_the_fixed_scale_and_fails_on_non_finite() {
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    write_rgb(&reference_file.path, 5, 1, |x, _| {
        if x == 4 { [0.0; 3] } else { [1.0; 3] }
    });
    write_rgb(&candidate_file.path, 5, 1, |x, _| match x {
        1 => [1.2; 3],
        2 => [0.8; 3],
        4 => [0.0; 3],
        _ => [1.0; 3],
    });
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    let mask = Mask::from_chart(5, 1, vec![true, true, true, false, true]);
    let heatmap_file = TempPath::new("ppm");

    write_heatmap(
        &heatmap_file.path,
        &reference,
        &candidate,
        &mask,
        CompareOptions::default().epsilon,
        0.0,
    )
    .expect("write the heatmap");

    let bytes = std::fs::read(&heatmap_file.path).expect("read the heatmap");
    let header = b"P6\n5 1\n255\n";
    assert_eq!(&bytes[..header.len()], header);
    let pixels = &bytes[header.len()..];
    assert_eq!(pixels.len(), 15);
    assert_eq!(&pixels[0..3], &NO_CHANGE[..]);
    assert_eq!(&pixels[3..6], &[255, 0, 0][..]);
    assert_eq!(&pixels[6..9], &[0, 0, 255][..]);
    assert_eq!(&pixels[9..12], &UNCOVERED[..]);
    assert_eq!(&pixels[12..15], &BELOW_EPSILON[..]);

    let text = legend(5, 1, CompareOptions::default().epsilon, 0.0);
    assert!(text.contains("+10%"));
    assert!(text.contains("magenta"));
    assert!(text.contains("orange to white"));
    assert!(text.contains("logarithmically"));

    let mut broken = reference.clone();
    broken.pixels[0][0] = f32::NAN;
    let error = write_heatmap(
        &heatmap_file.path,
        &broken,
        &candidate,
        &mask,
        CompareOptions::default().epsilon,
        0.0,
    )
    .expect_err("a non-finite image fails the heatmap");
    assert!(matches!(
        error,
        ParityError::NonFinite {
            image: "the reference",
            ..
        }
    ));
}

#[test]
fn a_zero_candidate_is_a_full_negative_error() {
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    write_rgb(&reference_file.path, 4, 4, |_, _| [1.0; 3]);
    write_rgb(&candidate_file.path, 4, 4, |_, _| [0.0; 3]);
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);

    let report = compare(
        &reference,
        &candidate,
        &Mask::whole(4, 4),
        &CompareOptions::default(),
    )
    .expect("a zero candidate compares");

    assert_eq!(report.comparable_texels, 16);
    assert_eq!(report.candidate_below_epsilon, 16);
    assert_eq!(report.candidate_below_epsilon_compared, 16);
    for ratio in report.channel_mean_ratio {
        assert_eq!(ratio.expect("a ratio"), 0.0);
    }
    assert_eq!(report.luminance_error.median, -1.0);
    assert_eq!(report.luminance_error.p99_absolute, 1.0);
}

#[test]
fn the_demo_page_builds_a_rasterised_mask() {
    use tandoor_core::bake::BakeDescription;

    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/demo");
    let mut description = BakeDescription::load(fixture.join("demo-room.bake.json"))
        .expect("load the demo bake description");
    // The chart footprint is the same at a coarse page; the small side keeps
    // the test fast.
    description.pages[0].width = 256;
    description.pages[0].height = 256;
    let bake_file = TempPath::new("json");
    std::fs::write(
        &bake_file.path,
        serde_json::to_string_pretty(&description).expect("serialize the description"),
    )
    .expect("write the description");

    let mask = Mask::from_bake(&fixture.join("demo-room.glb"), &bake_file.path, 0)
        .expect("rasterise the demo page");
    assert_eq!((mask.width, mask.height), (256, 256));
    assert!(mask.chart_texels() > 0);
    assert!(mask.chart_texels() < 256 * 256);
    assert!(mask.bounds.is_some());
    assert_eq!(mask.source, MaskSource::Bake { page: 0 });
    assert!(mask.describe().contains("covered texels"));
}

#[test]
fn the_cli_requires_one_mask_source() {
    let plain = Cli::try_parse_from([
        "tandoor-parity",
        "compare",
        "--reference",
        "reference.exr",
        "--candidate",
        "candidate.exr",
    ])
    .expect("the minimal command parses");
    match plain.command {
        Command::Compare(args) => {
            assert!(args.mask.is_none());
            assert!(args.gltf.is_none());
            assert!(!args.whole_page);
            assert_eq!(args.block, 64);
            assert_eq!(args.page, 0);
            assert_eq!(args.min_comparable_share, 0.5);
        }
    }

    let baked = Cli::try_parse_from([
        "tandoor-parity",
        "compare",
        "--reference",
        "reference.exr",
        "--candidate",
        "candidate.exr",
        "--gltf",
        "scene.glb",
        "--bake",
        "bake.json",
        "--page",
        "2",
    ])
    .expect("the bake mask parses");
    match baked.command {
        Command::Compare(args) => {
            assert_eq!(args.page, 2);
            assert!(args.bake.is_some());
        }
    }

    let whole = Cli::try_parse_from([
        "tandoor-parity",
        "compare",
        "--reference",
        "reference.exr",
        "--candidate",
        "candidate.exr",
        "--whole-page",
        "--min-comparable-share",
        "0.9",
        "--max-exclusion-share",
        "0.25",
        "--floor",
        "0.05",
    ])
    .expect("the whole-page form parses");
    match whole.command {
        Command::Compare(args) => {
            assert!(args.whole_page);
            assert_eq!(args.min_comparable_share, 0.9);
            assert_eq!(args.max_exclusion_share, 0.25);
            assert_eq!(args.floor, 0.05);
        }
    }

    let excluded = Cli::try_parse_from([
        "tandoor-parity",
        "compare",
        "--reference",
        "reference.exr",
        "--candidate",
        "candidate.exr",
        "--whole-page",
        "--exclude",
        "exclude.exr",
    ])
    .expect("the exclusion form parses");
    match excluded.command {
        Command::Compare(args) => {
            assert_eq!(args.exclude, Some(std::path::PathBuf::from("exclude.exr")));
            assert!(args.whole_page);
        }
    }

    let composed = Cli::try_parse_from([
        "tandoor-parity",
        "compare",
        "--reference",
        "reference.exr",
        "--candidate",
        "candidate.exr",
        "--mask",
        "mask.exr",
        "--exclude",
        "exclude.exr",
    ])
    .expect("an exclusion composes with a chart mask");
    match composed.command {
        Command::Compare(args) => {
            assert!(args.mask.is_some());
            assert!(args.exclude.is_some());
        }
    }

    assert!(
        Cli::try_parse_from([
            "tandoor-parity",
            "compare",
            "--reference",
            "reference.exr",
            "--candidate",
            "candidate.exr",
            "--mask",
            "mask.exr",
            "--gltf",
            "scene.glb",
            "--bake",
            "bake.json",
        ])
        .is_err(),
        "a mask file and a bake mask cannot be given together"
    );
    assert!(
        Cli::try_parse_from([
            "tandoor-parity",
            "compare",
            "--reference",
            "reference.exr",
            "--candidate",
            "candidate.exr",
            "--whole-page",
            "--mask",
            "mask.exr",
        ])
        .is_err(),
        "--whole-page and a mask cannot be given together"
    );
    assert!(
        Cli::try_parse_from([
            "tandoor-parity",
            "compare",
            "--reference",
            "reference.exr",
            "--candidate",
            "candidate.exr",
            "--gltf",
            "scene.glb",
        ])
        .is_err(),
        "--gltf needs --bake"
    );
}

#[test]
fn a_transposed_square_chart_keeps_the_same_shape_and_count() {
    // A square mask that is transposed cannot be detected from its metadata:
    // the width, height and lit count are unchanged. This test pins the
    // documented limit; the glTF mask path is the one that is aligned by
    // construction.
    let chart: Vec<bool> = (0..16).map(|index| index % 3 == 0 || index == 1).collect();
    let transposed: Vec<bool> = (0..16)
        .map(|index| chart[(index % 4) * 4 + index / 4])
        .collect();
    let first = Mask::from_chart(4, 4, chart);
    let second = Mask::from_chart(4, 4, transposed);
    assert_eq!(
        (first.width, first.height, first.lit),
        (second.width, second.height, second.lit)
    );
}

#[test]
fn a_decreasing_mask_reads_its_first_channel_in_image_order() {
    let mask_file = TempPath::new("exr");
    // The first channel is lit only on the top row. A row flip would move the
    // chart to the bottom row, so this pins both the first-channel choice and
    // the decreasing-order normalisation.
    let first: Vec<f32> = (0..16)
        .map(|index| if index < 4 { 1.0 } else { 0.0 })
        .collect();
    let second: Vec<f32> = first.iter().map(|value| 1.0 - value).collect();
    write_two_channel_mask(
        &mask_file.path,
        4,
        4,
        &first,
        &second,
        ExrLineOrder::Decreasing,
    );

    let mask = Mask::read(&mask_file.path).expect("read the decreasing mask");
    assert_eq!((mask.width, mask.height), (4, 4));
    assert_eq!(mask.chart_texels(), 4);
    for (index, &value) in first.iter().enumerate() {
        assert_eq!(mask.chart[index], value != 0.0, "texel {index}");
    }
    assert_eq!(
        mask.bounds.expect("bounds"),
        crate::image::MaskBounds {
            min_x: 0,
            min_y: 0,
            max_x: 3,
            max_y: 0,
        }
    );
    assert_eq!(
        mask.source,
        MaskSource::Exr {
            line_order: RowOrder::Decreasing,
        }
    );
    let text = mask.describe();
    assert!(text.contains("line order decreasing"), "{text}");
    assert!(text.contains("rows normalised to top-down"), "{text}");
}

#[test]
fn the_leak_scale_hits_orange_just_above_epsilon_and_white_at_one() {
    let epsilon = CompareOptions::default().epsilon;
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    write_rgb(&reference_file.path, 2, 1, |_, _| [0.0; 3]);
    write_rgb(&candidate_file.path, 2, 1, |x, _| {
        if x == 0 {
            [(epsilon * 1.0001) as f32; 3]
        } else {
            [1.0; 3]
        }
    });
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    let mask = Mask::whole(2, 1);
    let heatmap_file = TempPath::new("ppm");

    write_heatmap(
        &heatmap_file.path,
        &reference,
        &candidate,
        &mask,
        epsilon,
        0.0,
    )
    .expect("write the endpoint heatmap");

    let bytes = std::fs::read(&heatmap_file.path).expect("read the heatmap");
    let pixels = &bytes[b"P6\n2 1\n255\n".len()..];
    assert_eq!(&pixels[0..3], &LEAK_ORANGE[..]);
    assert_eq!(&pixels[3..6], &[255, 255, 255][..]);
}

#[test]
fn excluded_texels_leave_the_means_and_counts() {
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    write_rgb(&reference_file.path, 8, 1, |_, _| [1.0; 3]);
    write_rgb(&candidate_file.path, 8, 1, |x, _| {
        if x < 2 { [1000.0; 3] } else { [2.0; 3] }
    });
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    let mask = Mask::whole(8, 1);
    let exclusion_file = TempPath::new("exr");
    let values: Vec<f32> = (0..8).map(|x| if x < 2 { 1.0 } else { 0.0 }).collect();
    write_mask(&exclusion_file.path, 8, 1, &values);
    let exclude = Mask::read(&exclusion_file.path).expect("read the exclusion mask");

    let options = CompareOptions {
        max_exclusion_share: 1.0,
        ..CompareOptions::default()
    };
    let report = compare_with(&reference, &candidate, &mask, Some(&exclude), &options)
        .expect("the exclusion compares");

    assert_eq!(report.chart_texels_before_exclusion, 8);
    assert_eq!(report.chart_texels, 6);
    assert_eq!(report.comparable_texels, 6);
    let exclusion = report.exclusion.expect("an exclusion");
    assert_eq!(exclusion.texels, 2);
    assert_eq!(exclusion.chart_texels, 2);
    assert!((exclusion.page_share - 0.25).abs() < 1e-12);
    assert!((exclusion.chart_share - 0.25).abs() < 1e-12);
    for ratio in report.channel_mean_ratio {
        assert_eq!(ratio.expect("a ratio"), 2.0);
    }
    assert_eq!(report.luminance_error.median, 1.0);
    assert_eq!(report.worst_texel.relative_error, 1.0);

    let text = exclude.describe_exclusion();
    assert!(text.contains("line order increasing"), "{text}");
    assert!(
        text.contains("data window at (0, 0) matching the display window"),
        "{text}"
    );
}

#[test]
fn an_all_excluded_page_fails_the_comparable_share_gate() {
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    write_rgb(&reference_file.path, 4, 4, |_, _| [1.0; 3]);
    write_rgb(&candidate_file.path, 4, 4, |_, _| [1.0; 3]);
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    let mask = Mask::whole(4, 4);
    let exclude = Mask::from_chart(4, 4, vec![true; 16]);

    let error = compare_with(
        &reference,
        &candidate,
        &mask,
        Some(&exclude),
        &CompareOptions::default(),
    )
    .expect_err("an all-excluded page has no basis");
    assert!(matches!(
        error,
        ParityError::ComparableShare {
            comparable: 0,
            chart: 16,
            ..
        }
    ));
}

#[test]
fn a_mismatched_exclusion_size_fails() {
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    write_rgb(&reference_file.path, 8, 8, |_, _| [1.0; 3]);
    write_rgb(&candidate_file.path, 8, 8, |_, _| [1.0; 3]);
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    let exclude = Mask::from_chart(4, 4, vec![false; 16]);

    let error = compare_with(
        &reference,
        &candidate,
        &Mask::whole(8, 8),
        Some(&exclude),
        &CompareOptions::default(),
    )
    .expect_err("a size mismatch fails");
    assert!(matches!(
        error,
        ParityError::SizeMismatch {
            image: "the exclusion mask",
            width: 4,
            height: 4,
            reference_width: 8,
            reference_height: 8,
        }
    ));
}

#[test]
fn the_exclusion_and_chart_masks_compose() {
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    write_rgb(&reference_file.path, 4, 4, |_, _| [1.0; 3]);
    write_rgb(&candidate_file.path, 4, 4, |x, _| {
        if x == 0 { [2.0; 3] } else { [1000.0; 3] }
    });
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    // The chart marks three columns; the exclusion removes the second and
    // third from those, leaving the first column.
    let mask = Mask::from_chart(4, 4, (0..16).map(|index| index % 4 < 3).collect());
    let exclude = Mask::from_chart(4, 4, (0..16).map(|index| index % 4 >= 1).collect());
    let options = CompareOptions {
        min_comparable_share: 0.0,
        max_exclusion_share: 1.0,
        ..CompareOptions::default()
    };

    let report = compare_with(&reference, &candidate, &mask, Some(&exclude), &options)
        .expect("the composed masks compare");

    assert_eq!(report.chart_texels_before_exclusion, 12);
    assert_eq!(report.chart_texels, 4);
    assert_eq!(report.comparable_texels, 4);
    let exclusion = report.exclusion.expect("an exclusion");
    assert_eq!(exclusion.texels, 12);
    assert_eq!(exclusion.chart_texels, 8);
    assert!((exclusion.page_share - 0.75).abs() < 1e-12);
    assert!((exclusion.chart_share - 8.0 / 12.0).abs() < 1e-12);
    assert_eq!(report.channel_comparable, [4; 3]);
    for share in report.channel_comparable_share {
        assert!((share - 4.0 / 12.0).abs() < 1e-12);
    }
    for ratio in report.channel_mean_ratio {
        assert_eq!(ratio.expect("a ratio"), 2.0);
    }
    assert_eq!(report.worst_texel.relative_error, 1.0);
}

#[test]
fn an_exclusion_over_the_cap_fails_the_run() {
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    write_rgb(&reference_file.path, 10, 10, |_, _| [1.0; 3]);
    write_rgb(&candidate_file.path, 10, 10, |_, _| [1.0; 3]);
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    let mask = Mask::whole(10, 10);

    let eleven = Mask::from_chart(10, 10, (0..100).map(|index| index < 11).collect());
    let error = compare_with(
        &reference,
        &candidate,
        &mask,
        Some(&eleven),
        &CompareOptions::default(),
    )
    .expect_err("eleven per cent is above the default cap");
    assert!(matches!(
        error,
        ParityError::ExclusionShare {
            removed: 11,
            chart: 100,
            ..
        }
    ));

    // Exactly at the cap is allowed: the check is "more than".
    let ten = Mask::from_chart(10, 10, (0..100).map(|index| index < 10).collect());
    let report = compare_with(
        &reference,
        &candidate,
        &mask,
        Some(&ten),
        &CompareOptions::default(),
    )
    .expect("ten per cent is at the cap");
    assert!((report.exclusion.expect("exclusion").chart_share - 0.10).abs() < 1e-12);

    let raised = CompareOptions {
        max_exclusion_share: 1.0,
        ..CompareOptions::default()
    };
    assert!(
        compare_with(&reference, &candidate, &mask, Some(&eleven), &raised).is_ok(),
        "a raised cap allows the exclusion"
    );

    let invalid = CompareOptions {
        max_exclusion_share: 1.5,
        ..CompareOptions::default()
    };
    assert!(matches!(
        compare_with(&reference, &candidate, &mask, Some(&ten), &invalid),
        Err(ParityError::InvalidMaximumExclusionShare { .. })
    ));
}

#[test]
fn the_summary_arithmetic_is_consistent_with_an_exclusion() {
    // 4 x 4 page. The chart marks three columns (12 texels). The exclusion
    // removes the middle column (4 texels), leaving 8. Of those, 6 are
    // comparable and 2 are near-black.
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    let value = |x: usize, y: usize| {
        if x == 1 {
            [1000.0; 3]
        } else if x == 2 && y >= 2 {
            [0.0; 3]
        } else {
            [1.0; 3]
        }
    };
    write_rgb(&reference_file.path, 4, 4, value);
    write_rgb(&candidate_file.path, 4, 4, value);
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    let mask = Mask::from_chart(4, 4, (0..16).map(|index| index % 4 < 3).collect());
    let exclude = Mask::from_chart(4, 4, (0..16).map(|index| index % 4 == 1).collect());
    let options = CompareOptions {
        max_exclusion_share: 1.0,
        ..CompareOptions::default()
    };

    let report = compare_with(&reference, &candidate, &mask, Some(&exclude), &options)
        .expect("the panel compares");
    let text = summary(&report, &reference, &candidate, &mask, Some(&exclude));

    // Page and chart-mask shares sum to 100.
    assert!(text.contains("page texels: 16\n"), "{text}");
    assert!(
        text.contains(
            "chart mask: 12 texels (75.00% of the page); outside the chart: 4 (25.00% of the page)"
        ),
        "{text}"
    );
    // User exclusion and the remaining chart sum to 100 of the pre-exclusion
    // chart.
    assert!(
        text.contains(
            "user exclusion: 4 texels marked (25.00% of the page); removed from the chart: 4 (33.33% of the chart before exclusion)"
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "chart texels after exclusion: 8 of 12 (66.67% of the chart before exclusion)"
        ),
        "{text}"
    );
    // The after chart splits 75/25 and sums to 100.
    assert!(
        text.contains(
            "comparable texels: 6 of 8 after exclusion (75.00% of the after chart; 50.00% of the chart before exclusion); minimum 50.00% of the chart before exclusion"
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "near-black chart texels: 2 of 8 after exclusion (25.00% of the after chart; 16.67% of the chart before exclusion)"
        ),
        "{text}"
    );
    // The pre-exclusion shares are 6/12 and 2/12, and with the removed 4/12
    // they sum to the whole chart.
    assert!((report.comparable_share - 0.5).abs() < 1e-12);
    assert!((report.reference_near_black_share - 2.0 / 12.0).abs() < 1e-12);
    let exclusion = report.exclusion.expect("an exclusion");
    assert!((exclusion.chart_share - 4.0 / 12.0).abs() < 1e-12);
    let sum = report.comparable_share + report.reference_near_black_share + exclusion.chart_share;
    assert!(
        (sum - 1.0).abs() < 1e-12,
        "the pre-exclusion shares sum to {sum}"
    );
}

#[test]
fn the_floor_raises_below_floor_values_before_the_statistics() {
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    write_rgb(&reference_file.path, 4, 1, |x, _| match x {
        0 => [0.01; 3],
        1 => [0.5; 3],
        2 => [1.0; 3],
        _ => [2.0; 3],
    });
    write_rgb(&candidate_file.path, 4, 1, |x, _| match x {
        0 => [0.09; 3],
        1 => [0.55; 3],
        2 => [1.0; 3],
        _ => [2.0; 3],
    });
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    let mask = Mask::whole(4, 1);

    let raw = compare(&reference, &candidate, &mask, &CompareOptions::default())
        .expect("the raw page compares");
    let raw_ratio = raw.channel_mean_ratio[0].expect("a ratio");
    assert!((raw_ratio - 3.025).abs() < 1e-6, "raw ratio {raw_ratio}");
    assert_eq!(raw.below_floor.reference, 0);
    assert!((raw.worst_texel.relative_error - 8.0).abs() < 1e-5);

    // Zero is the identity: an explicit floor of zero gives the raw report.
    let identity = compare(
        &reference,
        &candidate,
        &mask,
        &CompareOptions {
            floor: 0.0,
            ..CompareOptions::default()
        },
    )
    .expect("a zero floor compares");
    assert_eq!(identity.channel_mean_ratio, raw.channel_mean_ratio);
    assert_eq!(identity.below_floor.reference, 0);
    assert_eq!(identity.below_floor.either, 0);

    let options = CompareOptions {
        floor: 0.1,
        ..CompareOptions::default()
    };
    let report =
        compare(&reference, &candidate, &mask, &options).expect("the floored page compares");

    assert_eq!(report.floor, 0.1);
    let ratio = report.channel_mean_ratio[0].expect("a ratio");
    assert!((ratio - 1.025).abs() < 1e-6, "floored ratio {ratio}");
    // The above-floor texel keeps its 10 per cent error; the sub-floor texel
    // becomes the floor on both sides.
    assert!((report.worst_texel.relative_error - 0.1).abs() < 1e-6);
    assert_eq!((report.worst_texel.x, report.worst_texel.y), (1, 0));
    assert_eq!(report.below_floor.reference, 1);
    assert_eq!(report.below_floor.candidate, 1);
    assert_eq!(report.below_floor.both, 1);
    assert_eq!(report.below_floor.either, 1);
    assert!((report.below_floor.reference_share - 0.25).abs() < 1e-12);
    assert!((report.below_floor.either_share - 0.25).abs() < 1e-12);
}

#[test]
fn a_sub_floor_difference_is_hidden_but_the_counts_report_it() {
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    write_rgb(&reference_file.path, 2, 1, |x, _| {
        if x == 0 { [0.01; 3] } else { [1.0; 3] }
    });
    write_rgb(&candidate_file.path, 2, 1, |x, _| {
        if x == 0 { [0.09; 3] } else { [1.0; 3] }
    });
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    let mask = Mask::whole(2, 1);

    let raw = compare(&reference, &candidate, &mask, &CompareOptions::default())
        .expect("the raw page compares");
    assert!((raw.worst_texel.relative_error - 8.0).abs() < 1e-5);
    assert_eq!(raw.below_floor.reference, 0);

    let options = CompareOptions {
        floor: 0.1,
        ..CompareOptions::default()
    };
    let report =
        compare(&reference, &candidate, &mask, &options).expect("the floored page compares");

    assert_eq!(report.channel_mean_ratio[0], Some(1.0));
    assert_eq!(report.luminance_error.median, 0.0);
    assert_eq!(report.luminance_error.p99_absolute, 0.0);
    assert_eq!(report.worst_texel.relative_error, 0.0);
    // The report stores the floored values that were compared.
    assert_eq!(report.worst_texel.reference, [0.1; 3]);
    assert_eq!(report.worst_texel.candidate, [0.1; 3]);
    // The counts still show the sub-floor region on both sides.
    assert_eq!(report.below_floor.reference, 1);
    assert_eq!(report.below_floor.candidate, 1);
    assert_eq!(report.below_floor.both, 1);
    assert_eq!(report.below_floor.either, 1);
    assert!((report.below_floor.both_share - 0.5).abs() < 1e-12);

    // The heatmap agrees: the sub-floor difference is grey once floored, and
    // red when the floor is not applied.
    let floored_heatmap = TempPath::new("ppm");
    write_heatmap(
        &floored_heatmap.path,
        &reference,
        &candidate,
        &mask,
        options.epsilon,
        options.floor,
    )
    .expect("write the floored heatmap");
    let bytes = std::fs::read(&floored_heatmap.path).expect("read the heatmap");
    let pixels = &bytes[b"P6\n2 1\n255\n".len()..];
    assert_eq!(&pixels[0..3], &NO_CHANGE[..]);

    let raw_heatmap = TempPath::new("ppm");
    write_heatmap(
        &raw_heatmap.path,
        &reference,
        &candidate,
        &mask,
        options.epsilon,
        0.0,
    )
    .expect("write the raw heatmap");
    let bytes = std::fs::read(&raw_heatmap.path).expect("read the heatmap");
    let pixels = &bytes[b"P6\n2 1\n255\n".len()..];
    assert_eq!(&pixels[0..3], &[255, 0, 0][..]);
}

#[test]
fn a_negative_or_non_finite_floor_is_rejected() {
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    write_rgb(&reference_file.path, 2, 2, |_, _| [1.0; 3]);
    write_rgb(&candidate_file.path, 2, 2, |_, _| [1.0; 3]);
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    let mask = Mask::whole(2, 2);

    for floor in [-0.1, f64::NAN, f64::INFINITY, f64::MAX] {
        let options = CompareOptions {
            floor,
            ..CompareOptions::default()
        };
        let error =
            compare(&reference, &candidate, &mask, &options).expect_err("an invalid floor fails");
        assert!(
            matches!(error, ParityError::InvalidFloor { .. }),
            "floor {floor} gave {error:?}"
        );
    }
}

#[test]
fn the_floor_skips_excluded_texels() {
    let reference_file = TempPath::new("exr");
    let candidate_file = TempPath::new("exr");
    write_rgb(&reference_file.path, 4, 1, |x, _| {
        if x == 0 { [0.01; 3] } else { [1.0; 3] }
    });
    write_rgb(&candidate_file.path, 4, 1, |x, _| {
        if x == 0 { [0.09; 3] } else { [1.0; 3] }
    });
    let (reference, candidate) = read_pair(&reference_file.path, &candidate_file.path);
    let mask = Mask::whole(4, 1);
    let exclude = Mask::from_chart(4, 1, vec![true, false, false, false]);
    let options = CompareOptions {
        floor: 0.1,
        max_exclusion_share: 1.0,
        ..CompareOptions::default()
    };

    let report = compare_with(&reference, &candidate, &mask, Some(&exclude), &options)
        .expect("the floored exclusion compares");

    assert_eq!(report.chart_texels, 3);
    assert_eq!(report.comparable_texels, 3);
    assert_eq!(report.below_floor.reference, 0);
    assert_eq!(report.below_floor.either, 0);
    assert_eq!(report.channel_mean_ratio[0], Some(1.0));
}

#[test]
fn a_candidate_chart_file_reads_in_row_order() {
    let file = TempPath::new("bin");
    std::fs::write(&file.path, [0_u8, 1, 1, 0]).expect("write the chart");
    let mask = Mask::read_chart_file(&file.path, 2, 2).expect("read the chart");
    assert_eq!(mask.chart, vec![false, true, true, false]);
    assert_eq!(mask.chart_texels(), 2);
    assert!(
        mask.describe().contains("row 0 is v = 0"),
        "{}",
        mask.describe()
    );
}

#[test]
fn a_candidate_chart_file_rejects_a_wrong_size_and_a_second_value() {
    let file = TempPath::new("bin");
    std::fs::write(&file.path, [1_u8, 0, 1]).expect("write the chart");
    let error = Mask::read_chart_file(&file.path, 2, 2).expect_err("three bytes for four texels");
    assert!(
        matches!(error, ParityError::ChartFileBytes { .. }),
        "{error}"
    );

    std::fs::write(&file.path, [1_u8, 2, 0, 0]).expect("write the chart");
    let error = Mask::read_chart_file(&file.path, 2, 2).expect_err("two is not a chart bit");
    assert!(
        matches!(error, ParityError::ChartFileValue { .. }),
        "{error}"
    );
}

#[test]
fn an_intersection_keeps_only_the_shared_texels() {
    let reference = Mask::from_chart(2, 2, vec![true, true, false, false]);
    let candidate = Mask::from_chart(2, 2, vec![true, false, true, false]);
    let mask = reference
        .intersect(&candidate, "restricted to the candidate chart mask")
        .expect("intersect the masks");
    assert_eq!(mask.chart, vec![true, false, false, false]);
    assert_eq!(mask.chart_texels(), 1);
    assert!(
        mask.describe()
            .contains("restricted to the candidate chart mask"),
        "{}",
        mask.describe()
    );
}
