// SPDX-License-Identifier: GPL-3.0-only
use std::iter;
use std::ops::{Add, Mul, Sub};

pub(super) const MAX_DEGREE: usize = 4;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Roots {
    values: [f64; MAX_DEGREE],
    count: usize,
}

impl Roots {
    fn push(&mut self, root: f64) {
        self.values[self.count] = root;
        self.count += 1;
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = f64> + '_ {
        self.values[..self.count].iter().copied()
    }

    pub(super) fn shifted(mut self, by: f64) -> Self {
        for root in &mut self.values[..self.count] {
            *root += by;
        }
        self
    }
}

impl IntoIterator for Roots {
    type Item = f64;
    type IntoIter = iter::Take<std::array::IntoIter<f64, MAX_DEGREE>>;

    fn into_iter(self) -> Self::IntoIter {
        self.values.into_iter().take(self.count)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Polynomial([f64; MAX_DEGREE + 1]);

impl Polynomial {
    pub(super) const fn linear(constant: f64, slope: f64) -> Self {
        Self([constant, slope, 0.0, 0.0, 0.0])
    }

    pub(super) const fn constant(value: f64) -> Self {
        Self::linear(value, 0.0)
    }

    fn degree(self) -> Option<usize> {
        self.0.iter().rposition(|&coefficient| coefficient != 0.0)
    }

    fn at(self, t: f64) -> f64 {
        self.0
            .iter()
            .rev()
            .fold(0.0, |value, &coefficient| value * t + coefficient)
    }

    fn derivative(self) -> Self {
        let coefficients = self.0;
        Self([
            coefficients[1],
            2.0 * coefficients[2],
            3.0 * coefficients[3],
            4.0 * coefficients[4],
            0.0,
        ])
    }

    pub(super) fn roots_between(self, low: f64, high: f64) -> Roots {
        let mut roots = Roots::default();
        match self.degree() {
            None | Some(0) => {}
            Some(1) => {
                let root = -self.0[0] / self.0[1];
                if low < root && root < high {
                    roots.push(root);
                }
            }
            Some(_) => {
                let turns = self.derivative().roots_between(low, high);
                let bounds = iter::once(low)
                    .chain(turns.iter())
                    .zip(turns.iter().chain(iter::once(high)));
                for (from, to) in bounds {
                    if let Some(root) = self.sign_change_between(from, to) {
                        roots.push(root);
                    }
                }
            }
        }
        roots
    }

    fn sign_change_between(self, mut low: f64, mut high: f64) -> Option<f64> {
        let mut low_value = self.at(low);
        let high_value = self.at(high);
        if low_value == 0.0 || high_value == 0.0 || (low_value < 0.0) == (high_value < 0.0) {
            return None;
        }
        loop {
            let middle = f64::midpoint(low, high);
            if middle <= low || middle >= high {
                return Some(middle);
            }
            let value = self.at(middle);
            if value == 0.0 {
                return Some(middle);
            }
            if (value < 0.0) == (low_value < 0.0) {
                low = middle;
                low_value = value;
            } else {
                high = middle;
            }
        }
    }
}

impl Add for Polynomial {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self(std::array::from_fn(|power| self.0[power] + other.0[power]))
    }
}

impl Sub for Polynomial {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self(std::array::from_fn(|power| self.0[power] - other.0[power]))
    }
}

impl Mul for Polynomial {
    type Output = Self;

    fn mul(self, other: Self) -> Self {
        Self(std::array::from_fn(|power| {
            (0..=power)
                .map(|first| self.0[first] * other.0[power - first])
                .sum()
        }))
    }
}

impl Mul<f64> for Polynomial {
    type Output = Self;

    fn mul(self, factor: f64) -> Self {
        Self(self.0.map(|coefficient| coefficient * factor))
    }
}
