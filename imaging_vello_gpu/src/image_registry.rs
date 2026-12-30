// Copyright 2026 the Imaging Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use crate::{Error, bitmap_glyphs::BitmapGlyphKey};
use imaging::render::ImageDataKey;
use peniko::ImageData;
use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::sync::Arc;
use vello_common::TextureId;
use vello_common::paint::{ImageSource, TextureRegion};
use vello_common::pixmap::Pixmap;

#[derive(Debug)]
pub(crate) struct ImageTexture {
    pub(crate) id: TextureId,
    pub(crate) binding: ImageTextureBinding,
    pub(crate) may_have_transparency: bool,
}

impl ImageTexture {
    pub(crate) fn source(&self) -> ImageSource {
        ImageSource::external_texture(self.id, TextureRegion::Full, self.may_have_transparency)
    }
}

#[derive(Debug)]
pub(crate) enum ImageTextureBinding {
    View(wgpu::TextureView),
    External {
        texture: wgpu::ExternalTexture,
        width: u32,
        height: u32,
    },
}

#[derive(Debug)]
pub(crate) struct ImageRegistry {
    next_id: u64,
    live: VecDeque<RegisteredImage>,
    bytes_used: u64,
    max_bytes: u64,
    #[cfg(test)]
    pub(crate) bitmap_decodes: usize,
}

impl Default for ImageRegistry {
    fn default() -> Self {
        Self::new(64 * 1024 * 1024)
    }
}

impl ImageRegistry {
    pub(crate) fn new(max_bytes: u64) -> Self {
        Self {
            next_id: 0,
            live: VecDeque::new(),
            bytes_used: 0,
            max_bytes,
            #[cfg(test)]
            bitmap_decodes: 0,
        }
    }

    // A texture keeps its ID across scenes and draw order changes. Luminance masks
    // allocate downwards from u64::MAX, so reserve the upper half for them.
    pub(crate) fn allocate_id(&mut self) -> TextureId {
        assert!(self.next_id < 1 << 63, "exhausted texture IDs");
        let id = TextureId(self.next_id);
        self.next_id += 1;
        id
    }

    pub(crate) fn begin_upload_session<'a>(
        &'a mut self,
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
    ) -> ImageUploadSession<'a> {
        // Retained scenes pin their textures even when the cache exceeds its budget.
        self.evict_unused(self.max_bytes);
        ImageUploadSession {
            registry: self,
            device,
            queue,
            pending: Vec::new(),
            pending_keys: HashMap::new(),
        }
    }

    fn evict_unused(&mut self, target_bytes: u64) {
        if self.bytes_used <= target_bytes {
            return;
        }
        self.live.retain(|image| {
            // Bitmap textures can leave the cache while encoded scenes still own them.
            let evictable =
                matches!(image.key, ImageKey::Bitmap(_)) || Arc::strong_count(&image.texture) == 1;
            if self.bytes_used > target_bytes && evictable {
                self.bytes_used -= image.bytes;
                false
            } else {
                true
            }
        });
    }

    #[cfg(test)]
    pub(crate) fn bytes_used(&self) -> u64 {
        self.bytes_used
    }

    pub(crate) fn clear(&mut self) {
        self.evict_unused(0);
    }
}

pub(crate) struct ImageUploadSession<'a> {
    registry: &'a mut ImageRegistry,
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    pending: Vec<PendingImage>,
    pending_keys: HashMap<ImageKey, usize>,
}

impl ImageUploadSession<'_> {
    pub(crate) fn resolve_image(&mut self, data: &ImageData) -> Result<Arc<ImageTexture>, Error> {
        let key = ImageKey::Image(ImageDataKey::from(data));
        if let Some(texture) = self.cached(key) {
            return Ok(texture);
        }

        self.check_size(data.width, data.height)?;
        if !matches!(
            data.format,
            peniko::ImageFormat::Rgba8 | peniko::ImageFormat::Bgra8
        ) || data.format.size_in_bytes(data.width, data.height) != Some(data.data.len())
        {
            return Err(Error::UnsupportedImageBrush);
        }
        let ImageSource::Pixmap(pixmap) = ImageSource::from_peniko_image_data(data) else {
            unreachable!("peniko image conversion always produces a pixmap");
        };
        self.upload(Some(key), pixmap)
    }

    pub(crate) fn resolve_bitmap(
        &mut self,
        key: BitmapGlyphKey,
        png: &[u8],
    ) -> Result<Option<Arc<ImageTexture>>, Error> {
        let key = ImageKey::Bitmap(key);
        if let Some(texture) = self.cached(key) {
            return Ok(Some(texture));
        }

        #[cfg(test)]
        {
            self.registry.bitmap_decodes += 1;
        }
        let Ok(pixmap) = Pixmap::from_png(Cursor::new(png)) else {
            return Ok(None);
        };
        self.upload(Some(key), Arc::new(pixmap)).map(Some)
    }

    fn cached(&mut self, key: ImageKey) -> Option<Arc<ImageTexture>> {
        if let Some(&index) = self.pending_keys.get(&key) {
            return Some(Arc::clone(&self.pending[index].texture));
        }

        let live = &mut self.registry.live;
        if let Some(image) = live.back().filter(|image| image.key == key) {
            return Some(Arc::clone(&image.texture));
        }
        let index = live.iter().rposition(|image| image.key == key)?;
        let image = live.remove(index)?;
        let texture = Arc::clone(&image.texture);
        live.push_back(image);
        Some(texture)
    }

    /// Upload pixels that no later scene will ask for.
    pub(crate) fn upload_once(&mut self, pixmap: Arc<Pixmap>) -> Result<Arc<ImageTexture>, Error> {
        self.upload(None, pixmap)
    }

    fn check_size(&self, width: u32, height: u32) -> Result<(), Error> {
        let limit = self
            .device
            .limits()
            .max_texture_dimension_2d
            .min(u32::from(u16::MAX));
        if width == 0 || height == 0 || width > limit || height > limit {
            return Err(Error::UnsupportedImageBrush);
        }
        Ok(())
    }

    fn upload(
        &mut self,
        key: Option<ImageKey>,
        pixmap: Arc<Pixmap>,
    ) -> Result<Arc<ImageTexture>, Error> {
        let (width, height) = (u32::from(pixmap.width()), u32::from(pixmap.height()));
        self.check_size(width, height)?;
        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("imaging_vello_gpu inline image"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let texture = Arc::new(ImageTexture {
            id: self.registry.allocate_id(),
            binding: ImageTextureBinding::View(
                target.create_view(&wgpu::TextureViewDescriptor::default()),
            ),
            may_have_transparency: pixmap.may_have_transparency(),
        });
        if let Some(key) = key {
            self.pending_keys.insert(key, self.pending.len());
        }
        self.pending.push(PendingImage {
            key,
            texture: Arc::clone(&texture),
            pixmap,
            target,
        });
        Ok(texture)
    }

    /// Submit uploads and publish cache entries only after recording succeeds.
    pub(crate) fn finish(self) {
        if self.pending.is_empty() {
            return;
        }
        let mut uploaded_bitmap = false;
        for image in self.pending {
            let size = image.target.size();
            self.queue.write_texture(
                image.target.as_image_copy(),
                image.pixmap.data_as_u8_slice(),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size.width * 4),
                    rows_per_image: None,
                },
                size,
            );
            if let Some(key) = image.key {
                let bytes = u64::from(size.width) * u64::from(size.height) * 4;
                if matches!(key, ImageKey::Bitmap(_)) {
                    if bytes > self.registry.max_bytes {
                        continue;
                    }
                    uploaded_bitmap = true;
                }
                self.registry.bytes_used += bytes;
                self.registry.live.push_back(RegisteredImage {
                    key,
                    texture: image.texture,
                    bytes,
                });
            }
        }
        self.queue.submit([]);
        if uploaded_bitmap {
            self.registry.evict_unused(self.registry.max_bytes);
        }
    }
}

#[derive(Debug)]
struct PendingImage {
    /// `None` if the image isn't to be found again.
    key: Option<ImageKey>,
    texture: Arc<ImageTexture>,
    pixmap: Arc<Pixmap>,
    target: wgpu::Texture,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum ImageKey {
    Image(ImageDataKey),
    Bitmap(BitmapGlyphKey),
}

#[derive(Debug)]
struct RegisteredImage {
    key: ImageKey,
    texture: Arc<ImageTexture>,
    bytes: u64,
}
