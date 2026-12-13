// SPDX-License-Identifier: GPL-3.0-only
use lavashell_enum_values::enum_with_values;

// https://www.itu.int/rec/R-REC-BT.709
const D65_WHITE: (f64, f64) = (0.3127, 0.3290);

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ColorPrimaries {
        Srgb,
        DisplayP3,
        Rec2020,
    }

    pub const ALL;
}

const fn chromaticity_to_xyz((x, y): (f64, f64)) -> [f64; 3] {
    [x / y, 1.0, (1.0 - x - y) / y]
}

impl ColorPrimaries {
    const fn red_green_blue(self) -> [(f64, f64); 3] {
        match self {
            // https://www.itu.int/rec/R-REC-BT.709
            Self::Srgb => [(0.64, 0.33), (0.30, 0.60), (0.15, 0.06)],
            // https://www.color.org/chardata/rgb/DisplayP3.xalter
            Self::DisplayP3 => [(0.68, 0.32), (0.265, 0.69), (0.15, 0.06)],
            // https://www.itu.int/rec/R-REC-BT.2020
            Self::Rec2020 => [(0.708, 0.292), (0.170, 0.797), (0.131, 0.046)],
        }
    }

    const fn compute_rgb_to_xyz(self) -> GamutMatrix {
        let [red, green, blue] = self.red_green_blue();
        let red = chromaticity_to_xyz(red);
        let green = chromaticity_to_xyz(green);
        let blue = chromaticity_to_xyz(blue);
        let primaries = GamutMatrix([
            [red[0], green[0], blue[0]],
            [red[1], green[1], blue[1]],
            [red[2], green[2], blue[2]],
        ]);
        let [sr, sg, sb] = primaries.invert().mul_vec(chromaticity_to_xyz(D65_WHITE));
        let rows = primaries.0;
        GamutMatrix([
            [sr * rows[0][0], sg * rows[0][1], sb * rows[0][2]],
            [sr * rows[1][0], sg * rows[1][1], sb * rows[1][2]],
            [sr * rows[2][0], sg * rows[2][1], sb * rows[2][2]],
        ])
    }

    const fn compute_to_primaries(self, destination: Self) -> GamutMatrix {
        destination.rgb_to_xyz().invert().mul_mat(self.rgb_to_xyz())
    }

    #[must_use]
    pub const fn rgb_to_xyz(self) -> GamutMatrix {
        match self {
            Self::Srgb => const { Self::Srgb.compute_rgb_to_xyz() },
            Self::DisplayP3 => const { Self::DisplayP3.compute_rgb_to_xyz() },
            Self::Rec2020 => const { Self::Rec2020.compute_rgb_to_xyz() },
        }
    }

    #[must_use]
    pub const fn to_primaries(self, destination: Self) -> GamutMatrix {
        match (self, destination) {
            (Self::Srgb, Self::Srgb) => const { Self::Srgb.compute_to_primaries(Self::Srgb) },
            (Self::Srgb, Self::DisplayP3) => {
                const { Self::Srgb.compute_to_primaries(Self::DisplayP3) }
            }
            (Self::Srgb, Self::Rec2020) => const { Self::Srgb.compute_to_primaries(Self::Rec2020) },
            (Self::DisplayP3, Self::Srgb) => {
                const { Self::DisplayP3.compute_to_primaries(Self::Srgb) }
            }
            (Self::DisplayP3, Self::DisplayP3) => {
                const { Self::DisplayP3.compute_to_primaries(Self::DisplayP3) }
            }
            (Self::DisplayP3, Self::Rec2020) => {
                const { Self::DisplayP3.compute_to_primaries(Self::Rec2020) }
            }
            (Self::Rec2020, Self::Srgb) => const { Self::Rec2020.compute_to_primaries(Self::Srgb) },
            (Self::Rec2020, Self::DisplayP3) => {
                const { Self::Rec2020.compute_to_primaries(Self::DisplayP3) }
            }
            (Self::Rec2020, Self::Rec2020) => {
                const { Self::Rec2020.compute_to_primaries(Self::Rec2020) }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GamutMatrix([[f64; 3]; 3]);

impl GamutMatrix {
    #[must_use]
    pub const fn from_rows(rows: [[f64; 3]; 3]) -> Self {
        Self(rows)
    }

    #[must_use]
    pub const fn rows(self) -> [[f64; 3]; 3] {
        self.0
    }

    #[must_use]
    pub const fn mul_vec(self, v: [f64; 3]) -> [f64; 3] {
        let m = self.0;
        [
            m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
            m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
            m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
        ]
    }

    #[must_use]
    pub const fn mul_mat(self, rhs: Self) -> Self {
        let mut rows = [[0.0; 3]; 3];
        let mut row = 0;
        while row < 3 {
            let mut column = 0;
            while column < 3 {
                rows[row][column] = self.0[row][0] * rhs.0[0][column]
                    + self.0[row][1] * rhs.0[1][column]
                    + self.0[row][2] * rhs.0[2][column];
                column += 1;
            }
            row += 1;
        }
        Self(rows)
    }

    const fn invert(self) -> Self {
        let m = self.0;
        let c00 = m[1][1] * m[2][2] - m[1][2] * m[2][1];
        let c01 = -(m[1][0] * m[2][2] - m[1][2] * m[2][0]);
        let c02 = m[1][0] * m[2][1] - m[1][1] * m[2][0];
        let c10 = -(m[0][1] * m[2][2] - m[0][2] * m[2][1]);
        let c11 = m[0][0] * m[2][2] - m[0][2] * m[2][0];
        let c12 = -(m[0][0] * m[2][1] - m[0][1] * m[2][0]);
        let c20 = m[0][1] * m[1][2] - m[0][2] * m[1][1];
        let c21 = -(m[0][0] * m[1][2] - m[0][2] * m[1][0]);
        let c22 = m[0][0] * m[1][1] - m[0][1] * m[1][0];
        let inverse_determinant = 1.0 / (m[0][0] * c00 + m[0][1] * c01 + m[0][2] * c02);
        Self([
            [
                c00 * inverse_determinant,
                c10 * inverse_determinant,
                c20 * inverse_determinant,
            ],
            [
                c01 * inverse_determinant,
                c11 * inverse_determinant,
                c21 * inverse_determinant,
            ],
            [
                c02 * inverse_determinant,
                c12 * inverse_determinant,
                c22 * inverse_determinant,
            ],
        ])
    }
}

#[cfg(test)]
mod tests;
