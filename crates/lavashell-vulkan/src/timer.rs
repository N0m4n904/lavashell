// SPDX-License-Identifier: GPL-3.0-only
use crate::{Device, DeviceQueue, Error};
use ash::vk;
use lavashell_enum_values::enum_with_values;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

pub struct GpuTimer {
    pool: QueryPool,
    spans: NonZeroU32,
}

#[derive(Clone)]
pub struct TimestampClock {
    device: Arc<Device>,
    period: TickPeriod,
    mask: u64,
}

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SpanEdge {
        Start,
        End,
    }

    pub(crate) const ALL;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpanTime {
    Elapsed(Duration),
    Unstamped,
    Unavailable,
}

#[derive(Clone, Copy)]
struct TickPeriod(f64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ticks(u64);

struct QueryPool {
    clock: TimestampClock,
    handle: vk::QueryPool,
}

impl TryFrom<f32> for TickPeriod {
    type Error = Error;

    fn try_from(nanoseconds: f32) -> Result<Self, Error> {
        let nanoseconds = f64::from(nanoseconds);
        if nanoseconds.is_normal() && nanoseconds.is_sign_positive() {
            Ok(Self(nanoseconds))
        } else {
            Err(Error::TimestampPeriod(nanoseconds))
        }
    }
}

impl Ticks {
    fn spanned(mask: u64, start: Self, stop: Self) -> Result<Self, Error> {
        let ticks = stop.0.wrapping_sub(start.0) & mask;
        (ticks <= mask / 2)
            .then_some(Self(ticks))
            .ok_or(Error::TimerSpanReversed)
    }

    fn duration(self, period: TickPeriod) -> Result<Duration, Error> {
        let at_one_nanosecond_per_tick = Duration::from_nanos(self.0);
        Duration::try_from_secs_f64(at_one_nanosecond_per_tick.as_secs_f64() * period.0)
            .map_err(Error::TimestampDuration)
    }
}

impl SpanEdge {
    const COUNT: u32 = 2;

    const fn offset(self) -> u32 {
        match self {
            Self::Start => 0,
            Self::End => 1,
        }
    }
}

impl Device {
    pub fn timestamp_clock(self: &Arc<Self>) -> Result<TimestampClock, Error> {
        let physical = self.physical_device();
        let families = physical.queue_families();
        let family = (usize::try_from(self.queue_family()).ok())
            .and_then(|family| families.get(family))
            .ok_or(Error::QueueFamily(self.queue_family()))?;
        let period = TickPeriod::try_from(physical.properties().limits.timestamp_period)?;
        let unused_bits = u64::BITS.checked_sub(family.timestamp_valid_bits);
        let mask = (unused_bits.filter(|&unused| unused < u64::BITS))
            .and_then(|unused| u64::MAX.checked_shr(unused))
            .ok_or(Error::NoTimestamps)?;
        Ok(TimestampClock {
            device: Arc::clone(self),
            period,
            mask,
        })
    }
}

fn decode_stamped_results(
    mask: u64,
    period: TickPeriod,
    read: Result<(), vk::Result>,
    results: [[u64; 2]; 2],
) -> Result<SpanTime, Error> {
    match read {
        Ok(()) => {
            let [[start, start_available], [end, end_available]] = results;
            if start_available == 0 || end_available == 0 {
                return Ok(SpanTime::Unavailable);
            }
            Ticks::spanned(mask, Ticks(start), Ticks(end))?
                .duration(period)
                .map(SpanTime::Elapsed)
        }
        Err(vk::Result::NOT_READY) => Ok(SpanTime::Unavailable),
        Err(error) => Err(Error::QueryResults(error)),
    }
}

impl TimestampClock {
    pub fn duration_of_ticks(&self, ticks: u64) -> Result<Duration, Error> {
        Ticks(ticks).duration(self.period)
    }

    fn decode_stamped(
        &self,
        read: Result<(), vk::Result>,
        results: [[u64; 2]; 2],
    ) -> Result<SpanTime, Error> {
        decode_stamped_results(self.mask, self.period, read, results)
    }
}

impl GpuTimer {
    pub fn new(clock: &TimestampClock, spans: NonZeroU32) -> Result<Self, Error> {
        let count = (spans.get().checked_mul(SpanEdge::COUNT)).ok_or(Error::TimerSpans(spans))?;
        let info = vk::QueryPoolCreateInfo::default()
            .query_type(vk::QueryType::TIMESTAMP)
            .query_count(count);
        // SAFETY: ash 0.38 offers vkCreateQueryPool only as an unsafe function. The device is live through the `Arc` of
        // the clock, and the create info has no chain.
        let handle = unsafe { clock.device.ash().create_query_pool(&info, None) }
            .map_err(Error::CreateQueryPool)?;
        let pool = QueryPool {
            clock: clock.clone(),
            handle,
        };
        Ok(Self { pool, spans })
    }

    #[must_use]
    pub const fn spans(&self) -> NonZeroU32 {
        self.spans
    }

    pub(crate) fn read_stamped(
        &self,
        queue: &mut DeviceQueue,
        span: u32,
    ) -> Result<SpanTime, Error> {
        let first = self.query(span, SpanEdge::Start)?;
        let mut results = SpanEdge::ALL.map(|_edge| [0_u64; 2]);
        let device = self.device().ash();
        let flags = vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WITH_AVAILABILITY;
        // SAFETY: ash 0.38 offers vkGetQueryPoolResults only as an unsafe function. Both queries of the span belong to
        // the live pool, and `results` has room for one 64-bit timestamp and one 64-bit availability value per query.
        let read =
            unsafe { device.get_query_pool_results(self.pool.handle, first, &mut results, flags) };
        let observed = queue.observe_result(read);
        self.pool.clock.decode_stamped(observed, results)
    }

    pub(crate) fn query(&self, span: u32, edge: SpanEdge) -> Result<u32, Error> {
        if span >= self.spans.get() {
            return Err(Error::TimerSpan {
                span,
                spans: self.spans,
            });
        }
        Ok(span * SpanEdge::COUNT + edge.offset())
    }

    pub(crate) const fn pool(&self) -> vk::QueryPool {
        self.pool.handle
    }

    pub(crate) fn device(&self) -> &Arc<Device> {
        &self.pool.clock.device
    }

    pub(crate) const fn query_count(&self) -> u32 {
        self.spans.get() * SpanEdge::COUNT
    }
}

impl Drop for QueryPool {
    fn drop(&mut self) {
        let device = self.clock.device.ash();
        // SAFETY: ash 0.38 offers vkDestroyQueryPool only as an unsafe function. The pool belongs to the live device.
        // A recording that resets or stamps the timer keeps its `Arc` until its submission drops or retires on the
        // queue after its fence completes.
        unsafe { device.destroy_query_pool(self.handle, None) };
    }
}

#[cfg(test)]
mod tests;
