use std::marker::PhantomData;
use std::num::NonZeroU64;
use std::ops::RangeBounds;

pub const MAX_WRITE_SIZE: usize = 100 * 1024;

const MAX_WRITE_SIZE_U64: NonZeroU64 = NonZeroU64::new(MAX_WRITE_SIZE as u64)
    .expect("MAX_WRITE_SIZE must be non-zero");

#[derive(Debug)]
pub struct Buffer<T> {
    label: &'static str,
    size: u64,
    usage: wgpu::BufferUsages,
    pub(crate) raw: wgpu::Buffer,
    /// What the buffer holds, from its start to as far as that is known (Libertum patch).
    held: Vec<u8>,
    type_: PhantomData<T>,
}

impl<T: bytemuck::Pod> Buffer<T> {
    pub fn new(
        device: &wgpu::Device,
        label: &'static str,
        amount: usize,
        usage: wgpu::BufferUsages,
    ) -> Self {
        let size = next_copy_size::<T>(amount);

        let raw = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage,
            mapped_at_creation: false,
        });

        Self {
            label,
            size,
            usage,
            raw,
            held: Vec::new(),
            type_: PhantomData,
        }
    }

    pub fn resize(&mut self, device: &wgpu::Device, new_count: usize) -> bool {
        let new_size = next_copy_size::<T>(new_count);

        if self.size < new_size {
            self.raw = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(self.label),
                size: new_size,
                usage: self.usage,
                mapped_at_creation: false,
            });

            self.size = new_size;
            self.held.clear();

            true
        } else {
            false
        }
    }

    /// Returns the size of the written bytes.
    pub fn write(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        belt: &mut wgpu::util::StagingBelt,
        offset: usize,
        contents: &[T],
    ) -> usize {
        let bytes: &[u8] = bytemuck::cast_slice(contents);

        // Libertum patch: most of a window is the same from one frame to the next, and every
        // write is a copy the graphics card has to make. Upload only the 4-byte-aligned subrange
        // that actually changed.
        let Some(range) = hold_range(&mut self.held, offset, bytes) else {
            return bytes.len();
        };

        let write_offset = offset + range.start;
        let write_bytes = &bytes[range];
        let mut bytes_written = 0;

        // Split write into multiple chunks if necessary
        while bytes_written + MAX_WRITE_SIZE < write_bytes.len() {
            belt.write_buffer(
                encoder,
                &self.raw,
                (write_offset + bytes_written) as u64,
                MAX_WRITE_SIZE_U64,
                device,
            )
            .copy_from_slice(
                &write_bytes[bytes_written..bytes_written + MAX_WRITE_SIZE],
            );

            bytes_written += MAX_WRITE_SIZE;
        }

        // There will always be some bytes left, since the previous
        // loop guarantees `bytes_written < write_bytes.len()`
        let bytes_left = ((write_bytes.len() - bytes_written) as u64)
            .try_into()
            .expect("non-empty write");

        // Write them
        belt.write_buffer(
            encoder,
            &self.raw,
            (write_offset + bytes_written) as u64,
            bytes_left,
            device,
        )
        .copy_from_slice(&write_bytes[bytes_written..]);

        bytes.len()
    }

    pub fn slice(
        &self,
        bounds: impl RangeBounds<wgpu::BufferAddress>,
    ) -> wgpu::BufferSlice<'_> {
        self.raw.slice(bounds)
    }

    pub fn range(&self, start: usize, end: usize) -> wgpu::BufferSlice<'_> {
        self.slice(
            start as u64 * std::mem::size_of::<T>() as u64
                ..end as u64 * std::mem::size_of::<T>() as u64,
        )
    }
}

/// Notes in `held` that `bytes` are written at `offset` and returns the 4-byte-aligned subrange
/// within `bytes` that actually changed, or `None` when the buffer already holds those bytes
/// (Libertum patch).
fn hold_range(
    held: &mut Vec<u8>,
    offset: usize,
    bytes: &[u8],
) -> Option<std::ops::Range<usize>> {
    if bytes.is_empty() {
        return None;
    }

    let end = offset + bytes.len();

    if offset > held.len() {
        // What lies in the gap is not known, so nothing after it can be noted.
        return Some(0..bytes.len());
    }

    let known = (held.len() - offset).min(bytes.len());
    let old = &held[offset..offset + known];

    // Compare in 64-byte blocks so the compiler lowers each check to SIMD compares instead of a
    // scalar byte-by-byte loop, then refine to 4-byte (`COPY_BUFFER_ALIGNMENT`) boundaries.
    const BLOCK: usize = 64;
    let mut start = 0usize;
    while start + BLOCK <= known
        && old[start..start + BLOCK] == bytes[start..start + BLOCK]
    {
        start += BLOCK;
    }
    let lim = (start + BLOCK).min(known);
    while start + 4 <= lim && old[start..start + 4] == bytes[start..start + 4] {
        start += 4;
    }
    if start < known && old[start..known] == bytes[start..known] {
        start = known;
    }

    if start == known && known == bytes.len() {
        return None;
    }

    let mut raw_end = bytes.len();
    if known == bytes.len() {
        while raw_end >= start + BLOCK
            && old[raw_end - BLOCK..raw_end] == bytes[raw_end - BLOCK..raw_end]
        {
            raw_end -= BLOCK;
        }
        while raw_end >= start + 4
            && old[raw_end - 4..raw_end] == bytes[raw_end - 4..raw_end]
        {
            raw_end -= 4;
        }
    }

    if held.len() < end {
        held.resize(end, 0);
    }
    held[offset + start..offset + raw_end]
        .copy_from_slice(&bytes[start..raw_end]);

    // `wgpu::util::StagingBelt::write_buffer` requires 4-byte aligned offsets and sizes.
    let align = wgpu::COPY_BUFFER_ALIGNMENT as usize;
    let aligned_start = start & !(align - 1);
    let aligned_end = ((raw_end + align - 1) & !(align - 1)).min(bytes.len());

    Some(aligned_start..aligned_end)
}

fn next_copy_size<T>(amount: usize) -> u64 {
    let align_mask = wgpu::COPY_BUFFER_ALIGNMENT - 1;

    (((std::mem::size_of::<T>() * amount).next_power_of_two() as u64
        + align_mask)
        & !align_mask)
        .max(wgpu::COPY_BUFFER_ALIGNMENT)
}

#[cfg(test)]
mod tests {
    use super::hold_range;

    #[test]
    fn only_bytes_that_differ_are_written() {
        let mut held = Vec::new();
        assert_eq!(hold_range(&mut held, 0, &[1, 2, 3, 4]), Some(0..4));
        assert_eq!(hold_range(&mut held, 0, &[1, 2, 3, 4]), None);
        assert_eq!(
            hold_range(&mut held, 0, &[1, 2]),
            None,
            "a shorter write of the same"
        );
        assert_eq!(hold_range(&mut held, 0, &[1, 9]), Some(0..2));
        assert_eq!(held, [1, 9, 3, 4], "the rest is still there");
        assert_eq!(
            hold_range(&mut held, 2, &[3, 4, 5]),
            Some(0..3),
            "longer than what is held (4-byte aligned start)"
        );
        assert_eq!(hold_range(&mut held, 0, &[1, 9, 3, 4, 5]), None);
    }

    #[test]
    fn a_write_with_an_unchanged_prefix_uploads_only_the_changed_range() {
        let mut held = Vec::new();
        let mut data: Vec<u8> = (0u8..32).collect();
        assert_eq!(hold_range(&mut held, 0, &data), Some(0..32));
        assert_eq!(hold_range(&mut held, 0, &data), None);

        // Change one byte in the middle (index 17 -> 4-byte-aligned 16..20).
        data[17] = 255;
        assert_eq!(hold_range(&mut held, 0, &data), Some(16..20));
        assert_eq!(hold_range(&mut held, 0, &data), None);

        // Change two bytes near the end (indices 25 and 29 -> 24..32).
        data[25] = 200;
        data[29] = 201;
        assert_eq!(hold_range(&mut held, 0, &data), Some(24..32));
        assert_eq!(hold_range(&mut held, 0, &data), None);
    }

    #[test]
    fn a_write_after_a_gap_is_always_made() {
        let mut held = vec![1, 2];
        assert_eq!(hold_range(&mut held, 4, &[7]), Some(0..1));
        assert_eq!(hold_range(&mut held, 4, &[7]), Some(0..1));
        assert_eq!(held, [1, 2]);
    }
}
