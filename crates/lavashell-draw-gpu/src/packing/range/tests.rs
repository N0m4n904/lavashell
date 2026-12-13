// SPDX-License-Identifier: GPL-3.0-only
use super::{RangePack, stage_words};
use crate::error::{CountedValue, GpuDrawError};
use crate::staged_bytes::{StagedBytes, TexelStaging};
use lavashell_draw_shaders::records::{InstanceRecord, Words};
use std::num::NonZeroUsize;

const ODD_GLYPH_MASK_BYTES_AND_WORD_SOURCE: [(usize, u64); 4] =
    [(1, 16), (13, 16), (247, 256), (255, 256)];

const WORDS: [Words; 3] = [[1, 2, 3, 4], [5, 6, 7, 8], [9, 10, 11, 12]];

fn staged_glyph_mask(mask_bytes: usize) -> Result<(StagedBytes, Vec<u8>), GpuDrawError> {
    let mut staged = StagedBytes::new();
    let mask = [0xEE].repeat(mask_bytes);
    let byte_texels = TexelStaging {
        texel_bytes: 1,
        offset_alignment: NonZeroUsize::MIN,
    };
    let width =
        u32::try_from(mask_bytes).map_err(GpuDrawError::range(CountedValue::BufferBytes))?;
    let staged_mask = staged.stage_texels(byte_texels, [width, 1], &mask)?;
    assert_eq!(staged_mask.offset, 0);
    Ok((staged, mask))
}

fn assert_words_copy_from_after_the_glyph_mask(
    mask_bytes: usize,
    word_source: u64,
) -> Result<(), GpuDrawError> {
    let (mut staged, mask) = staged_glyph_mask(mask_bytes)?;
    let mut writes = Vec::new();
    stage_words(&mut staged, &mut writes, 5, WORDS)?;
    let copies: Vec<(u64, u64, u64)> = (writes.iter())
        .map(|copy| (copy.source_offset, copy.destination_offset, copy.size.get()))
        .collect();
    assert_eq!(copies, [(word_source, 80, 48)], "{mask_bytes} mask bytes");
    let source =
        usize::try_from(word_source).map_err(GpuDrawError::range(CountedValue::BufferBytes))?;
    let bytes = staged.as_bytes();
    assert_eq!(bytes.get(..mask_bytes), Some(mask.as_slice()));
    assert!(bytes[mask_bytes..source].iter().all(|byte| *byte == 0));
    assert_eq!(bytes.get(source..), Some(bytemuck::cast_slice(&WORDS)));
    Ok(())
}

#[test]
fn words_staged_after_an_odd_sized_glyph_mask_copy_from_a_word_aligned_offset()
-> Result<(), GpuDrawError> {
    for (mask_bytes, word_source) in ODD_GLYPH_MASK_BYTES_AND_WORD_SOURCE {
        assert_words_copy_from_after_the_glyph_mask(mask_bytes, word_source)?;
    }
    Ok(())
}

#[test]
fn words_staged_after_a_glyph_mask_ending_on_a_word_boundary_copy_from_its_end()
-> Result<(), GpuDrawError> {
    assert_words_copy_from_after_the_glyph_mask(16, 16)
}

#[test]
fn staging_no_words_after_an_odd_sized_glyph_mask_adds_no_copy_and_no_padding()
-> Result<(), GpuDrawError> {
    let (mut staged, mask) = staged_glyph_mask(13)?;
    let mut writes = Vec::new();
    stage_words(&mut staged, &mut writes, 0, std::iter::empty())?;
    assert!(writes.is_empty(), "{writes:?}");
    assert_eq!(staged.as_bytes(), mask.as_slice());
    Ok(())
}

fn sample_instance(tag: u32) -> InstanceRecord {
    InstanceRecord {
        quad: [1.0, 2.0, 3.0, 4.0],
        clip_bounds: [0.0; 4],
        color: [0.25, 0.5, 0.75, 1.0],
        shape: [tag, 1, 2, 3],
        clips: [4, 5, 6, 7],
        paint: [8, 9, 10, 11],
        paint_x: [1.0, 0.0, 0.0, 1.0],
        paint_y: [0.0, 1.0, 0.0, 0.0],
        placement: [12, 13, 14, 15],
    }
}

#[test]
fn bulk_range_staging_matches_word_by_word_image_staging_after_odd_masks()
-> Result<(), GpuDrawError> {
    let mut range = RangePack::default();
    range.restart(3);
    range.words.append(WORDS)?;
    range.instances.push(sample_instance(42));
    range.instances.push(sample_instance(99));

    for mask_bytes in [0, 1, 13, 16, 247] {
        let mut staged_bulk = if mask_bytes == 0 {
            StagedBytes::new()
        } else {
            staged_glyph_mask(mask_bytes)?.0
        };
        let mut staged_iter = if mask_bytes == 0 {
            StagedBytes::new()
        } else {
            staged_glyph_mask(mask_bytes)?.0
        };
        let mut writes_bulk = Vec::new();
        let mut writes_iter = Vec::new();
        range.stage(&mut staged_bulk, &mut writes_bulk)?;
        stage_words(
            &mut staged_iter,
            &mut writes_iter,
            range.words.at(),
            range.image(),
        )?;
        assert_eq!(writes_bulk, writes_iter, "{mask_bytes} mask bytes");
        assert_eq!(
            staged_bulk.as_bytes(),
            staged_iter.as_bytes(),
            "{mask_bytes} mask bytes"
        );
    }
    Ok(())
}

#[test]
fn empty_range_stage_adds_no_write_and_no_padding() -> Result<(), GpuDrawError> {
    let mut range = RangePack::default();
    range.restart(2);
    let (mut staged, mask) = staged_glyph_mask(13)?;
    let mut writes = Vec::new();
    range.stage(&mut staged, &mut writes)?;
    assert!(writes.is_empty(), "{writes:?}");
    assert_eq!(staged.as_bytes(), mask.as_slice());
    Ok(())
}

#[test]
fn range_body_eq_ignores_header_and_detects_word_and_instance_differences()
-> Result<(), GpuDrawError> {
    let mut first = RangePack::default();
    first.restart_leaf(1)?;
    first.words.append(WORDS)?;
    first.instances.push(sample_instance(7));

    let mut second = RangePack::default();
    second.restart_leaf(1)?;
    second.words.append(WORDS)?;
    second.instances.push(sample_instance(7));
    assert!(first.body_eq(&second));

    second.instances[0].shape[0] = 8;
    assert!(!first.body_eq(&second));

    second.instances[0].shape[0] = 7;
    second.words.append([[99, 98, 97, 96]])?;
    assert!(!first.body_eq(&second));
    Ok(())
}
