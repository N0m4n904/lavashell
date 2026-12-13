// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{BackendStep, WebGpuDrawError};
use crate::growing_buffer::GrowingBuffer;
use bytemuck::Pod;
use lavashell_draw_gpu::CountedValue;
use lavashell_draw_shaders::records::{
    BlurConstants, DecodeConstants, DrawConstants, EncodeConstants, LevelConstants,
    ShadowMaskConstants,
};
use lavashell_webgpu::{
    BindingResource, Buffer, BufferWrite, DynamicOffset, UniformBlockLayout, UniformBlocks,
    WebGpuDevice,
};
use std::num::NonZeroU64;
use std::sync::Arc;

pub(crate) struct FrameConstants {
    layout: UniformBlockLayout,
    growing: GrowingBuffer,
    buffer: Option<Arc<Buffer>>,
}

pub(crate) struct ConstantBlocks {
    blocks: UniformBlocks,
}

impl ConstantBlocks {
    pub(crate) fn push<Constants: Pod>(
        &mut self,
        constants: &Constants,
    ) -> Result<DynamicOffset, WebGpuDrawError> {
        (self.blocks.push(bytemuck::bytes_of(constants)))
            .map_err(WebGpuDrawError::at(BackendStep::RecordFrame))
    }

    pub(crate) fn staged_bytes(&self) -> usize {
        self.blocks.staged_bytes()
    }
}

impl FrameConstants {
    pub(crate) fn new(device: &Arc<WebGpuDevice>) -> Result<Self, WebGpuDrawError> {
        let largest = [
            size_of::<DrawConstants>(),
            size_of::<BlurConstants>(),
            size_of::<EncodeConstants>(),
            size_of::<DecodeConstants>(),
            size_of::<LevelConstants>(),
            size_of::<ShadowMaskConstants>(),
        ]
        .into_iter()
        .fold(0, usize::max);
        let block = (u64::try_from(largest).ok())
            .and_then(NonZeroU64::new)
            .ok_or(WebGpuDrawError::too_large(CountedValue::BufferBytes))?;
        Ok(Self {
            layout: UniformBlockLayout::new(device, block)
                .map_err(WebGpuDrawError::at(BackendStep::CreateLayouts))?,
            growing: GrowingBuffer::uniform_blocks(),
            buffer: None,
        })
    }

    pub(crate) fn blocks(&self) -> ConstantBlocks {
        ConstantBlocks {
            blocks: self.layout.blocks(),
        }
    }

    pub(crate) fn reserve(
        &mut self,
        device: &Arc<WebGpuDevice>,
        blocks: &ConstantBlocks,
    ) -> Result<(), WebGpuDrawError> {
        let bytes = blocks.blocks.staged_bytes();
        if bytes > 0 {
            self.buffer = Some(self.growing.with_room(device, bytes)?);
        }
        Ok(())
    }

    pub(crate) fn prepare_write<'a>(
        &'a self,
        blocks: &'a ConstantBlocks,
    ) -> Result<Option<BufferWrite<'a>>, WebGpuDrawError> {
        let Some(buffer) = &self.buffer else {
            return match blocks.blocks.staged_bytes() {
                0 => Ok(None),
                _ => Err(WebGpuDrawError::UnboundConstants),
            };
        };
        (self.layout.prepare_write(buffer, &blocks.blocks))
            .map_err(WebGpuDrawError::at(BackendStep::UploadFrameData))
    }

    pub(crate) fn buffer(&self) -> Option<&Arc<Buffer>> {
        self.buffer.as_ref()
    }

    pub(crate) fn binding(&self) -> Option<BindingResource<'_>> {
        (self.buffer.as_ref()).map(|buffer| BindingResource::Buffer {
            buffer,
            offset: 0,
            size: self.layout.block_size(),
        })
    }
}
