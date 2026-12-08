//! The physical film lens and the three.js camera maths it ports. Distances are in pt,
//! angles in degrees; the matrices are f64 exactly as three computes them, then lowered
//! to f32 for D3D at the stage boundary.

use film::eval::{Camera, camera_position, focus_for};
use std::f64::consts::PI;

pub const LENS_NEAR: f64 = 2.0;
pub const LENS_FAR: f64 = 12000.0;
const RAD: f64 = PI / 180.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraPose {
    pub focal_length: f64,
    pub distance: f64,
    pub elevation: f64,
    pub azimuth: f64,
    pub roll: f64,
    pub target: (f64, f64),
}

impl CameraPose {
    pub fn rig(&self) -> Camera {
        Camera {
            elevation: self.elevation,
            azimuth: self.azimuth,
            distance: self.distance,
            target: self.target,
        }
    }
}

pub fn horizontal_fov(focal_length: f64) -> f64 {
    2.0 * (18.0 / focal_length).atan() / RAD
}

pub fn vertical_fov(focal_length: f64, aspect: f64) -> f64 {
    2.0 * (18.0 / (focal_length * aspect)).atan() / RAD
}

pub fn target_point(pose: &CameraPose, lift: f64) -> [f64; 3] {
    [pose.target.0 - 720.0, lift, pose.target.1 - 450.0]
}

pub fn pose_position(pose: &CameraPose) -> [f64; 3] {
    camera_position(&pose.rig())
}

pub fn focus_distance(pose: &CameraPose, lift: f64) -> f64 {
    focus_for(&pose.rig(), lift)
}

/// Column-major 4×4 matrix, the same layout as three.js.
#[derive(Clone, Copy, Debug)]
pub struct Mat4(pub [f64; 16]);

impl Mat4 {
    pub fn identity() -> Mat4 {
        Mat4([
            1.0, 0.0, 0.0, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
            0.0, 0.0, 0.0, 1.0,
        ])
    }

    pub fn mul(self, rhs: Mat4) -> Mat4 {
        let a = self.0;
        let b = rhs.0;
        let mut out = [0.0; 16];
        for col in 0..4 {
            for row in 0..4 {
                out[col * 4 + row] = (0..4).map(|k| a[k * 4 + row] * b[col * 4 + k]).sum();
            }
        }
        Mat4(out)
    }

    pub fn transform_vec4(self, v: [f64; 4]) -> [f64; 4] {
        let m = self.0;
        let mut out = [0.0; 4];
        for row in 0..4 {
            out[row] = m[row] * v[0] + m[4 + row] * v[1] + m[8 + row] * v[2] + m[12 + row] * v[3];
        }
        out
    }

    pub fn transpose32(self) -> [f32; 16] {
        // HLSL receives row-major matrices for row-vector multiplication, which is the
        // transpose of this column-vector matrix. The column-major backing array is
        // therefore already in exactly the order D3D expects.
        self.0.map(|v| v as f32)
    }
}

type V3 = [f64; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn length(v: V3) -> f64 {
    dot(v, v).sqrt()
}
fn normalize(v: V3) -> V3 {
    let n = length(v);
    [v[0] / n, v[1] / n, v[2] / n]
}

/// three.js `Matrix4.lookAt`: z = normalize(eye − target), x = normalize(cross(up, z)),
/// y = cross(z, x), including its small degenerate nudge. Returns the rotation whose
/// columns are x, y and z.
pub fn look_at_rotation(eye: V3, target: V3, up: V3) -> Mat4 {
    let mut z = sub(eye, target);
    if dot(z, z) == 0.0 {
        z[2] = 1.0;
    }
    z = normalize(z);
    let mut x = cross(up, z);
    if dot(x, x) == 0.0 {
        if up[2].abs() == 1.0 {
            z[0] += 0.0001;
        } else {
            z[2] += 0.0001;
        }
        z = normalize(z);
        x = cross(up, z);
    }
    x = normalize(x);
    let y = cross(z, x);
    Mat4([
        x[0], x[1], x[2], 0.0, //
        y[0], y[1], y[2], 0.0, //
        z[0], z[1], z[2], 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ])
}

fn rotation_z(angle: f64) -> Mat4 {
    let (s, c) = angle.sin_cos();
    Mat4([
        c, s, 0.0, 0.0, //
        -s, c, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ])
}

/// Pose the camera exactly as `camera.lookAt(target); camera.rotateZ(roll)` does in
/// three, then return the world-to-camera matrix.
pub fn view_matrix(pose: &CameraPose, lift: f64) -> Mat4 {
    let eye = pose_position(pose);
    let rotation = look_at_rotation(eye, target_point(pose, lift), [0.0, 1.0, 0.0])
        .mul(rotation_z(pose.roll * RAD));
    let m = rotation.0;
    let x = [m[0], m[1], m[2]];
    let y = [m[4], m[5], m[6]];
    let z = [m[8], m[9], m[10]];
    Mat4([
        x[0],
        y[0],
        z[0],
        0.0, //
        x[1],
        y[1],
        z[1],
        0.0, //
        x[2],
        y[2],
        z[2],
        0.0, //
        -dot(x, eye),
        -dot(y, eye),
        -dot(z, eye),
        1.0,
    ])
}

/// Right-handed perspective projection with D3D depth in [0, 1]. The camera looks down
/// local −Z exactly as three's does; only the z slice differs from GL.
pub fn projection_matrix(focal_length: f64, aspect: f64) -> Mat4 {
    let fov = vertical_fov(focal_length, aspect) * RAD;
    let y_scale = 1.0 / (fov / 2.0).tan();
    let x_scale = y_scale / aspect;
    let (n, f) = (LENS_NEAR, LENS_FAR);
    let a = f / (n - f);
    let b = f * n / (n - f);
    Mat4([
        x_scale, 0.0, 0.0, 0.0, //
        0.0, y_scale, 0.0, 0.0, //
        0.0, 0.0, a, -1.0, //
        0.0, 0.0, b, 0.0,
    ])
}

/// Project a world point to D3D NDC, the testable equivalent of three's `Vector3.project`.
pub fn project(pose: &CameraPose, aspect: f64, lift: f64, point: [f64; 3]) -> [f64; 3] {
    let view = view_matrix(pose, lift);
    let projection = projection_matrix(pose.focal_length, aspect);
    let clip = projection
        .mul(view)
        .transform_vec4([point[0], point[1], point[2], 1.0]);
    [clip[0] / clip[3], clip[1] / clip[3], clip[2] / clip[3]]
}

/// Row-major f32 matrices for HLSL row-vector multiplication.
pub fn shader_matrices(pose: &CameraPose, aspect: f64, lift: f64) -> ([f32; 16], [f32; 16]) {
    (
        view_matrix(pose, lift).transpose32(),
        projection_matrix(pose.focal_length, aspect).transpose32(),
    )
}
