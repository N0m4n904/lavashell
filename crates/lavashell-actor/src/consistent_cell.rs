// SPDX-License-Identifier: GPL-3.0-only
use crate::lock::lock_ignoring_poison;
use std::sync::Mutex;

pub struct ConsistentCell<T> {
    value: Mutex<T>,
}

impl<T> ConsistentCell<T> {
    #[must_use]
    pub const fn new(value: T) -> Self {
        Self {
            value: Mutex::new(value),
        }
    }

    pub fn update(&self, change: impl FnOnce(&mut T)) {
        let mut value = lock_ignoring_poison(&self.value);
        change(&mut value);
    }
}

impl<T: Copy> ConsistentCell<T> {
    #[must_use]
    pub fn read(&self) -> T {
        *lock_ignoring_poison(&self.value)
    }
}

impl<T: Default> Default for ConsistentCell<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

#[cfg(test)]
mod tests {
    use super::ConsistentCell;
    use std::thread;

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    struct CoupledTotals {
        count: u64,
        bytes: u64,
        done: bool,
    }

    fn require_send_sync<T: Send + Sync>() {}

    #[test]
    fn consistent_cell_is_send_and_sync() {
        require_send_sync::<ConsistentCell<CoupledTotals>>();
    }

    #[test]
    fn reads_never_observe_a_half_updated_state() {
        const ITERATIONS: u64 = 10_000;
        const STRIDE: u64 = 64;

        let cell = ConsistentCell::<CoupledTotals>::default();
        assert_eq!(cell.read(), CoupledTotals::default());

        let writer = thread::scope(|scope| {
            let writer = scope.spawn(|| {
                for step in 0..ITERATIONS {
                    cell.update(|totals| {
                        if step % 2 == 0 {
                            totals.count += 1;
                            totals.bytes += STRIDE;
                        } else {
                            totals.count -= 1;
                            totals.bytes -= STRIDE;
                        }
                    });
                }
                cell.update(|totals| totals.done = true);
            });
            loop {
                let snapshot = cell.read();
                assert_eq!(snapshot.bytes, snapshot.count * STRIDE);
                if snapshot.done {
                    break;
                }
            }
            writer.join()
        });
        assert!(writer.is_ok());
        assert_eq!(
            cell.read(),
            CoupledTotals {
                count: 0,
                bytes: 0,
                done: true,
            }
        );
    }
}
