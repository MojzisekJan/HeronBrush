//! Texture streaming: material images are decoded and mipped on worker threads when a
//! visible draw first needs them, uploaded within a per-frame budget, and evicted least
//! recently used when the textures outgrow a memory budget. Until a texture is resident
//! its draws show the material's average colour (from the material table), so a map
//! with ten thousand textures opens at once and costs only the memory of what is seen.
//!
//! The decision for per-material textures over arrays by size class: a draw is already
//! one (chunk, material) range, so arrays would save only the `set_bind_group` between
//! draws, which measured at about 0.35 µs each on Metal, some 3 ms of a 50k-brush frame's
//! 10 ms of encoding (see `docs/renderer-wgpu.md`, *Textures*), while arrays would force every
//! texture in a page to one size and format, and make eviction a page at a time. The
//! lever that pays is fewer draws: bindless textures with indirect draws, later.

use std::sync::mpsc;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Mutex};

use map_model::material::{Material, PixelInfo};

/// One level of a mip chain: width, height, RGBA8 texels.
pub(crate) type Mip = (u32, u32, Texels);

/// Share the decoded base until upload. Generated levels own their bytes directly.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Texels {
    Shared(map_model::material::PixelBytes),
    Owned(Vec<u8>),
}
impl std::ops::Deref for Texels {
    type Target = [u8];
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Shared(bytes) => bytes,
            Self::Owned(bytes) => bytes,
        }
    }
}

/// Asked of a worker: decode and mip one material.
struct Job {
    generation: u64,
    index: usize,
    material: Material,
}

/// What a worker made of a [`Job`].
pub(crate) struct Decoded {
    pub generation: u64,
    pub index: usize,
    /// The albedo's mips (sRGB, averaged in linear light); `None` if it did not decode.
    pub albedo: Option<Vec<Mip>>,
    /// The normal map's mips (linear) and whether its green channel points down.
    pub normal: Option<(Vec<Mip>, bool)>,
    pub pbr: Option<(Vec<Mip>, Vec<Mip>)>,
    pub sheen: Option<Vec<Mip>>,
    pub info: Option<PixelInfo>,
}

pub(crate) fn first_fitting_level(mips: &[Mip], limit: u32) -> usize {
    mips.iter()
        .position(|(w, h, _)| *w <= limit && *h <= limit)
        .unwrap_or(mips.len().saturating_sub(1))
}

impl Decoded {
    /// Count only levels that fit the device and will actually be uploaded.
    pub fn bytes(&self, limit: u32) -> u64 {
        let size = |mips: &Vec<Mip>| {
            mips[first_fitting_level(mips, limit)..]
                .iter()
                .map(|(_, _, data)| data.len() as u64)
                .sum::<u64>()
        };
        self.albedo.as_ref().map_or(0, size)
            + self.normal.as_ref().map_or(0, |(mips, _)| size(mips))
            + self.pbr.as_ref().map_or(0, |(orm, e)| size(orm) + size(e))
            + self.sheen.as_ref().map_or(0, size)
    }
}

/// Decodes and mips `material` (on whatever thread calls it).
pub(crate) fn decode(generation: u64, index: usize, material: &Material) -> Decoded {
    let albedo = material
        .pixels()
        .filter(|_| material.width > 0 && material.height > 0)
        .map(|pixels| {
            mip_levels(
                material.width,
                material.height,
                Texels::Shared(pixels),
                true,
            )
        });
    if albedo.is_none() {
        // No GPU texture can be created. Avoid decoding the remaining maps.
        return Decoded {
            generation,
            index,
            albedo,
            normal: None,
            pbr: None,
            sheen: None,
            info: material.info(),
        };
    }
    let normal = material
        .normal_map
        .as_ref()
        .filter(|n| n.width > 0 && n.height > 0)
        .and_then(|n| {
            let pixels = n.pixels()?;
            Some((
                mip_levels(n.width, n.height, Texels::Shared(pixels), false),
                n.flip_y,
            ))
        });
    let pbr = material.model_pbr.as_ref().map(|p| {
        let orm = p.preview_orm();
        let white = map_model::entity_model::Skin {
            width: 1,
            height: 1,
            pixels: vec![255; 4],
        };
        let e = p
            .emissive
            .as_deref()
            .filter(|skin| skin.has_rgba_pixels())
            .unwrap_or(&white);
        (
            mip_owned(orm.width, orm.height, orm.pixels, false),
            mip_chain(e.width, e.height, &e.pixels, true),
        )
    });
    Decoded {
        generation,
        index,
        albedo,
        normal,
        pbr,
        sheen: material
            .model_pbr
            .as_ref()
            .and_then(|p| p.preview_sheen())
            .map(|skin| mip_owned(skin.width, skin.height, skin.pixels, true)),
        info: material.info(),
    }
}

// A worker must always answer for a queued job, even if a decoder unwinds.
// The result carries the original epoch so normal failure handling can run.
#[cfg(not(target_arch = "wasm32"))]
fn run_job(
    job: Job,
    decoder: impl FnOnce(u64, usize, &Material) -> Decoded + std::panic::UnwindSafe,
) -> Decoded {
    let Job {
        generation,
        index,
        material,
    } = job;
    std::panic::catch_unwind(|| decoder(generation, index, &material)).unwrap_or(Decoded {
        generation,
        index,
        albedo: None,
        normal: None,
        pbr: None,
        sheen: None,
        info: None,
    })
}

/// The worker threads and the queues to and from them.
pub(crate) struct Workers {
    jobs: Option<mpsc::Sender<Job>>,
    results: mpsc::Receiver<Decoded>,
    // At most one deferred upload. Still counted as in flight.
    deferred: Option<Box<Decoded>>,
    /// Jobs sent and not yet taken back.
    pub in_flight: usize,
    /// The browser has no threads: there the queue, the way back and when the frame
    /// thread last stopped decoding, for [`Workers::next`] to decode a few each frame.
    #[cfg(target_arch = "wasm32")]
    inline: (
        mpsc::Receiver<Job>,
        mpsc::Sender<Decoded>,
        std::cell::Cell<Option<web_time::Instant>>,
    ),
}

impl Workers {
    /// Starts a few decoding threads: enough to keep up with a camera turning into new
    /// textures, few enough to leave the editor its cores.
    pub fn new() -> Self {
        let (jobs, inbox) = mpsc::channel::<Job>();
        // The frame may stop draining results (hidden tab, flat shading). Bound the
        // number of complete mip chains waiting in host memory. The browser decodes
        // on this same thread and must never block on a send.
        #[cfg(not(target_arch = "wasm32"))]
        let (done, results) = mpsc::sync_channel::<Decoded>(4);
        #[cfg(target_arch = "wasm32")]
        let (done, results) = mpsc::channel::<Decoded>();
        #[cfg(target_arch = "wasm32")]
        {
            Workers {
                jobs: Some(jobs),
                results,
                in_flight: 0,
                deferred: None,
                inline: (inbox, done, std::cell::Cell::new(None)),
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let inbox = Arc::new(Mutex::new(inbox));
            let threads = std::thread::available_parallelism()
                .map_or(2, |n| n.get())
                .saturating_sub(2)
                .clamp(1, 4);
            for n in 0..threads {
                let inbox = inbox.clone();
                let done = done.clone();
                let _ = std::thread::Builder::new()
                    .name(format!("texture decode {n}"))
                    .spawn(move || loop {
                        // The lock is held only to take a job, not while decoding it.
                        let job = match inbox.lock() {
                            Ok(inbox) => inbox.recv(),
                            Err(_) => return,
                        };
                        let Ok(job) = job else { return };
                        if done.send(run_job(job, decode)).is_err() {
                            return;
                        }
                    });
            }
            Workers {
                jobs: Some(jobs),
                results,
                in_flight: 0,
                deferred: None,
            }
        }
    }

    /// Queues `material` for decoding.
    pub fn request(&mut self, generation: u64, index: usize, material: Material) -> bool {
        if let Some(jobs) = &self.jobs {
            if jobs
                .send(Job {
                    generation,
                    index,
                    material,
                })
                .is_ok()
            {
                self.in_flight += 1;
                return true;
            }
        }
        false
    }

    /// Keep a ready item at the front for the next frame or offline drain.
    pub fn defer(&mut self, item: Decoded) {
        debug_assert!(self.deferred.is_none());
        self.deferred = Some(Box::new(item));
        self.in_flight += 1;
    }

    /// The next finished decode, if any.
    pub fn next(&mut self) -> Option<Decoded> {
        if let Some(done) = self.deferred.take() {
            self.in_flight -= 1;
            return Some(*done);
        }
        // In the browser, decode for about 8 ms once a frame (`next` is called in a loop).
        #[cfg(target_arch = "wasm32")]
        {
            const BUDGET: std::time::Duration = std::time::Duration::from_millis(8);
            let (queue, done, worked) = &self.inline;
            if worked.get().is_none_or(|at| at.elapsed() > BUDGET / 2) {
                let start = web_time::Instant::now();
                while start.elapsed() < BUDGET {
                    let Ok(job) = queue.try_recv() else { break };
                    let _ = done.send(decode(job.generation, job.index, &job.material));
                }
                worked.set(Some(web_time::Instant::now()));
            }
        }
        let done = self.results.try_recv().ok()?;
        self.in_flight = self.in_flight.saturating_sub(1);
        Some(done)
    }

    /// Wait for one of the outstanding jobs, for offline rendering only.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn wait_next(&mut self) -> Option<Decoded> {
        if self.in_flight == 0 {
            return None;
        }
        let done = match self.deferred.take() {
            Some(done) => *done,
            None => self.results.recv().ok()?,
        };
        self.in_flight -= 1;
        Some(done)
    }

    /// Whether decodes are still to come back.
    pub fn busy(&self) -> bool {
        self.in_flight > 0
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        // Closing the queue ends the threads once they finish what they hold.
        self.jobs.take();
    }
}

/// Box-filtered mips with alpha kept straight; averaged in linear light when the texels
/// are sRGB, plainly otherwise.
pub(crate) fn mip_chain(width: u32, height: u32, pixels: &[u8], srgb: bool) -> Vec<Mip> {
    // The material owns at least this many bytes (possibly with trailing data).
    let len = width as usize * height as usize * 4;
    mip_owned(width, height, pixels[..len].to_vec(), srgb)
}

/// The packed preview maps already own exactly the required number of bytes.
fn mip_owned(width: u32, height: u32, pixels: Vec<u8>, srgb: bool) -> Vec<Mip> {
    mip_levels(width, height, Texels::Owned(pixels), srgb)
}
fn mip_levels(width: u32, height: u32, pixels: Texels, srgb: bool) -> Vec<Mip> {
    use map_model::material::{linear_to_srgb, srgb_to_linear};
    debug_assert_eq!(pixels.len(), width as usize * height as usize * 4);
    let mut out = vec![(width, height, pixels)];
    if width == 1 && height == 1 {
        return out;
    }
    static SRGB: std::sync::LazyLock<[f32; 256]> =
        std::sync::LazyLock::new(|| std::array::from_fn(|c| srgb_to_linear(c as u8)));
    static LINEAR: std::sync::LazyLock<[f32; 256]> =
        std::sync::LazyLock::new(|| std::array::from_fn(|c| c as f32 / 255.0));
    let lut = if srgb { &*SRGB } else { &*LINEAR };
    while let Some((w, h, data)) = out.last() {
        if *w == 1 && *h == 1 {
            break;
        }
        let (w, h) = (*w, *h);
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let mut next = vec![0u8; nw as usize * nh as usize * 4];
        let even = w.is_multiple_of(2) && h.is_multiple_of(2);
        // Keep the 2x2 fast path. For a 2n+1 axis the exact box covers three
        // texels with weights (n-x, n, x+1) / (2n+1), including the last texel.
        let axis = |size: u32, at: u32| {
            let n = size / 2;
            if size == 1 {
                [1., 0., 0.]
            } else if size.is_multiple_of(2) {
                [0.5, 0.5, 0.]
            } else {
                [(n - at) as f32, n as f32, (at + 1) as f32].map(|v| v / size as f32)
            }
        };
        for y in 0..nh {
            for x in 0..nw {
                let mut sum = [0f32; 4];
                let i = (y as usize * w as usize + x as usize) * 8;
                let stride = w as usize * 4;
                let mut add = |index: usize, weight: f32| {
                    for c in 0..3 {
                        sum[c] += lut[data[index + c] as usize] * weight;
                    }
                    sum[3] += f32::from(data[index + 3]) * weight;
                };
                if even {
                    for offset in [0, 4, stride, stride + 4] {
                        add(i + offset, 0.25);
                    }
                } else {
                    let wx = axis(w, x);
                    for (dy, wy) in axis(h, y).into_iter().enumerate() {
                        if wy == 0. {
                            break;
                        }
                        for (dx, weight) in wx.into_iter().enumerate() {
                            if weight == 0. {
                                break;
                            }
                            add(i + dy * stride + dx * 4, weight * wy);
                        }
                    }
                }
                let o = (y as usize * nw as usize + x as usize) * 4;
                for c in 0..3 {
                    next[o + c] = if srgb {
                        linear_to_srgb(sum[c])
                    } else {
                        (sum[c] * 255.0 + 0.5) as u8
                    };
                }
                next[o + 3] = (sum[3] + 0.5) as u8;
            }
        }
        out.push((nw, nh, Texels::Owned(next)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owned_base_is_moved_and_gpu_budget_ignores_skipped_levels() {
        let pixels: Vec<u8> = (0..5 * 3 * 4).collect();
        let base = pixels.as_ptr();
        let chain = mip_owned(5, 3, pixels.clone(), false);
        assert_eq!(chain, mip_chain(5, 3, &pixels, false));
        let moved = mip_owned(5, 3, pixels, true);
        assert_eq!(moved[0].2.as_ptr(), base);
        let done = Decoded {
            generation: 1,
            index: 0,
            info: None,
            albedo: Some(chain.clone()),
            normal: Some((chain.clone(), true)),
            pbr: Some((chain, mip_chain(1, 1, &[255; 4], true))),
            sheen: Some(moved),
        };
        // 5x3, 2x1, 1x1 for four maps, plus a single white pixel.
        assert_eq!(done.bytes(5), 4 * (60 + 8 + 4) + 4);
        assert_eq!(done.bytes(2), 4 * (8 + 4) + 4);
        assert_eq!(done.bytes(1), 4 * 4 + 4);
    }

    #[test]
    fn mips_average_in_linear_light() {
        // Black and white texels average to linear grey 0.5, sRGB 188 -- not 128.
        let pixels = [
            0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255,
        ];
        let mips = mip_chain(2, 2, &pixels, true);
        assert_eq!(mips.len(), 2);
        assert_eq!(&mips[1].2[..], &[188, 188, 188, 255]);
        let plain = mip_chain(2, 2, &pixels, false);
        assert_eq!(&plain[1].2[..3], &[128, 128, 128]);
    }

    #[test]
    fn odd_dimensions_keep_both_edges_and_average_alpha() {
        let mut pixels = [0; 5 * 4];
        pixels[16..].fill(255);
        for (w, h) in [(5, 1), (1, 5)] {
            let mips = mip_chain(w, h, &pixels, false);
            assert_eq!(mips[1].2[..], [0, 0, 0, 0, 102, 102, 102, 102]);
            assert_eq!(mips[2].2[..], [51; 4]);
        }
        let mut pixels = [0; 3 * 3 * 4];
        pixels[32..].fill(255);
        assert_eq!(mip_chain(3, 3, &pixels, false)[1].2[..], [28; 4]);
    }

    #[test]
    fn invalid_images_fail_before_mipping_or_decoding_auxiliary_maps() {
        for (w, h) in [(0, 0), (1, 0), (3, 1), (u32::MAX, u32::MAX)] {
            let material = Material::rgba("m".into(), "m.png".into(), w, h, vec![0; 4]);
            let done = decode(1, 0, &material);
            assert_eq!(done.bytes(8192), 0);
            assert!(done.albedo.is_none());
        }
    }

    #[test]
    #[cfg(all(not(target_arch = "wasm32"), panic = "unwind"))]
    fn a_decoder_unwind_answers_the_correct_job_and_the_worker_can_continue() {
        let job = |index| Job {
            generation: 23,
            index,
            material: Material::rgba("m".into(), "m.png".into(), 1, 1, vec![255; 4]),
        };
        let failed = run_job(job(4), |_, _, _| panic!("decoder"));
        assert_eq!((failed.generation, failed.index), (23, 4));
        assert!(failed.albedo.is_none());
        let next = run_job(job(5), decode);
        assert!(next.albedo.is_some());
        let mut workers = Workers::new();
        workers.defer(failed);
        assert!(workers.busy());
        assert_eq!(workers.next().unwrap().index, 4);
        workers.defer(next);
        assert_eq!(workers.wait_next().unwrap().index, 5);
        assert!(!workers.busy());
    }

    #[test]
    fn a_worker_decodes_what_it_is_asked() {
        let mut workers = Workers::new();
        workers.request(
            7,
            3,
            Material::rgba(
                "red".into(),
                "red.png".into(),
                2,
                2,
                [255, 0, 0, 255].repeat(4),
            ),
        );
        let start = web_time::Instant::now();
        let done = loop {
            if let Some(done) = workers.next() {
                break done;
            }
            assert!(start.elapsed().as_secs() < 10, "no decode came back");
            std::thread::yield_now();
        };
        assert_eq!((done.generation, done.index), (7, 3));
        assert_eq!(done.albedo.unwrap().len(), 2);
        assert!(!workers.busy());
    }

    #[test]
    fn decoded_texture_keeps_the_shared_base_without_copying_pixels() {
        let pixels: Vec<u8> = (0..60).collect();
        let m = Material::rgba("m".into(), "m.png".into(), 5, 3, pixels);
        let source = m.pixels().unwrap();
        let done = decode(2, 7, &m);
        let levels = done.albedo.unwrap();
        assert_eq!(levels[0].2.as_ptr(), source.as_ptr());
        let reference = mip_chain(5, 3, &source, true);
        assert_eq!(levels.len(), reference.len());
        for ((w, h, bytes), (x, y, old)) in levels.iter().zip(reference) {
            assert_eq!((*w, *h), (x, y));
            assert_eq!(bytes[..], old[..]);
        }
    }
}
