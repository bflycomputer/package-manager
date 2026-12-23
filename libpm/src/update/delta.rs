use std::{
    fs::File,
    io::{copy, BufReader, BufWriter, Read, Write},
    os::unix::fs::FileExt,
};

use anyhow::{ensure, Context, Result};
use memmap2::Mmap;
use zstd::Decoder;

const HEADER: usize = 32;
const CHUNK: usize = 1 << 20;

pub(crate) fn apply_delta(old: &File, delta: &File, new: &File) -> Result<()> {
    let delta = unsafe { Mmap::map(delta)? };
    let (header, streams) = delta.split_at_checked(HEADER).context("the delta has no header")?;
    let [control, diff, _, size] = numbers(header);
    let (control, streams) =
        streams.split_at_checked(control as usize).context("the delta is truncated")?;
    let (diff, extra) = streams.split_at_checked(diff as usize).context("the delta is truncated")?;
    let mut control = BufReader::new(Decoder::with_buffer(control)?);
    let mut diff = BufReader::new(Decoder::with_buffer(diff)?);
    let mut extra = BufReader::new(Decoder::with_buffer(extra)?);

    let mut new = BufWriter::with_capacity(CHUNK, new);
    let (mut added, mut base) = (vec![0; CHUNK], vec![0; CHUNK]);
    let mut left = size;
    while left > 0 {
        let mut entry = [0; 24];
        control.read_exact(&mut entry)?;
        let [mut position, mut add, insert] = numbers(&entry);
        ensure!(add <= left && insert <= left - add, "the delta is longer than {size} bytes");
        left -= add + insert;
        while add > 0 {
            let length = add.min(CHUNK as u64) as usize;
            let (added, base) = (&mut added[..length], &mut base[..length]);
            diff.read_exact(added)?;
            old.read_exact_at(base, position)?;
            for (byte, old) in added.iter_mut().zip(base) {
                *byte = byte.wrapping_add(*old);
            }
            new.write_all(added)?;
            position += length as u64;
            add -= length as u64;
        }
        let inserted = copy(&mut extra.by_ref().take(insert), &mut new)?;
        ensure!(inserted == insert, "the delta is truncated");
    }
    new.flush()?;
    Ok(())
}

fn numbers<const N: usize>(bytes: &[u8]) -> [u64; N] {
    std::array::from_fn(|i| u64::from_le_bytes(std::array::from_fn(|j| bytes[i * 8 + j])))
}
