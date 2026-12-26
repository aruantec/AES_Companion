//! Direct software scanout for games that already publish an RGBA image.
//! Use the 3DS LCD's integer multiples so the usual path needs no resampling.
use super::*;
use fast_image_resize::{
    FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer,
    images::{Image, ImageRef},
};
use yuv::{
    BufferStoreMut::Borrowed, YuvConversionMode, YuvPlanarImageMut, YuvRange, YuvStandardMatrix,
};

fn height(link: &Link) -> u32 {
    [960, 720, 480, 360][link.quality_step.load(Relaxed).min(3) as usize]
}
pub fn target_height() -> Option<u32> {
    if !control::send_video() {
        return None;
    }
    HOST.lock().unwrap().as_ref().map(|l| height(l))
}

type Pool = Arc<Mutex<Vec<Vec<u8>>>>;
pub(super) struct Planes {
    pub bytes: Vec<u8>,
    pool: Pool,
}
impl Drop for Planes {
    fn drop(&mut self) {
        let mut pool = self.pool.lock().unwrap();
        if pool.len() < 3 {
            pool.push(std::mem::take(&mut self.bytes));
        }
    }
}
#[derive(Default)]
pub struct RgbaFeed {
    scaler: Resizer,
    scratch: Vec<u8>,
    pool: Pool,
    pacing: gpu::Pacing,
}
impl RgbaFeed {
    pub fn publish(&mut self, src: &[u8], w: u32, h: u32) {
        if !control::send_video() || w == 0 || h == 0 || src.len() != w as usize * h as usize * 4 {
            return;
        }
        let Some(link) = HOST.lock().unwrap().clone() else {
            return;
        };
        let stamp = Instant::now();
        if !self.pacing.accept(stamp) {
            return;
        }
        let [width, height] = gpu::fit(w as f32 / h as f32, height(&link) as f32);
        let area = (width * height) as usize;
        let pixels = if [w, h] == [width, height] {
            src
        } else {
            self.scratch.resize(area * 4, 0);
            let Ok(input) = ImageRef::new(w, h, src, PixelType::U8x4) else {
                return;
            };
            let Ok(mut output) =
                Image::from_slice_u8(width, height, &mut self.scratch, PixelType::U8x4)
            else {
                return;
            };
            let opts = ResizeOptions::new()
                .resize_alg(ResizeAlg::Interpolation(FilterType::Bilinear))
                .use_alpha(false);
            if self.scaler.resize(&input, &mut output, &opts).is_err() {
                return;
            }
            &self.scratch[..]
        };
        let mut bytes = self.pool.lock().unwrap().pop().unwrap_or_default();
        bytes.resize(area * 3 / 2, 0);
        let (y, c) = bytes.split_at_mut(area);
        let (u, v) = c.split_at_mut(area / 4);
        let mut planes = YuvPlanarImageMut {
            y_plane: Borrowed(y),
            y_stride: width,
            u_plane: Borrowed(u),
            u_stride: width / 2,
            v_plane: Borrowed(v),
            v_stride: width / 2,
            width,
            height,
        };
        if yuv::rgba_to_yuv420(
            &mut planes,
            pixels,
            width * 4,
            YuvRange::Limited,
            YuvStandardMatrix::Bt709,
            YuvConversionMode::Balanced,
        )
        .is_ok()
        {
            link.enqueue(gpu::Frame::cpu(
                Planes {
                    bytes,
                    pool: self.pool.clone(),
                },
                [width, height],
                stamp,
            ));
        }
    }
}
