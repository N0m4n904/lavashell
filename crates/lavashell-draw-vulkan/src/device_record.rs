// SPDX-License-Identifier: GPL-3.0-only
use ash::vk;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Truncated;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DeviceRecordKey {
    vendor_id: u32,
    device_id: u32,
    driver_version: u32,
    pipeline_cache_uuid: [u8; vk::UUID_SIZE],
}

pub(crate) struct RecordReader<'bytes> {
    left: &'bytes [u8],
}

impl DeviceRecordKey {
    pub(crate) const fn of(properties: &vk::PhysicalDeviceProperties) -> Self {
        Self {
            vendor_id: properties.vendor_id,
            device_id: properties.device_id,
            driver_version: properties.driver_version,
            pipeline_cache_uuid: properties.pipeline_cache_uuid,
        }
    }

    pub(crate) fn write_to(&self, record: &mut Vec<u8>) {
        record.extend(self.vendor_id.to_le_bytes());
        record.extend(self.device_id.to_le_bytes());
        record.extend(self.driver_version.to_le_bytes());
        record.extend(self.pipeline_cache_uuid);
    }

    pub(crate) fn read_from(reader: &mut RecordReader<'_>) -> Result<Self, Truncated> {
        Ok(Self {
            vendor_id: reader.u32_le()?,
            device_id: reader.u32_le()?,
            driver_version: reader.u32_le()?,
            pipeline_cache_uuid: reader.bytes()?,
        })
    }
}

impl<'bytes> RecordReader<'bytes> {
    pub(crate) const fn new(bytes: &'bytes [u8]) -> Self {
        Self { left: bytes }
    }

    pub(crate) fn bytes<const LENGTH: usize>(&mut self) -> Result<[u8; LENGTH], Truncated> {
        let (field, left) = self.left.split_first_chunk::<LENGTH>().ok_or(Truncated)?;
        self.left = left;
        Ok(*field)
    }

    pub(crate) fn byte(&mut self) -> Result<u8, Truncated> {
        let [byte] = self.bytes()?;
        Ok(byte)
    }

    pub(crate) fn u16_le(&mut self) -> Result<u16, Truncated> {
        Ok(u16::from_le_bytes(self.bytes()?))
    }

    pub(crate) fn u32_le(&mut self) -> Result<u32, Truncated> {
        Ok(u32::from_le_bytes(self.bytes()?))
    }

    pub(crate) fn u64_le(&mut self) -> Result<u64, Truncated> {
        Ok(u64::from_le_bytes(self.bytes()?))
    }

    pub(crate) const fn remaining(&self) -> usize {
        self.left.len()
    }
}
