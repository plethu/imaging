// Copyright 2026 the Imaging Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

// Bitmap placement adapted from Glifo.
// Copyright 2025 the Vello Authors and the Parley Authors

use glifo::Glyph;
use imaging::GlyphRunRef;
use kurbo::{Affine, Point, Vec2};
use num_traits::ToPrimitive as _;
use skrifa::bitmap::{BitmapData, BitmapFormat, BitmapGlyph, BitmapStrikes, Origin};
use skrifa::instance::Size;
use skrifa::raw::TableProvider as _;
use skrifa::{FontRef, GlyphId, MetadataProvider as _};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct BitmapGlyphKey {
    font_id: u64,
    font_index: u32,
    glyph_id: u32,
    png_offset: usize,
}

pub(super) struct BitmapGlyphRun<'a> {
    font: FontRef<'a>,
    strikes: BitmapStrikes<'a>,
    font_id: u64,
    font_index: u32,
    font_data_address: usize,
    font_size: f32,
    positioning_transform: Affine,
    effective_transform: Affine,
    upem: f32,
    is_apple_color_emoji: bool,
}

impl<'a> BitmapGlyphRun<'a> {
    pub(super) fn new(run: &GlyphRunRef<'a>, font: FontRef<'a>) -> Option<Self> {
        let strikes = font.bitmap_strikes();
        let format = strikes.format()?;
        let upem = f32::from(font.head().ok()?.units_per_em());
        if upem <= 0.0 {
            return None;
        }
        let is_apple_color_emoji = format == BitmapFormat::Sbix
            && font
                .localized_strings(skrifa::string::StringId::POSTSCRIPT_NAME)
                .any(|name| name.chars().eq("AppleColorEmoji".chars()));

        let full_transform = run.transform * run.glyph_transform.unwrap_or(Affine::IDENTITY);
        let (effective_transform, font_size) = bitmap_draw_properties(run, full_transform)?;
        Some(Self {
            font,
            strikes,
            font_id: run.font.data.id(),
            font_index: run.font.index,
            font_data_address: run.font.data.as_ref().as_ptr().addr(),
            font_size,
            positioning_transform: run.transform.with_translation(Vec2::ZERO),
            effective_transform,
            upem,
            is_apple_color_emoji,
        })
    }

    pub(super) fn png(&self, glyph: Glyph) -> Option<(BitmapGlyphKey, BitmapGlyph<'a>, &'a [u8])> {
        let glyph_id = GlyphId::new(glyph.id);
        if self.font.color_glyphs().get(glyph_id).is_some() {
            return None;
        }
        let bitmap = self
            .strikes
            .glyph_for_size(Size::new(self.font_size), glyph_id)?;
        if bitmap.ppem_x <= 0.0 || bitmap.ppem_y <= 0.0 {
            return None;
        }
        let BitmapData::Png(png) = bitmap.data else {
            return None;
        };
        // The selected strike's data address distinguishes even strikes with the same ppem.
        let key = BitmapGlyphKey {
            font_id: self.font_id,
            font_index: self.font_index,
            glyph_id: glyph.id,
            png_offset: png.as_ptr().addr().checked_sub(self.font_data_address)?,
        };
        Some((key, bitmap, png))
    }

    pub(super) fn transform(
        &self,
        glyph: Glyph,
        bitmap: &BitmapGlyph<'_>,
        image_height: u32,
    ) -> Affine {
        let units_to_size = self.font_size / self.upem;
        // Apple applies a hardcoded shift to Apple Color Emoji.
        let outer_offset = if self.is_apple_color_emoji {
            Vec2::new(0.0, f64::from(self.font_size) / 8.0)
        } else {
            Vec2::new(
                f64::from(bitmap.bearing_x * units_to_size),
                -f64::from(bitmap.bearing_y * units_to_size),
            )
        };
        let origin_y = match bitmap.placement_origin {
            Origin::TopLeft => 0.0,
            Origin::BottomLeft => -f64::from(image_height),
        };
        let position = self.positioning_transform * Point::new(glyph.x.into(), glyph.y.into());
        (Affine::translate(position.to_vec2()) * self.effective_transform)
            .pre_translate(outer_offset)
            .pre_scale_non_uniform(
                f64::from(self.font_size / bitmap.ppem_x),
                f64::from(self.font_size / bitmap.ppem_y),
            )
            .pre_translate(Vec2::new(
                bitmap.inner_bearing_x.into(),
                (-bitmap.inner_bearing_y).into(),
            ))
            .pre_translate(Vec2::new(0.0, origin_y))
    }
}

// Match Glifo's scale absorption so we select the same strike as its uncached path.
fn bitmap_draw_properties(run: &GlyphRunRef<'_>, transform: Affine) -> Option<(Affine, f32)> {
    const TRANSFORM_TOLERANCE: f64 = 1.0 / 4096.0;
    let [a, b, c, d, x, y] = transform.as_coeffs();
    let hinted = run.pixel_snap.hints();
    let absorb_scale = a > 0.0
        && d > 0.0
        && (a - d).abs() <= TRANSFORM_TOLERANCE
        && b.abs() <= TRANSFORM_TOLERANCE
        && (hinted || c.abs() <= TRANSFORM_TOLERANCE);
    if !absorb_scale {
        return Some((transform, run.font_size));
    }
    let scale = d
        .to_f32()
        .filter(|scale| scale.is_finite() && *scale > 0.0)?;
    let skew = if hinted { c / d } else { 0.0 };
    Some((
        Affine::new([1.0, 0.0, skew, 1.0, x, y]),
        run.font_size * scale,
    ))
}
