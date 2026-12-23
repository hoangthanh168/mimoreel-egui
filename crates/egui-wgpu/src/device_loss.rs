//! What [`crate::winit::Painter`] needs to go on after its [`wgpu::Device`] is lost: to notice it,
//! and to give a new device the textures the old one held.

use core::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use ahash::HashMap;
use epaint::{ColorImage, ImageData, ImageDelta, TextureId, textures::TextureOptions};

use crate::{RenderState, Renderer};

/// Frames in a row whose buffers could not be uploaded before the device is given up. The first
/// failure makes the buffers anew, so a second one is the device's.
const MAX_FAILED_UPLOADS: u32 = 2;

/// Knows whether one device is lost.
///
/// wgpu reports a lost device only to its device-lost callback, never to the uncaptured-error
/// handler, and it also counts a device that ran out of memory at a bad moment as lost.
#[derive(Default)]
pub(crate) struct DeviceWatch {
    lost: Arc<AtomicBool>,
    failed_uploads: u32,
}

impl DeviceWatch {
    /// Watch `device`, replacing its device-lost callback.
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let watch = Self::default();
        let lost = Arc::clone(&watch.lost);
        device.set_device_lost_callback(move |reason, message| {
            // Also called when the device is dropped, which is not worth an error.
            if reason == wgpu::DeviceLostReason::Destroyed {
                log::debug!("The graphics device was destroyed: {message}");
            } else {
                log::error!("The graphics device was lost ({reason:?}): {message}");
            }
            lost.store(true, Ordering::Relaxed);
        });
        watch
    }

    pub(crate) fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Relaxed) || MAX_FAILED_UPLOADS <= self.failed_uploads
    }

    pub(crate) fn mark_lost(&self) {
        self.lost.store(true, Ordering::Relaxed);
    }

    /// Note whether a frame's buffers could be uploaded.
    pub(crate) fn note_upload(&mut self, uploaded: bool) {
        self.failed_uploads = if uploaded {
            0
        } else {
            self.failed_uploads.saturating_add(1)
        };
    }
}

/// The current content of every texture egui manages, on the CPU.
///
/// egui sends each image once and nothing can be read back from a lost device, so without these
/// copies a new device would have no font atlas and no images. A whole image is shared with
/// whoever made it, not copied; its memory is kept until the texture is freed.
#[derive(Default)]
pub(crate) struct TextureCopies {
    images: HashMap<TextureId, (Arc<ColorImage>, TextureOptions)>,
}

impl TextureCopies {
    pub(crate) fn set(&mut self, id: TextureId, delta: &ImageDelta) {
        let ImageData::Color(patch) = &delta.image;
        let Some([x, y]) = delta.pos else {
            self.images.insert(id, (Arc::clone(patch), delta.options));
            return;
        };
        let Some((image, options)) = self.images.get_mut(&id) else {
            return; // An update to a texture that was never set.
        };
        *options = delta.options;
        let image = Arc::make_mut(image);
        let [patch_width, patch_height] = patch.size;
        let width = image.size[0];
        if patch_width == 0 || width < x + patch_width || image.size[1] < y + patch_height {
            return; // Outside the texture: the device refuses it too.
        }
        for (row, pixels) in patch.pixels.chunks_exact(patch_width).enumerate() {
            let start = (y + row) * width + x;
            if let Some(target) = image.pixels.get_mut(start..start + patch_width) {
                target.copy_from_slice(pixels);
            }
        }
    }

    pub(crate) fn free(&mut self, id: &TextureId) {
        self.images.remove(id);
    }

    /// Upload every texture to a new device.
    pub(crate) fn restore(&self, render_state: &RenderState) {
        let renderer: &mut Renderer = &mut render_state.renderer.write();
        #[expect(clippy::iter_over_hash_type)] // Order doesn't matter here
        for (id, (image, options)) in &self.images {
            renderer.update_texture(
                &render_state.device,
                &render_state.queue,
                *id,
                &ImageDelta::full(Arc::clone(image), *options),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        RendererOptions, ScreenDescriptor, UpdateBuffersError, WgpuConfiguration, WgpuSetup,
        WgpuSetupCreateNew,
    };
    use epaint::{ClippedPrimitive, Color32, Mesh, Primitive, Rect, pos2};

    /// A device of wgpu's no-op backend, which needs no GPU.
    fn noop() -> RenderState {
        let mut setup = WgpuSetupCreateNew::without_display_handle();
        setup.instance_descriptor.backends = wgpu::Backends::NOOP;
        setup.instance_descriptor.backend_options.noop.enable = true;
        let config = WgpuConfiguration {
            wgpu_setup: WgpuSetup::CreateNew(setup),
            ..Default::default()
        };
        pollster::block_on(async {
            let instance = config.wgpu_setup.new_instance().await;
            RenderState::create(&config, &instance, None, RendererOptions::default()).await
        })
        .expect("a no-op device")
    }

    fn triangle() -> Vec<ClippedPrimitive> {
        let mut mesh = Mesh::default();
        for pos in [pos2(0.0, 0.0), pos2(8.0, 0.0), pos2(0.0, 8.0)] {
            mesh.colored_vertex(pos, Color32::RED);
        }
        mesh.add_triangle(0, 1, 2);
        vec![ClippedPrimitive {
            clip_rect: Rect::EVERYTHING,
            primitive: Primitive::Mesh(mesh),
        }]
    }

    fn upload(state: &RenderState) -> Result<(), UpdateBuffersError> {
        let mut encoder = state.device.create_command_encoder(&Default::default());
        let screen = ScreenDescriptor {
            size_in_pixels: [8, 8],
            pixels_per_point: 1.0,
        };
        state
            .renderer
            .write()
            .update_buffers(
                &state.device,
                &state.queue,
                &mut encoder,
                &triangle(),
                &screen,
            )
            .map(|_| ())
    }

    fn image(size: [usize; 2], color: Color32) -> ImageData {
        ImageData::Color(Arc::new(ColorImage::filled(size, color)))
    }

    /// This closed the app: `update_buffers` panicked when wgpu had no staging buffer to give.
    #[test]
    fn uploading_to_a_lost_device_is_an_error_not_a_panic() {
        let state = noop();
        assert_eq!(upload(&state), Ok(()));

        state.device.destroy();
        let mut watch = DeviceWatch::default();
        for _ in 0..MAX_FAILED_UPLOADS {
            assert!(!watch.is_lost());
            let result = upload(&state);
            assert_eq!(result.as_ref().map_err(|err| err.contents), Err("index"));
            watch.note_upload(result.is_ok());
        }
        assert!(watch.is_lost(), "a device that keeps failing is given up");
    }

    #[test]
    fn one_failed_upload_is_forgiven() {
        let mut watch = DeviceWatch::default();
        watch.note_upload(false);
        watch.note_upload(true);
        watch.note_upload(false);
        assert!(!watch.is_lost());
    }

    #[test]
    fn the_device_lost_callback_is_noticed() {
        let state = noop();
        let watch = DeviceWatch::new(&state.device);
        assert!(!watch.is_lost());
        state.device.destroy();
        state.device.poll(wgpu::PollType::Poll).ok();
        assert!(watch.is_lost());
    }

    #[test]
    fn copies_follow_updates_and_frees() {
        let mut copies = TextureCopies::default();
        let (id, other) = (TextureId::Managed(0), TextureId::Managed(1));
        let options = TextureOptions::LINEAR;
        copies.set(
            id,
            &ImageDelta::full(image([4, 3], Color32::BLACK), options),
        );
        copies.set(
            id,
            &ImageDelta::partial([1, 1], image([2, 2], Color32::RED), options),
        );
        // Neither an update outside the texture nor one of an unknown texture does anything.
        copies.set(
            id,
            &ImageDelta::partial([3, 0], image([2, 1], Color32::BLUE), options),
        );
        copies.set(
            other,
            &ImageDelta::partial([0, 0], image([1, 1], Color32::BLUE), options),
        );

        let (copy, _) = &copies.images[&id];
        let red: Vec<usize> = (0..12)
            .filter(|i| copy.pixels[*i] == Color32::RED)
            .collect();
        assert_eq!(red, [5, 6, 9, 10]);
        assert!(!copy.pixels.contains(&Color32::BLUE));
        assert!(!copies.images.contains_key(&other));

        copies.free(&id);
        assert!(copies.images.is_empty());
    }

    #[test]
    fn a_new_device_gets_the_textures_back() {
        let mut copies = TextureCopies::default();
        let id = TextureId::Managed(7);
        copies.set(
            id,
            &ImageDelta::full(image([4, 4], Color32::RED), TextureOptions::NEAREST),
        );

        let new = noop();
        assert!(new.renderer.read().texture(&id).is_none());
        copies.restore(&new);
        assert!(new.renderer.read().texture(&id).is_some());
        assert_eq!(upload(&new), Ok(()));
    }
}
