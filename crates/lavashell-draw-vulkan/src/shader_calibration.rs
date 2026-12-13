// SPDX-License-Identifier: GPL-3.0-only
mod calibration_record;
mod probe_scenes;
mod probe_worker;

pub(crate) use calibration_record::{CalibrationKey, StoredCalibration};
pub(crate) use probe_worker::{ProbeReply, ProbeRequest, ProbeWorker};

use lavashell_draw_gpu::CostTable;
use lavashell_draw_shaders::Partition;
use lavashell_vulkan::MeasuredShaderCalibration;

pub(crate) struct CalibrationStore {
    key: CalibrationKey,
    measured: MeasuredShaderCalibration,
}

impl CalibrationStore {
    pub(crate) const fn new(key: CalibrationKey, measured: MeasuredShaderCalibration) -> Self {
        Self { key, measured }
    }

    pub(crate) fn restore(&self, stored: Option<&[u8]>) -> Option<StoredCalibration> {
        match StoredCalibration::decode(stored?, &self.key) {
            Ok(restored) => Some(restored),
            Err(defect) => {
                log::info!(
                    "the draw backend does not route by the stored shader calibration, since it \
                     does not apply: {defect}"
                );
                None
            }
        }
    }

    pub(crate) fn publish(&self, costs: &CostTable, partition: &Partition) {
        match StoredCalibration::encode(costs, partition.members(), &self.key) {
            Ok(record) => self.measured.publish(record),
            Err(failure) => log::warn!(
                "the draw backend does not keep its shader calibration for the next start, since \
                 a measured time is beyond the range of the record; the cause: {failure}"
            ),
        }
    }
}
