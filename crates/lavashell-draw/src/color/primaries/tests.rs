// SPDX-License-Identifier: GPL-3.0-only
use super::{ColorPrimaries, D65_WHITE, GamutMatrix};

const TOLERANCE: f64 = 1e-12;
const IDENTITY: [[f64; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

const SRGB_TO_XYZ: GamutMatrix = ColorPrimaries::Srgb.rgb_to_xyz();
const DISPLAY_P3_TO_XYZ: GamutMatrix = ColorPrimaries::DisplayP3.rgb_to_xyz();
const REC2020_TO_XYZ: GamutMatrix = ColorPrimaries::Rec2020.rgb_to_xyz();

const SRGB_WHITE: [f64; 3] = SRGB_TO_XYZ.mul_vec([1.0; 3]);
const DISPLAY_P3_WHITE: [f64; 3] = DISPLAY_P3_TO_XYZ.mul_vec([1.0; 3]);
const REC2020_WHITE: [f64; 3] = REC2020_TO_XYZ.mul_vec([1.0; 3]);

const SRGB_REC2020_ROUND_TRIP: GamutMatrix = ColorPrimaries::Rec2020
    .to_primaries(ColorPrimaries::Srgb)
    .mul_mat(ColorPrimaries::Srgb.to_primaries(ColorPrimaries::Rec2020));
const DISPLAY_P3_TRANSITIVE: GamutMatrix = ColorPrimaries::DisplayP3
    .to_primaries(ColorPrimaries::Rec2020)
    .mul_mat(ColorPrimaries::Srgb.to_primaries(ColorPrimaries::DisplayP3));
const SRGB_TO_REC2020: GamutMatrix = ColorPrimaries::Srgb.to_primaries(ColorPrimaries::Rec2020);

fn assert_matrices_close(actual: [[f64; 3]; 3], expected: [[f64; 3]; 3], context: &str) {
    for (row_index, (actual_row, expected_row)) in actual.into_iter().zip(expected).enumerate() {
        for (column_index, (a, b)) in actual_row.into_iter().zip(expected_row).enumerate() {
            assert!(
                (a - b).abs() < TOLERANCE,
                "{context} [{row_index}][{column_index}]: {a} vs {b}"
            );
        }
    }
}

#[test]
fn const_rgb_to_xyz_maps_unit_white_to_d65_and_columns_to_primary_chromaticities() {
    let (white_x, white_y) = D65_WHITE;
    let d65_xyz = [white_x / white_y, 1.0, (1.0 - white_x - white_y) / white_y];
    for (name, white) in [
        ("srgb", SRGB_WHITE),
        ("display_p3", DISPLAY_P3_WHITE),
        ("rec2020", REC2020_WHITE),
    ] {
        for (channel, (actual, expected)) in white.into_iter().zip(d65_xyz).enumerate() {
            assert!(
                (actual - expected).abs() < TOLERANCE,
                "{name} white[{channel}]: {actual} vs {expected}"
            );
        }
    }

    let basis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for primaries in ColorPrimaries::ALL {
        let matrix = primaries.rgb_to_xyz();
        for (actual, expected) in matrix.mul_vec([1.0; 3]).into_iter().zip(d65_xyz) {
            assert!(
                (actual - expected).abs() < TOLERANCE,
                "{primaries:?} white: {actual} vs {expected}"
            );
        }
        for (axis, (expected_x, expected_y)) in basis.into_iter().zip(primaries.red_green_blue()) {
            let [x, y, z] = matrix.mul_vec(axis);
            let sum = x + y + z;
            assert!(
                (x / sum - expected_x).abs() < TOLERANCE,
                "{primaries:?} x: {} vs {expected_x}",
                x / sum
            );
            assert!(
                (y / sum - expected_y).abs() < TOLERANCE,
                "{primaries:?} y: {} vs {expected_y}",
                y / sum
            );
        }
    }
}

#[test]
fn const_to_primaries_satisfies_identity_inversion_and_transitivity() {
    assert_matrices_close(
        SRGB_REC2020_ROUND_TRIP.rows(),
        IDENTITY,
        "const srgb <-> rec2020",
    );
    assert_matrices_close(
        DISPLAY_P3_TRANSITIVE.rows(),
        SRGB_TO_REC2020.rows(),
        "const srgb -> p3 -> rec2020",
    );

    for a in ColorPrimaries::ALL {
        assert_matrices_close(
            a.to_primaries(a).rows(),
            IDENTITY,
            &format!("{a:?} -> {a:?}"),
        );
        for b in ColorPrimaries::ALL {
            let round_trip = b.to_primaries(a).mul_mat(a.to_primaries(b));
            assert_matrices_close(round_trip.rows(), IDENTITY, &format!("{a:?} <-> {b:?}"));
            for c in ColorPrimaries::ALL {
                let composed = b.to_primaries(c).mul_mat(a.to_primaries(b));
                let direct = a.to_primaries(c);
                assert_matrices_close(
                    composed.rows(),
                    direct.rows(),
                    &format!("{a:?} -> {b:?} -> {c:?}"),
                );
            }
        }
    }
}
