//! GPU readback shared by headless tests and interactive export. WebGPU
//! delivers mapping completions only after control returns to the browser.
use std::{sync::mpsc, task::Poll};

/// Width, height and tightly packed RGBA rows, top first.
pub enum ReadbackImage {
    /// Display-transformed bytes.
    Display(u32, u32, Vec<u8>),
    /// Unassociated scene-linear values.
    Hdr(u32, u32, Vec<f32>),
}

/// An in-progress export with one reusable staging buffer. Dropping this
/// object cancels the read. A late callback only owns its original sender.
pub struct Readback {
    device: wgpu::Device,
    queue: wgpu::Queue,
    source: wgpu::Texture,
    buffer: wgpu::Buffer,
    mapped: mpsc::Receiver<bool>,
    width: u32,
    height: u32,
    row: u32,
    row_bytes: u32,
    rows: u32,
    top: u32,
    result: Option<ReadbackImage>,
}

impl Readback {
    pub(super) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        source: &wgpu::Texture,
        (width, height): (u32, u32),
        hdr: bool,
    ) -> Option<Self> {
        let row_bytes = width.checked_mul(if hdr { 16 } else { 4 })?;
        let row = row_bytes.checked_next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)?;
        let rows = readback_rows(row, height, device.limits().max_buffer_size)?;
        let len = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        let result = if hdr {
            let mut data = Vec::new();
            data.try_reserve_exact(len).ok()?;
            ReadbackImage::Hdr(width, height, data)
        } else {
            let mut data = Vec::new();
            data.try_reserve_exact(len).ok()?;
            ReadbackImage::Display(width, height, data)
        };
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("render_wgpu readback"),
            size: u64::from(row) * u64::from(rows),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (tx, mapped) = mpsc::channel();
        let request = Self {
            device: device.clone(),
            queue: queue.clone(),
            source: source.clone(),
            buffer,
            mapped,
            width,
            height,
            row,
            row_bytes,
            rows,
            top: 0,
            result: Some(result),
        };
        request.submit(tx);
        Some(request)
    }

    fn count(&self) -> u32 {
        self.rows.min(self.height - self.top)
    }

    fn slice(&self) -> wgpu::BufferSlice<'_> {
        self.buffer
            .slice(..u64::from(self.row) * u64::from(self.count()))
    }

    fn submit(&self, tx: mpsc::Sender<bool>) {
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("render_wgpu readback"),
            });
        let mut copy = self.source.as_image_copy();
        copy.origin.y = self.top;
        encoder.copy_texture_to_buffer(
            copy,
            wgpu::TexelCopyBufferInfo {
                buffer: &self.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.row),
                    rows_per_image: Some(self.count()),
                },
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.count(),
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([encoder.finish()]);
        self.slice().map_async(wgpu::MapMode::Read, move |status| {
            let _ = tx.send(status.is_ok());
        });
    }

    /// Poll without blocking the event loop. Poll again on a later frame
    /// after Pending. Ready(None) means the read failed.
    pub fn poll(&mut self) -> Poll<Option<ReadbackImage>> {
        self.progress(wgpu::PollType::Poll)
    }

    pub(super) fn wait(mut self) -> Option<ReadbackImage> {
        loop {
            let mode = wgpu::PollType::Wait {
                submission_index: None,
                timeout: None,
            };
            if let Poll::Ready(result) = self.progress(mode) {
                return result;
            }
        }
    }

    fn progress(&mut self, mode: wgpu::PollType) -> Poll<Option<ReadbackImage>> {
        if self.device.poll(mode).is_err() {
            return Poll::Ready(None);
        }
        match self.mapped.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return Poll::Pending,
            Ok(true) => {}
            _ => return Poll::Ready(None),
        }
        let Some(mut image) = self.result.take() else {
            return Poll::Ready(None);
        };
        {
            let slice = self.slice();
            let Ok(data) = slice.get_mapped_range() else {
                self.buffer.unmap();
                return Poll::Ready(None);
            };
            for padded in data.chunks_exact(self.row as usize) {
                image.append(&padded[..self.row_bytes as usize]);
            }
        }
        self.buffer.unmap();
        self.top += self.count();
        if self.top == self.height {
            return Poll::Ready(Some(image));
        }
        self.result = Some(image);
        let (tx, rx) = mpsc::channel();
        self.mapped = rx;
        self.submit(tx);
        Poll::Pending
    }
}

impl ReadbackImage {
    fn append(&mut self, row: &[u8]) {
        match self {
            Self::Display(_, _, pixels) => pixels.extend_from_slice(row),
            Self::Hdr(_, _, pixels) => {
                for pixel in row.as_chunks::<16>().0 {
                    let rgba: [f32; 4] = std::array::from_fn(|i| {
                        f32::from_le_bytes(pixel[i * 4..i * 4 + 4].try_into().expect("four bytes"))
                    });
                    let alpha = rgba[3].clamp(0.0, 1.0);
                    pixels.extend(
                        rgba[..3]
                            .iter()
                            .map(|v| if alpha > 1e-6 { v / alpha } else { 0.0 }),
                    );
                    pixels.push(alpha);
                }
            }
        }
    }
}

#[test]
fn separate_strips_keep_row_order_and_unassociate_hdr_alpha() {
    let mut display = ReadbackImage::Display(1, 2, Vec::new());
    display.append(&[1, 2, 3, 4]);
    display.append(&[5, 6, 7, 8]);
    let ReadbackImage::Display(_, _, data) = display else {
        unreachable!()
    };
    assert_eq!(data, [1, 2, 3, 4, 5, 6, 7, 8]);
    let mut hdr = ReadbackImage::Hdr(1, 2, Vec::new());
    for a in [0.5f32, 0.0] {
        hdr.append(&[2.0, 0.5, 0.25, a].map(f32::to_le_bytes).concat());
    }
    let ReadbackImage::Hdr(_, _, data) = hdr else {
        unreachable!()
    };
    assert_eq!(data, [4., 1., 0.5, 0.5, 0., 0., 0., 0.]);
}

/// One staging buffer can be much smaller than the full HDR output, especially
/// on an adapter with a 256 MiB buffer limit. Read back complete aligned rows.
fn readback_rows(row: u32, height: u32, limit: u64) -> Option<u32> {
    let count = (limit.min(64 << 20).checked_div(u64::from(row))? as u32).min(height);
    (count != 0).then_some(count)
}

#[test]
fn hdr_readback_fits_the_adapter_and_a_short_last_strip() {
    assert_eq!(readback_rows(8192 * 16, 8192, 256 << 20), Some(512));
    assert_eq!(readback_rows(512, 5, 1024), Some(2));
    assert_eq!(readback_rows(512, 1, 1024), Some(1));
    assert_eq!(readback_rows(512, 1, 256), None);
    assert_eq!(readback_rows(0, 5, 1024), None);
}
