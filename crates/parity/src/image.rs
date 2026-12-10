//! Reading the radiance page and the chart mask.
//!
//! Both inputs are linear 32-bit float OpenEXRs. A radiance page holds RGB
//! channels. A mask file holds any number of channels; its first channel, in
//! the alphabetical order the EXR format stores, decides the chart: a non-zero
//! sample marks a texel the bake writes. A mask built from a glTF and a bake
//! description instead marks the texels the rasteriser covers for the selected
//! page, with no bake margin.
//!
//! Alignment contract. After reading, row 0 is the image's top row, the row a
//! glTF mesh samples at `v = 0`. The reader rearranges the file's scanline
//! blocks to that order and reports the file's line order. A file whose data
//! window starts anywhere but `(0, 0)`, or whose display window differs from
//! the data window, is refused rather than silently compared as a crop. A
//! vertically flipped image inside a top-down file, and a transposed square
//! mask, cannot be detected from shape or metadata; the glTF mask path is
//! therefore the aligned path to prefer, because it is aligned with the baker.

use std::path::Path;

use ::exr::math::Vec2;
use ::exr::meta::attribute::LineOrder;
use ::exr::meta::header::ImageAttributes;
use ::exr::prelude::{ReadChannels, ReadLayers, read};
use tandoor_core::bake::BakeDescription;
use tandoor_core::raster::rasterise;
use tandoor_core::scene::Scene;

use crate::error::ParityError;

/// The order in which the file stores its scanline blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowOrder {
    /// The file stores rows from the top down.
    Increasing,
    /// The file stores rows from the bottom up; the reader places each block
    /// at its image row, so the loaded page is top-down.
    Decreasing,
    /// The file does not state an order; the reader treats it as increasing.
    Unspecified,
}

impl RowOrder {
    fn from_exr(order: LineOrder) -> Self {
        match order {
            LineOrder::Increasing => Self::Increasing,
            LineOrder::Decreasing => Self::Decreasing,
            LineOrder::Unspecified => Self::Unspecified,
        }
    }

    /// The order's name in a message.
    pub fn label(self) -> &'static str {
        match self {
            Self::Increasing => "increasing",
            Self::Decreasing => "decreasing",
            Self::Unspecified => "unspecified (treated as increasing)",
        }
    }

    /// True when the loaded rows were rearranged from the file's block order.
    pub fn normalised(self) -> bool {
        matches!(self, Self::Decreasing)
    }
}

/// One linear RGB page, row-major, with row 0 at the image's top.
#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<[f32; 3]>,
    pub line_order: RowOrder,
}

impl Image {
    /// Build a page from pixels that are already top-down, such as a test
    /// fixture.
    pub fn from_pixels(width: usize, height: usize, pixels: Vec<[f32; 3]>) -> Self {
        Self {
            width,
            height,
            pixels,
            line_order: RowOrder::Increasing,
        }
    }

    /// Read a linear radiance EXR.
    ///
    /// `image` names the input in a failure, such as `the reference`.
    pub fn read(path: &Path, image: &'static str) -> Result<Self, ParityError> {
        let read = read()
            .no_deep_data()
            .largest_resolution_level()
            .rgba_channels(
                |size, _channels| Image {
                    width: size.width(),
                    height: size.height(),
                    pixels: vec![[0.0; 3]; size.width() * size.height()],
                    line_order: RowOrder::Increasing,
                },
                |page: &mut Image, position: Vec2<usize>, (r, g, b, _a): (f32, f32, f32, f32)| {
                    page.pixels[position.y() * page.width + position.x()] = [r, g, b];
                },
            )
            .first_valid_layer()
            .all_attributes()
            .from_file(path)
            .map_err(|source| ParityError::ReadExr {
                image,
                path: path.display().to_string(),
                source,
            })?;
        check_windows(
            image,
            &read.attributes,
            read.layer_data.attributes.layer_position,
            read.layer_data.size,
        )?;
        let line_order = RowOrder::from_exr(read.layer_data.encoding.line_order);
        let mut page = read.layer_data.channel_data.pixels;
        page.line_order = line_order;
        Ok(page)
    }

    /// A one-line description of the layout a comparison used.
    pub fn describe(&self) -> String {
        let normalisation = if self.line_order.normalised() {
            "rows normalised to top-down"
        } else {
            "rows in image order"
        };
        format!(
            "{} x {}, line order {}, {normalisation}, data window at (0, 0) matching the display window",
            self.width,
            self.height,
            self.line_order.label()
        )
    }

    /// Reject a page with a NaN or an infinity. A finite comparison is the only
    /// comparison a gate can trust.
    pub(crate) fn check_finite(&self, image: &'static str) -> Result<(), ParityError> {
        for (index, pixel) in self.pixels.iter().enumerate() {
            for &value in pixel {
                if !value.is_finite() {
                    return Err(ParityError::NonFinite {
                        image,
                        x: index % self.width.max(1),
                        y: index / self.width.max(1),
                        value,
                    });
                }
            }
        }
        Ok(())
    }
}

/// Where a mask came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaskSource {
    /// A mask EXR, with the file's line order.
    Exr { line_order: RowOrder },
    /// One rasterised page of a glTF scene and its bake description.
    Bake { page: usize },
    /// Every page texel, chosen with `--whole-page`.
    WholePage,
    /// A chart supplied directly by a caller.
    Chart,
    /// The candidate's chart mask: one byte for each texel, row 0 at v = 0.
    ChartFile,
}

/// The rectangle that holds every marked texel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaskBounds {
    pub min_x: usize,
    pub min_y: usize,
    pub max_x: usize,
    pub max_y: usize,
}

impl MaskBounds {
    fn label(self) -> String {
        format!(
            "x {}..={}, y {}..={}",
            self.min_x, self.max_x, self.min_y, self.max_y
        )
    }
}

/// Which page texels the comparison reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mask {
    pub width: usize,
    pub height: usize,
    /// True where the texel belongs to a chart.
    pub chart: Vec<bool>,
    pub source: MaskSource,
    /// The number of marked texels.
    pub lit: u64,
    /// The rectangle around the marked texels, or None for an empty mask.
    pub bounds: Option<MaskBounds>,
    /// A note when the mask was intersected with another chart set, such as
    /// the candidate's own chart mask.
    pub restriction: Option<String>,
}

impl Mask {
    /// Build a mask from a chart supplied by the caller.
    pub fn from_chart(width: usize, height: usize, chart: Vec<bool>) -> Self {
        assemble(width, height, chart, MaskSource::Chart)
    }

    /// Every texel belongs to the page. The caller chose `--whole-page`.
    pub fn whole(width: usize, height: usize) -> Self {
        assemble(
            width,
            height,
            vec![true; width * height],
            MaskSource::WholePage,
        )
    }

    /// Read a mask EXR. The first channel decides: a non-zero sample is a
    /// chart texel.
    pub fn read(path: &Path) -> Result<Self, ParityError> {
        Self::read_as(path, "the mask")
    }

    /// Read a mask EXR, naming it in a failure.
    pub fn read_as(path: &Path, image: &'static str) -> Result<Self, ParityError> {
        let read = read()
            .no_deep_data()
            .largest_resolution_level()
            .all_channels()
            .first_valid_layer()
            .all_attributes()
            .from_file(path)
            .map_err(|source| ParityError::ReadExr {
                image,
                path: path.display().to_string(),
                source,
            })?;
        check_windows(
            image,
            &read.attributes,
            read.layer_data.attributes.layer_position,
            read.layer_data.size,
        )?;
        let width = read.layer_data.size.width();
        let height = read.layer_data.size.height();
        let channel =
            read.layer_data
                .channel_data
                .list
                .first()
                .ok_or_else(|| ParityError::NoChannels {
                    path: path.display().to_string(),
                })?;
        let values: Vec<f32> = channel.sample_data.values_as_f32().collect();
        for (index, &value) in values.iter().enumerate() {
            if !value.is_finite() {
                return Err(ParityError::NonFinite {
                    image,
                    x: index % width.max(1),
                    y: index / width.max(1),
                    value,
                });
            }
        }
        let expected = width * height;
        if values.len() != expected {
            return Err(ParityError::MaskSamples {
                samples: values.len(),
                width,
                height,
                expected,
            });
        }
        let chart = values.into_iter().map(|value| value != 0.0).collect();
        let line_order = RowOrder::from_exr(read.layer_data.encoding.line_order);
        Ok(assemble(
            width,
            height,
            chart,
            MaskSource::Exr { line_order },
        ))
    }

    /// Rasterise one page of a glTF scene and mark its covered texels.
    pub fn from_bake(gltf: &Path, bake: &Path, page: usize) -> Result<Self, ParityError> {
        let description = BakeDescription::load(bake)?;
        let page_spec = description
            .pages
            .get(page)
            .ok_or(ParityError::MissingPage { page })?;
        let scene = Scene::load(gltf, page_spec)?;
        let raster = rasterise(&scene, page_spec)?;
        let cells = raster.width as usize * raster.height as usize;
        let chart = (0..cells)
            .map(|index| raster.covered[index / 8] & (1_u8 << (index % 8)) != 0)
            .collect();
        Ok(assemble(
            raster.width as usize,
            raster.height as usize,
            chart,
            MaskSource::Bake { page },
        ))
    }

    /// Read a candidate chart mask: one byte for each texel, row 0 at v = 0.
    ///
    /// The file carries no size, so the caller passes the candidate image's
    /// width and height and every byte must be 0 or 1.
    pub fn read_chart_file(path: &Path, width: usize, height: usize) -> Result<Self, ParityError> {
        let bytes = std::fs::read(path).map_err(|source| ParityError::ReadFile {
            image: "the candidate chart mask",
            path: path.display().to_string(),
            source,
        })?;
        let expected = width * height;
        if bytes.len() != expected {
            return Err(ParityError::ChartFileBytes {
                path: path.display().to_string(),
                bytes: bytes.len() as u64,
                width,
                height,
                expected,
            });
        }
        for (index, &value) in bytes.iter().enumerate() {
            if value > 1 {
                return Err(ParityError::ChartFileValue {
                    path: path.display().to_string(),
                    index,
                    value,
                });
            }
        }
        let chart = bytes.into_iter().map(|value| value != 0).collect();
        Ok(assemble(width, height, chart, MaskSource::ChartFile))
    }

    /// Keep only the texels that both this mask and the other mark.
    ///
    /// The comparison reads the reference's chart set restricted to the
    /// candidate's own charts, so a texel the candidate does not own cannot
    /// decide the gate.
    pub fn intersect(&self, other: &Mask, note: impl Into<String>) -> Result<Self, ParityError> {
        if self.width != other.width || self.height != other.height {
            return Err(ParityError::SizeMismatch {
                image: "the candidate chart mask",
                width: other.width,
                height: other.height,
                reference_width: self.width,
                reference_height: self.height,
            });
        }
        let chart = self
            .chart
            .iter()
            .zip(&other.chart)
            .map(|(first, second)| *first && *second)
            .collect();
        let mut mask = assemble(self.width, self.height, chart, self.source.clone());
        mask.restriction = Some(note.into());
        Ok(mask)
    }

    /// The number of chart texels.
    pub fn chart_texels(&self) -> u64 {
        self.lit
    }

    /// The chart without the texels an exclusion input marks.
    pub fn without(&self, exclude: &Mask) -> Result<Self, ParityError> {
        if self.width != exclude.width || self.height != exclude.height {
            return Err(ParityError::SizeMismatch {
                image: "the exclusion mask",
                width: exclude.width,
                height: exclude.height,
                reference_width: self.width,
                reference_height: self.height,
            });
        }
        let chart = self
            .chart
            .iter()
            .zip(&exclude.chart)
            .map(|(chart, excluded)| *chart && !*excluded)
            .collect();
        let mut mask = assemble(self.width, self.height, chart, self.source.clone());
        mask.restriction = self.restriction.clone();
        Ok(mask)
    }

    /// A one-line description of the mask, its count and its bounds.
    pub fn describe(&self) -> String {
        let bounds = self
            .bounds
            .map_or_else(|| "none".to_owned(), MaskBounds::label);
        let mut text = match self.source {
            MaskSource::Exr { .. } => format!(
                "EXR mask, {}, lit texels {}, bounds {}; an EXR mask cannot prove its orientation, so the glTF mask (--gltf/--bake) is the aligned path to prefer",
                self.layout(),
                self.lit,
                bounds
            ),
            MaskSource::Bake { page } => format!(
                "rasterised mask for page {page}, {}, covered texels {}, bounds {}",
                self.layout(),
                self.lit,
                bounds
            ),
            MaskSource::WholePage => format!(
                "whole page (explicit --whole-page), {}, every texel is chart",
                self.layout()
            ),
            MaskSource::Chart => format!(
                "supplied chart, {}, lit texels {}, bounds {}",
                self.layout(),
                self.lit,
                bounds
            ),
            MaskSource::ChartFile => format!(
                "candidate chart mask, {}, lit texels {}, bounds {}; row 0 is v = 0",
                self.layout(),
                self.lit,
                bounds
            ),
        };
        if let Some(restriction) = &self.restriction {
            text.push_str(&format!("; {restriction}"));
        }
        text
    }

    /// A one-line description of an exclusion input, with the same layout and
    /// window contract as a chart mask.
    pub fn describe_exclusion(&self) -> String {
        let bounds = self
            .bounds
            .map_or_else(|| "none".to_owned(), MaskBounds::label);
        match self.source {
            MaskSource::Exr { .. } => format!(
                "EXR mask, {}, excluded texels {}, bounds {}",
                self.layout(),
                self.lit,
                bounds
            ),
            _ => format!(
                "exclusion mask, {}, marked texels {}, bounds {}",
                self.layout(),
                self.lit,
                bounds
            ),
        }
    }

    /// The page size, line order, normalisation and window contract.
    fn layout(&self) -> String {
        match self.source {
            MaskSource::Exr { line_order } => {
                let normalisation = if line_order.normalised() {
                    "rows normalised to top-down"
                } else {
                    "rows in image order"
                };
                format!(
                    "{} x {}, line order {}, {normalisation}, data window at (0, 0) matching the display window",
                    self.width,
                    self.height,
                    line_order.label()
                )
            }
            MaskSource::ChartFile => format!("{} x {}, row 0 at v = 0", self.width, self.height),
            _ => format!("{} x {}", self.width, self.height),
        }
    }
}

fn assemble(width: usize, height: usize, chart: Vec<bool>, source: MaskSource) -> Mask {
    let mut lit = 0_u64;
    let mut bounds: Option<MaskBounds> = None;
    for (index, &marked) in chart.iter().enumerate() {
        if !marked {
            continue;
        }
        lit += 1;
        if width == 0 {
            continue;
        }
        let x = index % width;
        let y = index / width;
        bounds = Some(match bounds {
            None => MaskBounds {
                min_x: x,
                min_y: y,
                max_x: x,
                max_y: y,
            },
            Some(mut current) => {
                current.min_x = current.min_x.min(x);
                current.min_y = current.min_y.min(y);
                current.max_x = current.max_x.max(x);
                current.max_y = current.max_y.max(y);
                current
            }
        });
    }
    Mask {
        width,
        height,
        chart,
        source,
        lit,
        bounds,
        restriction: None,
    }
}

fn check_windows(
    image: &'static str,
    attributes: &ImageAttributes,
    layer_position: Vec2<i32>,
    layer_size: Vec2<usize>,
) -> Result<(), ParityError> {
    if layer_position != Vec2(0, 0) {
        return Err(ParityError::OffsetDataWindow {
            image,
            x: layer_position.x(),
            y: layer_position.y(),
        });
    }
    let display = attributes.display_window;
    if display.position != Vec2(0, 0) || display.size != layer_size {
        return Err(ParityError::DisplayWindow {
            image,
            x: display.position.x(),
            y: display.position.y(),
            width: display.size.width(),
            height: display.size.height(),
            data_width: layer_size.width(),
            data_height: layer_size.height(),
        });
    }
    Ok(())
}
