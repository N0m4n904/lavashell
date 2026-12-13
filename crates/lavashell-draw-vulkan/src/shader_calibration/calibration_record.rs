// SPDX-License-Identifier: GPL-3.0-only
use crate::device_record::{DeviceRecordKey, RecordReader, Truncated};
use ash::vk;
use lavashell_draw_gpu::CostTable;
use lavashell_draw_shaders::{MenuGroup, MenuGroups, draw_source};
use lavashell_enum_values::FlagSet;
use std::num::{NonZeroU64, TryFromIntError};
use std::time::Duration;

// http://www.isthe.com/chongo/tech/comp/fnv/index.html#FNV-param
const FNV_64_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_64_PRIME: u64 = 0x0000_0100_0000_01b3;

const CALIBRATION_FORMAT_VERSION: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CalibrationKey {
    device: DeviceRecordKey,
    shaders: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StoredCalibration {
    pub(crate) costs: CostTable,
    pub(crate) members: MenuGroups,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum CalibrationRecordDefect {
    #[error("the record ends before its last field")]
    Truncated,
    #[error(
        "the record has format version {version}, where this build reads version \
         {CALIBRATION_FORMAT_VERSION}"
    )]
    OtherFormat { version: u32 },
    #[error("the record was measured on another device, driver or shader composition")]
    MeasuredElsewhere,
    #[error("the record names menu group {code}, which this build does not have")]
    UnknownMenuGroup { code: u8 },
    #[error("the record measured its probes over no pixel")]
    NoProbePixels,
    #[error("the record leaves a menu group unpriced on a class it serves")]
    Unpriced,
    #[error("the record holds {count} bytes after its last field")]
    TrailingBytes { count: usize },
}

impl From<Truncated> for CalibrationRecordDefect {
    fn from(Truncated: Truncated) -> Self {
        Self::Truncated
    }
}

fn fnv_1a(hash: u64, bytes: &[u8]) -> u64 {
    (bytes.iter()).fold(hash, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(FNV_64_PRIME)
    })
}

fn count(entries: usize) -> Result<u8, TryFromIntError> {
    u8::try_from(entries)
}

fn nanos(time: Duration) -> Result<u64, TryFromIntError> {
    u64::try_from(time.as_nanos())
}

impl CalibrationKey {
    pub(crate) fn of(properties: &vk::PhysicalDeviceProperties) -> Self {
        let format = fnv_1a(
            FNV_64_OFFSET_BASIS,
            &CALIBRATION_FORMAT_VERSION.to_le_bytes(),
        );
        let shaders = (MenuGroup::ALL.into_iter()).fold(format, |hash, menu| {
            let coded = fnv_1a(hash, &[menu.code()]);
            fnv_1a(coded, draw_source(menu.group()).as_bytes())
        });
        Self {
            device: DeviceRecordKey::of(properties),
            shaders,
        }
    }

    fn write_to(&self, record: &mut Vec<u8>) {
        self.device.write_to(record);
        record.extend(self.shaders.to_le_bytes());
    }

    fn read_from(reader: &mut RecordReader<'_>) -> Result<Self, CalibrationRecordDefect> {
        Ok(Self {
            device: DeviceRecordKey::read_from(reader)?,
            shaders: reader.u64_le()?,
        })
    }
}

fn read_menu(reader: &mut RecordReader<'_>) -> Result<MenuGroup, CalibrationRecordDefect> {
    let code = reader.byte()?;
    MenuGroup::of_code(code).ok_or(CalibrationRecordDefect::UnknownMenuGroup { code })
}

fn read_time(reader: &mut RecordReader<'_>) -> Result<Duration, CalibrationRecordDefect> {
    Ok(Duration::from_nanos(reader.u64_le()?))
}

impl StoredCalibration {
    pub(crate) fn encode(
        costs: &CostTable,
        members: MenuGroups,
        key: &CalibrationKey,
    ) -> Result<Vec<u8>, TryFromIntError> {
        let mut record = CALIBRATION_FORMAT_VERSION.to_le_bytes().to_vec();
        key.write_to(&mut record);
        record.extend(costs.probe_pixels().get().to_le_bytes());
        let drawing: Vec<_> = costs.drawing().collect();
        record.push(count(drawing.len())?);
        for (group, class, time) in drawing {
            record.extend([group.code(), class.code()]);
            record.extend(nanos(time)?.to_le_bytes());
        }
        let switching: Vec<_> = costs.switching().collect();
        record.push(count(switching.len())?);
        for (group, time) in switching {
            record.push(group.code());
            record.extend(nanos(time)?.to_le_bytes());
        }
        record.push(count(members.iter().count())?);
        record.extend(members.iter().map(MenuGroup::code));
        Ok(record)
    }

    pub(crate) fn decode(
        record: &[u8],
        key: &CalibrationKey,
    ) -> Result<Self, CalibrationRecordDefect> {
        let mut reader = RecordReader::new(record);
        let version = reader.u32_le()?;
        if version != CALIBRATION_FORMAT_VERSION {
            return Err(CalibrationRecordDefect::OtherFormat { version });
        }
        if CalibrationKey::read_from(&mut reader)? != *key {
            return Err(CalibrationRecordDefect::MeasuredElsewhere);
        }
        let probe_pixels =
            NonZeroU64::new(reader.u64_le()?).ok_or(CalibrationRecordDefect::NoProbePixels)?;
        let mut costs = CostTable::new(probe_pixels);
        for _ in 0..reader.byte()? {
            let (group, class) = (read_menu(&mut reader)?, read_menu(&mut reader)?);
            costs.set_drawing(group, class, read_time(&mut reader)?);
        }
        for _ in 0..reader.byte()? {
            let group = read_menu(&mut reader)?;
            costs.set_switching(group, read_time(&mut reader)?);
        }
        let mut members = MenuGroups::default();
        for _ in 0..reader.byte()? {
            members = members.with(read_menu(&mut reader)?);
        }
        match reader.remaining() {
            0 if costs.prices_every_served_class() => Ok(Self { costs, members }),
            0 => Err(CalibrationRecordDefect::Unpriced),
            count => Err(CalibrationRecordDefect::TrailingBytes { count }),
        }
    }
}

#[cfg(test)]
mod tests;
