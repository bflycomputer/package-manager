use std::fs::File;

use anyhow::{anyhow, ensure, Context, Result};
use memmap2::{Mmap, MmapMut, UncheckedAdvice};
use zstd::zstd_safe::{self, DCtx, DParameter, InBuffer, OutBuffer};

const RELEASE_EVERY: usize = 8 << 20;

pub(crate) fn apply_delta(old: &File, delta: &File, new: &File) -> Result<()> {
    let old = unsafe { Mmap::map(old)? };
    let delta = unsafe { Mmap::map(delta)? };
    let size = zstd_safe::get_frame_content_size(&delta)
        .ok()
        .flatten()
        .context("the delta does not declare a size")? as usize;
    new.set_len(size as u64)?;
    let mut new = unsafe { MmapMut::map_mut(new)? };

    let mut context = DCtx::create();
    check(context.set_parameter(DParameter::WindowLogMax(31)))?;
    check(context.set_parameter(DParameter::StableOutBuffer(true)))?;
    check(context.ref_prefix(&old))?;
    let (mut read, mut written, mut released, mut wanted) = (0, 0, 0, 1);
    while wanted > 0 {
        ensure!(read < delta.len(), "the delta is truncated");
        let mut input = InBuffer::around(&delta[read..delta.len().min(read + wanted)]);
        let mut output = OutBuffer::around_pos(&mut new[..], written);
        wanted = check(context.decompress_stream(&mut output, &mut input))?;
        written = output.pos();
        read += input.pos();
        if written - released >= RELEASE_EVERY {
            // SAFETY: these are shared file mappings, so dropped pages are read back from the file.
            unsafe {
                old.unchecked_advise(UncheckedAdvice::DontNeed)?;
                delta.unchecked_advise(UncheckedAdvice::DontNeed)?;
                new.unchecked_advise(UncheckedAdvice::DontNeed)?;
            }
            released = written;
        }
    }
    ensure!(written == size, "the delta produced {written} of {size} bytes");
    Ok(())
}

fn check(result: zstd_safe::SafeResult) -> Result<usize> {
    result.map_err(|code| anyhow!("applying the delta failed: {}", zstd_safe::get_error_name(code)))
}
