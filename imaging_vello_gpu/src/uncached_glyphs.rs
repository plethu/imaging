// Copyright 2026 the Imaging Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Glyph runs drawn without Vello GPU's own glyph resources.
//!
//! Some fonts keep glyphs as bitmaps, emoji above all. Vello GPU can draw one from its glyph atlas
//! only, and panics on the pixmap that Glifo hands it otherwise. Here it is uploaded as an image.

use crate::Error;
use crate::image_registry::{ImageTexture, ImageUploadSession};
use core::ops::RangeInclusive;
use glifo::{
    AtlasCacher, AtlasPaint, AtlasSlot, DrawSink, Glyph, GlyphPrepCache, GlyphRenderError,
    GlyphRenderer, GlyphRun, GlyphRunBackend,
};
use kurbo::{Affine, BezPath, Rect};
use peniko::color::{AlphaColor, Srgb};
use peniko::{BlendMode, Color, FontData};
use skrifa::{FontRef, MetadataProvider as _};
use std::sync::Arc;
use vello_common::paint::{Image, ImageSource, PaintType, Tint};
use vello_gpu::Scene;

/// Whether a font keeps any of its glyphs as bitmaps.
pub(crate) fn has_bitmaps(font: &FontData) -> bool {
    FontRef::from_index(font.data.as_ref(), font.index)
        .is_ok_and(|font| font.bitmap_strikes().format().is_some())
}

/// A scene that takes the bitmaps of glyphs as textures.
pub(crate) struct GlyphScene<'a, 'b> {
    scene: &'a mut Scene,
    /// `None` for a sink without a renderer, which can't draw images.
    uploads: Option<&'a mut ImageUploadSession<'b>>,
    textures: Vec<Arc<ImageTexture>>,
    error: Option<Error>,
}

impl<'a, 'b> GlyphScene<'a, 'b> {
    pub(crate) fn new(
        scene: &'a mut Scene,
        uploads: Option<&'a mut ImageUploadSession<'b>>,
    ) -> Self {
        Self {
            scene,
            uploads,
            textures: Vec::new(),
            error: None,
        }
    }

    /// The textures that the scene needs to be rendered.
    pub(crate) fn finish(self) -> Result<Vec<Arc<ImageTexture>>, Error> {
        self.error.map_or(Ok(self.textures), Err)
    }

    fn upload(&mut self, source: ImageSource) -> Result<ImageSource, Error> {
        let ImageSource::Pixmap(pixmap) = source else {
            return Ok(source);
        };
        let uploads = self.uploads.as_mut().ok_or(Error::UnsupportedImageBrush)?;
        let texture = uploads.upload_once(pixmap)?;
        let source = texture.source();
        self.textures.push(texture);
        Ok(source)
    }
}

/// Draws glyph runs into a [`GlyphScene`], with a cache of its caller's.
pub(crate) struct UncachedGlyphBackend<'a, 'b, 'c> {
    pub(crate) scene: &'a mut GlyphScene<'b, 'c>,
    pub(crate) cache: &'a mut GlyphPrepCache,
}

impl<'a> GlyphRunBackend<'a> for UncachedGlyphBackend<'a, '_, '_> {
    fn atlas_cache(self, _enabled: bool) -> Self {
        self
    }

    fn fill_glyphs<G>(self, run: GlyphRun<'a>, glyphs: G) -> Result<(), GlyphRenderError>
    where
        G: Iterator<Item = Glyph> + Clone,
    {
        run.build(glyphs, self.cache.as_mut(), AtlasCacher::Disabled)
            .fill_glyphs(self.scene)
    }

    fn stroke_glyphs<G>(self, run: GlyphRun<'a>, glyphs: G) -> Result<(), GlyphRenderError>
    where
        G: Iterator<Item = Glyph> + Clone,
    {
        let mut run = run.build(glyphs, self.cache.as_mut(), AtlasCacher::Disabled);
        let stroke = self.scene.scene.stroke().clone();
        let mut adjusted = stroke.clone();
        adjusted.width *= run.stroke_adjustment();
        self.scene.scene.set_stroke(adjusted);
        let result = run.stroke_glyphs(self.scene);
        self.scene.scene.set_stroke(stroke);
        result
    }

    fn render_decoration<G>(
        self,
        run: GlyphRun<'a>,
        glyphs: G,
        x_range: RangeInclusive<f32>,
        baseline_y: f32,
        offset: f32,
        size: f32,
        buffer: f32,
    ) where
        G: Iterator<Item = Glyph> + Clone,
    {
        run.build(glyphs, self.cache.as_mut(), AtlasCacher::Disabled)
            .render_decoration(x_range, baseline_y, offset, size, buffer, self.scene);
    }
}

impl GlyphRenderer for GlyphScene<'_, '_> {
    type SavedState = <Scene as GlyphRenderer>::SavedState;

    fn set_paint_image(&mut self, mut image: Image) {
        match self.upload(image.image) {
            Ok(source) => {
                image.image = source;
                self.scene.set_paint(image);
            }
            Err(error) => {
                self.error.get_or_insert(error);
                self.scene.set_paint(Color::TRANSPARENT);
            }
        }
    }

    fn save_state(&mut self) -> Self::SavedState {
        GlyphRenderer::save_state(self.scene)
    }

    fn restore_state(&mut self, state: Self::SavedState) {
        GlyphRenderer::restore_state(self.scene, state);
    }

    fn stroke_path(&mut self, path: &BezPath) {
        self.scene.stroke_path(path);
    }

    fn set_tint(&mut self, tint: Option<Tint>) {
        self.scene.set_tint(tint);
    }

    fn get_context_color(&self) -> AlphaColor<Srgb> {
        self.scene.get_context_color()
    }

    fn current_paint(&self) -> &PaintType {
        self.scene.current_paint()
    }

    fn atlas_image_source(&self, atlas_slot: &AtlasSlot) -> ImageSource {
        self.scene.atlas_image_source(atlas_slot)
    }

    fn atlas_paint_transform(&self, atlas_slot: &AtlasSlot) -> Affine {
        self.scene.atlas_paint_transform(atlas_slot)
    }
}

impl DrawSink for GlyphScene<'_, '_> {
    fn set_transform(&mut self, transform: Affine) {
        self.scene.set_transform(transform);
    }

    fn set_paint(&mut self, paint: AtlasPaint) {
        self.scene.set_paint(paint);
    }

    fn set_paint_transform(&mut self, transform: Affine) {
        self.scene.set_paint_transform(transform);
    }

    fn fill_path(&mut self, path: &BezPath) {
        self.scene.fill_path(path);
    }

    fn fill_rect(&mut self, rect: &Rect) {
        self.scene.fill_rect(rect);
    }

    fn push_clip_layer(&mut self, clip: &BezPath) {
        self.scene.push_clip_layer(clip);
    }

    fn push_clip_path(&mut self, clip: &BezPath) {
        DrawSink::push_clip_path(self.scene, clip);
    }

    fn push_clip_rect(&mut self, clip: &Rect) {
        DrawSink::push_clip_rect(self.scene, clip);
    }

    fn push_blend_layer(&mut self, blend_mode: BlendMode) {
        self.scene.push_blend_layer(blend_mode);
    }

    fn pop_layer(&mut self) {
        self.scene.pop_layer();
    }

    fn pop_clip_path(&mut self) {
        DrawSink::pop_clip_path(self.scene);
    }

    fn width(&self) -> u16 {
        self.scene.width()
    }

    fn height(&self) -> u16 {
        self.scene.height()
    }
}
