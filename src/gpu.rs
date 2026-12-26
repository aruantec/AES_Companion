use super::*;
use wgpu::{util::DeviceExt, *};

struct Slot {
    buffer: Buffer,
    busy: AtomicBool,
}
enum Picture {
    Mapped(Arc<Slot>),
    Cpu(rgba::Planes),
}
pub(crate) struct Frame {
    source: Picture,
    pub size: [u32; 2],
    pub stamp: Instant,
}
impl Frame {
    pub fn cpu(p: rgba::Planes, size: [u32; 2], stamp: Instant) -> Self {
        Self {
            source: Picture::Cpu(p),
            size,
            stamp,
        }
    }
    pub fn with_planes<R>(&self, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
        match &self.source {
            Picture::Mapped(slot) => Some(f(&slot.buffer.slice(..).get_mapped_range().ok()?)),
            Picture::Cpu(p) => Some(f(&p.bytes)),
        }
    }
}
impl Drop for Frame {
    fn drop(&mut self) {
        if let Picture::Mapped(slot) = &self.source {
            slot.buffer.unmap();
            slot.busy.store(false, Release);
        }
    }
}

// Let unevenly spaced frames catch up, without feeding turbo output at
// hundreds of Hz. An early frame borrows time from the next interval.
#[derive(Default)]
pub(super) struct Pacing(Option<Instant>);
impl Pacing {
    pub fn accept(&mut self, now: Instant) -> bool {
        const PERIOD: Duration = Duration::from_nanos(16_666_667);
        let due = self.0.unwrap_or(now);
        if due > now + Duration::from_millis(12) {
            return false;
        }
        self.0 = Some((due + PERIOD).max(now + PERIOD - Duration::from_millis(4)));
        true
    }
}
struct Output {
    size: [u32; 2],
    dims: Buffer,
    storage: Buffer,
    ring: [Arc<Slot>; 3],
}
impl Output {
    fn new(device: &Device, size: [u32; 2]) -> Self {
        let bytes = size[0] as u64 * size[1] as u64 * 3 / 2;
        let alloc = |usage| {
            device.create_buffer(&BufferDescriptor {
                label: Some("AES remote I420"),
                size: bytes,
                usage,
                mapped_at_creation: false,
            })
        };
        let dims = device.create_buffer_init(&util::BufferInitDescriptor {
            label: None,
            usage: BufferUsages::UNIFORM,
            contents: bytemuck::cast_slice(&size),
        });
        Self {
            size,
            dims,
            storage: alloc(BufferUsages::STORAGE | BufferUsages::COPY_SRC),
            ring: std::array::from_fn(|_| {
                Arc::new(Slot {
                    buffer: alloc(BufferUsages::MAP_READ | BufferUsages::COPY_DST),
                    busy: AtomicBool::new(false),
                })
            }),
        }
    }
}

fn dimensions(aspect: f32, src: [u32; 2], step: u32) -> [u32; 2] {
    let ratio = if aspect.is_finite() && aspect > 0. {
        aspect
    } else {
        src[0] as f32 / src[1].max(1) as f32
    }
    .clamp(0.25, 4.);
    let index = (usize::from(src[1] <= 720) + step as usize).min(3);
    let height = [1080.0_f32, 720., 540., 360.][index];
    fit(ratio, height)
}

pub(super) fn fit(ratio: f32, height: f32) -> [u32; 2] {
    let width = (height * ratio).min(height * 16. / 9.);
    [
        ((width / 8.).round() as u32 * 8).max(16),
        ((width / ratio / 2.).round() as u32 * 2).max(16),
    ]
}

/// Per render device. Map on submit so the caller never waits for GPU completion.
pub struct Scanout {
    pipeline: ComputePipeline,
    sampler: Sampler,
    out: Option<Output>,
    last: Option<(u64, Instant)>,
    pacing: Pacing,
}
impl Scanout {
    pub fn new(device: &Device) -> Self {
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("AES remote scaler"),
            source: ShaderSource::Wgsl(include_str!("scale.wgsl").into()),
        });
        let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("AES remote I420"),
            module: &module,
            entry_point: Some("main"),
            layout: None,
            compilation_options: Default::default(),
            cache: None,
        });
        let sampler = device.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        Self {
            pipeline,
            sampler,
            out: None,
            last: None,
            pacing: Pacing::default(),
        }
    }
    pub fn record(
        &mut self,
        device: &Device,
        encoder: &mut CommandEncoder,
        source: &TextureView,
        src: [u32; 2],
        aspect: f32,
        seq: u64,
    ) {
        if !control::send_video() {
            return;
        }
        let Some(link) = HOST.lock().unwrap().clone() else {
            return;
        };
        let stamp = Instant::now();
        if let Some((prev, t)) = self.last
            && seq == prev
            && stamp.duration_since(t) < Duration::from_millis(350)
            && !link.force_idr.load(Relaxed)
        {
            return;
        }
        if !self.pacing.accept(stamp) {
            return;
        }
        let size = dimensions(aspect, src, link.quality_step.load(Relaxed));
        if self.out.as_ref().is_none_or(|o| o.size != size) {
            self.out = Some(Output::new(device, size))
        }
        let out = self.out.as_ref().unwrap();
        let Some(slot) = out
            .ring
            .iter()
            .find(|s| !s.busy.swap(true, AcqRel))
            .cloned()
        else {
            link.missed.fetch_add(1, Relaxed);
            return;
        };
        let bindings = device.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(source),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&self.sampler),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: out.storage.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: out.dims.as_entire_binding(),
                },
            ],
        });
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bindings, &[]);
            pass.dispatch_workgroups(size[0].div_ceil(64), size[1].div_ceil(16), 1);
        }
        self.last = Some((seq, stamp));
        encoder.copy_buffer_to_buffer(&out.storage, 0, &slot.buffer, 0, out.storage.size());
        let target = slot.buffer.clone();
        encoder.map_buffer_on_submit(&target, MapMode::Read, .., move |result| {
            if result.is_ok() {
                link.enqueue(Frame {
                    source: Picture::Mapped(slot),
                    size,
                    stamp,
                });
            } else {
                slot.busy.store(false, Release)
            }
        });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uneven_refresh_keeps_a_sixty_hz_stream() {
        let start = Instant::now();
        let mut pacing = Pacing::default();
        for n in 0..120 {
            let time = start + Duration::from_micros(n * 16667 + if n % 2 == 0 { 7000 } else { 0 });
            assert!(pacing.accept(time));
        }
        let mut turbo = Pacing::default();
        let sent = (0..1000)
            .filter(|n| turbo.accept(start + Duration::from_millis(*n)))
            .count();
        assert!((60..=61).contains(&sent));
    }
    #[test]
    fn keeps_display_shape_and_word_aligned_chroma() {
        assert_eq!(dimensions(4. / 3., [640, 448], 0), [960, 720]);
        assert_eq!(dimensions(16. / 9., [3840, 2160], 0), [1920, 1080]);
        assert_eq!(dimensions(16. / 9., [3840, 2160], 1), [1280, 720]);
        assert_eq!(dimensions(16. / 9., [1280, 720], 2), [640, 360]);
        assert_eq!(dimensions(0., [240, 320], 0), [544, 720]);
    }
}
