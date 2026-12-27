//! CPU-side stage geometry. The window is a rounded-rectangle slab whose top cap is at
//! y = 0 and whose rim extrudes downward; the whole mesh is translated by the lift.

pub const WINDOW_HALF_WIDTH: f32 = 720.0;
pub const WINDOW_HALF_HEIGHT: f32 = 450.0;
pub const WINDOW_CORNER: f32 = 12.0;
pub const WINDOW_THICKNESS: f32 = 5.0;
pub const SURFACE_SIZE: f32 = 10000.0;
pub const CURVE_SEGMENTS: usize = 24;

#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GeometryGroup {
    pub start: u32,
    pub count: u32,
    pub material_index: u32,
}

pub struct WindowGeometry {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub groups: [GeometryGroup; 2],
}

fn bake_uv(x: f32, z: f32) -> [f32; 2] {
    [
        (x + WINDOW_HALF_WIDTH) / (2.0 * WINDOW_HALF_WIDTH),
        (z + WINDOW_HALF_HEIGHT) / (2.0 * WINDOW_HALF_HEIGHT),
    ]
}

/// The rounded-rect outline in the world XZ plane. Twin (x, y) maps to world
/// (x − 720, z = y − 450), so v grows toward +z, the window's bottom edge.
pub fn rounded_rect_outline() -> Vec<(f32, f32)> {
    let hw = WINDOW_HALF_WIDTH;
    let hh = WINDOW_HALF_HEIGHT;
    let r = WINDOW_CORNER;
    let mut points = Vec::new();
    let centres = [
        (hw - r, -hh + r, -std::f32::consts::FRAC_PI_2),
        (hw - r, hh - r, 0.0),
        (-hw + r, hh - r, std::f32::consts::FRAC_PI_2),
        (-hw + r, -hh + r, std::f32::consts::PI),
    ];
    for &(cx, cz, start) in &centres {
        for step in 0..=CURVE_SEGMENTS {
            if !points.is_empty() && step == 0 {
                continue;
            }
            let angle = start + (step as f32 / CURVE_SEGMENTS as f32) * std::f32::consts::FRAC_PI_2;
            points.push((cx + r * angle.cos(), cz + r * angle.sin()));
        }
    }
    points
}

pub fn create_window_geometry() -> WindowGeometry {
    let outline = rounded_rect_outline();
    let n = outline.len();
    let mut vertices = Vec::with_capacity(4 * n + 2);
    let mut indices = Vec::new();

    // Caps: two centre vertices plus two rings. The fans are an exact triangulation of
    // this convex polygon; three's ExtrudeGeometry triangulates the same boundary with
    // earcut, so vertex order differs but the shape, UVs, normals and material split match.
    let top_centre = vertices.len() as u32;
    vertices.push(Vertex {
        position: [0.0, 0.0, 0.0],
        normal: [0.0, 1.0, 0.0],
        uv: bake_uv(0.0, 0.0),
    });
    let top_ring = vertices.len() as u32;
    for &(x, z) in &outline {
        vertices.push(Vertex {
            position: [x, 0.0, z],
            normal: [0.0, 1.0, 0.0],
            uv: bake_uv(x, z),
        });
    }
    let bottom_centre = vertices.len() as u32;
    vertices.push(Vertex {
        position: [0.0, -WINDOW_THICKNESS, 0.0],
        normal: [0.0, -1.0, 0.0],
        uv: bake_uv(0.0, 0.0),
    });
    let bottom_ring = vertices.len() as u32;
    for &(x, z) in &outline {
        vertices.push(Vertex {
            position: [x, -WINDOW_THICKNESS, z],
            normal: [0.0, -1.0, 0.0],
            uv: bake_uv(x, z),
        });
    }

    let mut area = 0.0f32;
    for i in 0..n {
        let (ax, az) = outline[i];
        let (bx, bz) = outline[(i + 1) % n];
        area += ax * bz - bx * az;
    }
    for i in 0..n {
        let a = top_ring + i as u32;
        let b = top_ring + ((i + 1) % n) as u32;
        if area > 0.0 {
            indices.extend([top_centre, b, a]);
        } else {
            indices.extend([top_centre, a, b]);
        }
        let a = bottom_ring + i as u32;
        let b = bottom_ring + ((i + 1) % n) as u32;
        if area > 0.0 {
            indices.extend([bottom_centre, a, b]);
        } else {
            indices.extend([bottom_centre, b, a]);
        }
    }
    let cap_count = indices.len() as u32;

    let side_start = vertices.len() as u32;
    for &(x, z) in &outline {
        let len = (x * x + z * z).sqrt().max(1e-6);
        let normal = [x / len, 0.0, z / len];
        for y in [0.0, -WINDOW_THICKNESS] {
            vertices.push(Vertex {
                position: [x, y, z],
                normal,
                uv: bake_uv(x, z),
            });
        }
    }
    let side_index_start = indices.len() as u32;
    for i in 0..n {
        let next = (i + 1) % n;
        let ta = side_start + 2 * i as u32;
        let ba = ta + 1;
        let tb = side_start + 2 * next as u32;
        let bb = tb + 1;
        indices.extend([ta, ba, tb, tb, ba, bb]);
    }
    let side_count = indices.len() as u32 - side_index_start as u32;

    WindowGeometry {
        vertices,
        indices,
        groups: [
            GeometryGroup {
                start: 0,
                count: cap_count,
                material_index: 0,
            },
            GeometryGroup {
                start: side_index_start as u32,
                count: side_count,
                material_index: 1,
            },
        ],
    }
}

pub fn create_surface_geometry() -> (Vec<Vertex>, Vec<u32>) {
    let h = SURFACE_SIZE / 2.0;
    let vertices = vec![
        Vertex {
            position: [-h, 0.0, -h],
            normal: [0.0, 1.0, 0.0],
            uv: [0.0, 0.0],
        },
        Vertex {
            position: [h, 0.0, -h],
            normal: [0.0, 1.0, 0.0],
            uv: [1.0, 0.0],
        },
        Vertex {
            position: [h, 0.0, h],
            normal: [0.0, 1.0, 0.0],
            uv: [1.0, 1.0],
        },
        Vertex {
            position: [-h, 0.0, h],
            normal: [0.0, 1.0, 0.0],
            uv: [0.0, 1.0],
        },
    ];
    (vertices, vec![0, 2, 1, 0, 3, 2])
}

/// The unit square in x and z, facing up, with `uv` following them.
pub const QUAD_VERTICES: [Vertex; 4] = [quad_vertex(0.0, 0.0), quad_vertex(1.0, 0.0), quad_vertex(1.0, 1.0), quad_vertex(0.0, 1.0)];
pub const QUAD_INDICES: [u32; 6] = [0, 1, 2, 0, 2, 3];

const fn quad_vertex(x: f32, z: f32) -> Vertex {
    Vertex { position: [x, 0.0, z], normal: [0.0, 1.0, 0.0], uv: [x, z] }
}
