//! The page placement that maps a GLB's frame to the engine's world.
//!
//! A page's placement is one row-major 4x4 matrix applied to directions after
//! every per-prop transform the GLB already carries. The upper-left 3x3 must
//! be a rotation times one uniform scale: a shear or a non-uniform scale would
//! tilt a unit vector, and a reflection would flip it. Translation never moves
//! a direction. A uniform scale and a translation leave a unit direction
//! unchanged after normalisation, so only the rotation is stored.
//!
//! The matrix uses the column-vector convention, as glTF does:
//!
//! ```text
//! | m00 m01 m02 m03 |   | x |
//! | m10 m11 m12 m13 | * | y |
//! | m20 m21 m22 m23 |   | z |
//! |  0   0   0   1  |   | 1 |
//! ```
//!
//! The translation is the last column `(m03, m13, m23)`.
//!
//! The applied map stores the normalised rotation. A consumer that applies the
//! declared matrix itself must normalise the resulting direction, because the
//! matrix may carry one uniform scale.

use thiserror::Error;

/// How far a column's length may differ from the others, and how far two
/// columns may lean from a right angle, before the matrix is not a rotation
/// with one uniform scale.
const TOLERANCE: f32 = 1e-4;

/// A page placement that a direction vector can be rotated by.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// The rotation's three unit columns, in the GLB frame.
    columns: [[f32; 3]; 3],
}

/// A placement matrix that is not a rotation with one uniform scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum PlacementError {
    #[error("has a value that is not finite")]
    NonFinite,
    #[error("is not affine; its last row must be [0, 0, 0, 1]")]
    NotAffine,
    #[error("has a scale so large that its squared column length overflows a 32-bit float")]
    Overflow,
    #[error("has a zero or near-zero scale")]
    Degenerate,
    #[error(
        "changes the scale differently along its axes; a non-uniform scale would tilt a direction"
    )]
    NonUniformScale,
    #[error("contains shear; its upper-left 3x3 must be a rotation times one uniform scale")]
    Shear,
    #[error("is a reflection, not a rotation; its determinant is not positive")]
    Reflection,
}

impl Placement {
    /// The identity placement.
    pub fn identity() -> Self {
        Self {
            columns: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        }
    }

    /// Read a row-major 4x4 matrix, requiring a rigid or uniformly scaled
    /// rotation.
    pub fn from_matrix(matrix: [[f32; 4]; 4]) -> Result<Self, PlacementError> {
        if matrix.iter().flatten().any(|value| !value.is_finite()) {
            return Err(PlacementError::NonFinite);
        }
        let affine = matrix[3][0].abs() <= TOLERANCE
            && matrix[3][1].abs() <= TOLERANCE
            && matrix[3][2].abs() <= TOLERANCE
            && (matrix[3][3] - 1.0).abs() <= TOLERANCE;
        if !affine {
            return Err(PlacementError::NotAffine);
        }

        // The upper-left 3x3's columns, as the matrix's first three columns.
        let columns = [
            [matrix[0][0], matrix[1][0], matrix[2][0]],
            [matrix[0][1], matrix[1][1], matrix[2][1]],
            [matrix[0][2], matrix[1][2], matrix[2][2]],
        ];
        let lengths = columns.map(length);
        if lengths.iter().any(|length| !length.is_finite()) {
            // The values are finite, so a non-finite length means the square
            // overflowed. A huge scale is not a degenerate one.
            return Err(PlacementError::Overflow);
        }
        if lengths.iter().any(|length| *length <= 1e-6) {
            return Err(PlacementError::Degenerate);
        }
        // Normalise each column before the angle test, so a shear reports as
        // a shear even though it also changes a column's length. A pure
        // non-uniform scale keeps the columns at right angles and reports the
        // scale instead.
        let unit = [
            scale_vector(columns[0], 1.0 / lengths[0]),
            scale_vector(columns[1], 1.0 / lengths[1]),
            scale_vector(columns[2], 1.0 / lengths[2]),
        ];
        if dot(unit[0], unit[1]).abs() > TOLERANCE
            || dot(unit[0], unit[2]).abs() > TOLERANCE
            || dot(unit[1], unit[2]).abs() > TOLERANCE
        {
            return Err(PlacementError::Shear);
        }
        let scale = lengths[0];
        if lengths
            .iter()
            .any(|length| (length - scale).abs() > TOLERANCE * scale)
        {
            return Err(PlacementError::NonUniformScale);
        }
        if dot(unit[0], cross(unit[1], unit[2])) <= 0.0 {
            return Err(PlacementError::Reflection);
        }
        Ok(Self { columns: unit })
    }

    /// True when the rotation is the identity, so a direction is unchanged.
    pub fn is_identity(&self) -> bool {
        self.columns == [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
    }

    /// Rotate a direction into the engine's world and renormalise it.
    ///
    /// A zero vector stays zero. Translation and a uniform scale never affect
    /// the result of a unit vector.
    pub fn rotate(&self, direction: [f32; 3]) -> [f32; 3] {
        let rotated = [
            self.columns[0][0] * direction[0]
                + self.columns[1][0] * direction[1]
                + self.columns[2][0] * direction[2],
            self.columns[0][1] * direction[0]
                + self.columns[1][1] * direction[1]
                + self.columns[2][1] * direction[2],
            self.columns[0][2] * direction[0]
                + self.columns[1][2] * direction[1]
                + self.columns[2][2] * direction[2],
        ];
        let magnitude = length(rotated);
        if !magnitude.is_finite() || magnitude <= 1e-9 {
            return [0.0; 3];
        }
        scale_vector(rotated, 1.0 / magnitude)
    }
}

fn length(value: [f32; 3]) -> f32 {
    (value[0] * value[0] + value[1] * value[1] + value[2] * value[2]).sqrt()
}

fn scale_vector(value: [f32; 3], factor: f32) -> [f32; 3] {
    [value[0] * factor, value[1] * factor, value[2] * factor]
}

fn dot(left: [f32; 3], right: [f32; 3]) -> f32 {
    left[0] * right[0] + left[1] * right[1] + left[2] * right[2]
}

fn cross(left: [f32; 3], right: [f32; 3]) -> [f32; 3] {
    [
        left[1] * right[2] - left[2] * right[1],
        left[2] * right[0] - left[0] * right[2],
        left[0] * right[1] - left[1] * right[0],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: [f32; 3], expected: [f32; 3]) {
        for axis in 0..3 {
            assert!(
                (actual[axis] - expected[axis]).abs() < 1e-6,
                "{actual:?} is not {expected:?}"
            );
        }
    }

    /// Bind two 4x4 matrices element by element. The quaternion arithmetic
    /// rounds the zeros by a few float32 steps, so the check keeps a rounding
    /// tolerance rather than an exact equality.
    fn assert_matrix_close(actual: [[f32; 4]; 4], expected: [[f32; 4]; 4]) {
        for row in 0..4 {
            for column in 0..4 {
                assert!(
                    (actual[row][column] - expected[row][column]).abs() <= 1e-6,
                    "matrix [{row}][{column}] is {} against {}",
                    actual[row][column],
                    expected[row][column]
                );
            }
        }
    }

    #[test]
    fn the_identity_leaves_a_direction_alone() {
        let placement = Placement::from_matrix([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
        .expect("the identity");
        assert_close(placement.rotate([0.6, 0.0, 0.8]), [0.6, 0.0, 0.8]);
        assert_eq!(placement, Placement::identity());
    }

    #[test]
    fn a_quarter_turn_rotates_a_known_vector() {
        // A positive quarter turn about z takes +x toward +y.
        let placement = Placement::from_matrix([
            [0.0, -1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
        .expect("a quarter turn");
        assert_close(placement.rotate([1.0, 0.0, 0.0]), [0.0, 1.0, 0.0]);
        assert_close(placement.rotate([0.0, 1.0, 0.0]), [-1.0, 0.0, 0.0]);
        assert_close(placement.rotate([0.0, 0.0, 1.0]), [0.0, 0.0, 1.0]);
    }

    #[test]
    fn translation_never_moves_a_direction() {
        let placement = Placement::from_matrix([
            [1.0, 0.0, 0.0, 10.0],
            [0.0, 1.0, 0.0, -20.0],
            [0.0, 0.0, 1.0, 30.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
        .expect("a translated identity");
        assert_close(placement.rotate([0.6, 0.0, 0.8]), [0.6, 0.0, 0.8]);
    }

    #[test]
    fn a_uniform_scale_leaves_a_unit_direction_unchanged() {
        let placement = Placement::from_matrix([
            [0.0, -2.0, 0.0, 0.0],
            [2.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 2.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
        .expect("a scaled quarter turn");
        assert_close(placement.rotate([1.0, 0.0, 0.0]), [0.0, 1.0, 0.0]);
    }

    #[test]
    fn a_non_uniform_scale_is_refused() {
        let error = Placement::from_matrix([
            [2.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
        .expect_err("a non-uniform scale");
        assert_eq!(error, PlacementError::NonUniformScale);
    }

    #[test]
    fn a_shear_is_refused() {
        let error = Placement::from_matrix([
            [1.0, 0.1, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
        .expect_err("a shear");
        assert_eq!(error, PlacementError::Shear);
    }

    #[test]
    fn a_reflection_is_refused() {
        let error = Placement::from_matrix([
            [-1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
        .expect_err("a reflection");
        assert_eq!(error, PlacementError::Reflection);
    }

    #[test]
    fn a_non_finite_or_non_affine_matrix_is_refused() {
        let error = Placement::from_matrix([
            [1.0, 0.0, 0.0, f32::NAN],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
        .expect_err("not finite");
        assert_eq!(error, PlacementError::NonFinite);

        let error = Placement::from_matrix([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0, 1.0],
        ])
        .expect_err("not affine");
        assert_eq!(error, PlacementError::NotAffine);

        let error = Placement::from_matrix([[0.0; 4]; 4]).expect_err("not a transform");
        assert!(matches!(
            error,
            PlacementError::NotAffine | PlacementError::Degenerate
        ));
    }
    /// The rotation matrix of a quaternion `(x, y, z, w)` of any length.
    ///
    /// Dividing by the squared norm keeps the proportional form exact: the
    /// input `(0, -sqrt(1/2), 0, sqrt(1/2))` is `(0, -1, 0, 1) / sqrt(2)`,
    /// and the latter's matrix has exact integer entries.
    fn from_quaternion([x, y, z, w]: [f32; 4]) -> [[f32; 4]; 4] {
        let scale = 1.0 / (x * x + y * y + z * z + w * w);
        [
            [
                (w * w + x * x - y * y - z * z) * scale,
                2.0 * (x * y - z * w) * scale,
                2.0 * (x * z + y * w) * scale,
                0.0,
            ],
            [
                2.0 * (x * y + z * w) * scale,
                (w * w - x * x + y * y - z * z) * scale,
                2.0 * (y * z - x * w) * scale,
                0.0,
            ],
            [
                2.0 * (x * z - y * w) * scale,
                2.0 * (y * z + x * w) * scale,
                (w * w - x * x - y * y + z * z) * scale,
                0.0,
            ],
            [0.0, 0.0, 0.0, 1.0],
        ]
    }

    #[test]
    fn a_quarter_turn_about_the_up_axis_maps_the_known_vectors() {
        // A -90 degree turn about the up axis (+Y), quaternion
        // (0, -sqrt(1/2), 0, sqrt(1/2)). Its matrix is
        // [[0, 0, -1, 0], [0, 1, 0, 0], [1, 0, 0, 0], [0, 0, 0, 1]]
        // and its vector map is (x, y, z) -> (-z, y, x).
        let root_half = std::f32::consts::FRAC_1_SQRT_2;
        let quaternion = [0.0, -root_half, 0.0, root_half];
        let matrix = from_quaternion(quaternion);
        let json_matrix = [
            [0.0, 0.0, -1.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        // The proportional integer form divides by a norm of exactly two, so
        // its matrix is exactly the written one. The stated decimal form is
        // bound to the same matrix within f32 rounding.
        assert_eq!(from_quaternion([0.0, -1.0, 0.0, 1.0]), json_matrix);
        assert_matrix_close(matrix, json_matrix);
        let placement = Placement::from_matrix(matrix).expect("the quarter turn");
        assert_close(placement.rotate([1.0, 0.0, 0.0]), [0.0, 0.0, 1.0]);
        assert_close(placement.rotate([0.0, 0.0, 1.0]), [-1.0, 0.0, 0.0]);
        assert_close(placement.rotate([0.0, 1.0, 0.0]), [0.0, 1.0, 0.0]);

        let written = Placement::from_matrix(json_matrix).expect("the written matrix");
        assert_close(written.rotate([1.0, 0.0, 0.0]), [0.0, 0.0, 1.0]);
        assert_close(written.rotate([0.0, 0.0, 1.0]), [-1.0, 0.0, 0.0]);
    }
    #[test]
    fn a_uniform_scale_that_overflows_is_named() {
        // 2e19 squared passes f32's largest value, so the squared column
        // length is infinite. The matrix's entries are finite; this is an
        // overflow, not a degenerate scale.
        let error = Placement::from_matrix([
            [2.0e19, 0.0, 0.0, 0.0],
            [0.0, 2.0e19, 0.0, 0.0],
            [0.0, 0.0, 2.0e19, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
        .expect_err("an overflowing scale");
        assert_eq!(error, PlacementError::Overflow);
    }

    #[test]
    fn a_zero_or_tiny_column_is_degenerate() {
        // A valid affine last row with a zero first column reaches the length
        // test; the all-zero matrix fails the affine test first.
        let error = Placement::from_matrix([
            [0.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
        .expect_err("a zero column");
        assert_eq!(error, PlacementError::Degenerate);

        let error = Placement::from_matrix([
            [1.0e-7, 0.0, 0.0, 0.0],
            [0.0, 1.0e-7, 0.0, 0.0],
            [0.0, 0.0, 1.0e-7, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
        .expect_err("a tiny scale");
        assert_eq!(error, PlacementError::Degenerate);
    }
}
