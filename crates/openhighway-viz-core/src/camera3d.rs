//! The camera of the three-dimensional view. Renderers and picking use the same one, so that a click
//! hits what is drawn there.

use openhighway_core::{Camera3d, CoreError, Projection3d, Result};

pub(crate) type Vec3 = [f64; 3];

/// Objects closer than this share of the distance to the target are not drawn.
const NEAR_SHARE: f64 = 0.01;

pub(crate) fn dot(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Checks a camera, and limits its angles to those that the renderers support.
pub(crate) fn normalized(camera: &Camera3d) -> Result<Camera3d> {
    let [x, y, z] = camera.target_um;
    let numbers = [x, y, z, camera.yaw_deg, camera.pitch_deg, camera.fov_deg];
    // Far beyond any wafer. Also keeps the arithmetic with these numbers finite.
    let is_valid = numbers.iter().all(|v| v.abs() < 1e9);
    if !is_valid || !(1e-6..1e9).contains(&camera.distance_um) {
        return Err(CoreError::Config(format!(
            "invalid 3D camera: target {:?} um, yaw {}, pitch {}, field of view {}, distance {} um",
            camera.target_um, camera.yaw_deg, camera.pitch_deg, camera.fov_deg, camera.distance_um
        )));
    }
    Ok(Camera3d {
        pitch_deg: camera.pitch_deg.clamp(2.0, 89.0),
        fov_deg: camera.fov_deg.clamp(10.0, 90.0),
        ..camera.clone()
    })
}

/// A box in the coordinates of a view: micrometers, with the height multiplied by the Z scale.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Extent {
    pub(crate) min: Vec3,
    pub(crate) max: Vec3,
}

impl Extent {
    fn corners(&self) -> impl Iterator<Item = Vec3> {
        (0..8).map(|i| {
            [0, 1, 2].map(|a| {
                if i >> a & 1 == 0 {
                    self.min[a]
                } else {
                    self.max[a]
                }
            })
        })
    }
}

/// Directions of a camera.
struct Axes {
    right: Vec3,
    up: Vec3,
    /// Away from the viewer.
    forward: Vec3,
}

impl Axes {
    fn new(camera: &Camera3d) -> Self {
        let (yaw_sin, yaw_cos) = camera.yaw_deg.to_radians().sin_cos();
        let (pitch_sin, pitch_cos) = camera.pitch_deg.to_radians().sin_cos();
        Self {
            right: [-yaw_sin, yaw_cos, 0.0],
            up: [-pitch_sin * yaw_cos, -pitch_sin * yaw_sin, pitch_cos],
            forward: [-pitch_cos * yaw_cos, -pitch_cos * yaw_sin, -pitch_sin],
        }
    }
}

/// A half line through a pixel. Its parameter is the distance from the plane of the viewer.
#[derive(Debug, Clone, Copy)]
pub struct Ray3d {
    pub origin: [f64; 3],
    pub direction: [f64; 3],
}

/// Maps the boxes of a scene to the screen, and pixels back to rays.
#[derive(Debug, Clone)]
pub struct View3d {
    size_px: [f64; 2],
    eye: Vec3,
    right: Vec3,
    up: Vec3,
    forward: Vec3,
    /// Half of the visible width and height, at a distance of one for a perspective view.
    half: [f64; 2],
    near: f64,
    far: f64,
    is_perspective: bool,
}

impl View3d {
    /// `target` and `extent`, which is all that may be visible, are in the coordinates of the scene.
    pub(crate) fn new(camera: &Camera3d, target: Vec3, extent: &Extent, size_px: [u32; 2]) -> Self {
        let Axes { right, up, forward } = Axes::new(camera);
        let eye = [0, 1, 2].map(|i| target[i] - forward[i] * camera.distance_um);
        let size_px = size_px.map(f64::from);
        let is_perspective = camera.projection == Projection3d::Perspective;
        let tangent = (camera.fov_deg.to_radians() / 2.0).tan();
        // What is at the distance of the target has the same size in both projections.
        let height = match is_perspective {
            true => tangent,
            false => tangent * camera.distance_um,
        };
        let depths = extent
            .corners()
            .map(|p| dot(forward, [0, 1, 2].map(|i| p[i] - eye[i])));
        let [low, high] = depths.fold([f64::INFINITY, f64::NEG_INFINITY], |[low, high], d| {
            [low.min(d), high.max(d)]
        });
        // The closer the limits, the better the depth buffer tells surfaces apart.
        let margin = (high - low) * 1e-3 + 1e-6;
        let near = match is_perspective {
            true => (low - margin).max(camera.distance_um * NEAR_SHARE),
            false => low - margin,
        };
        Self {
            size_px,
            eye,
            right,
            up,
            forward,
            half: [height * size_px[0] / size_px[1], height],
            near,
            far: (high + margin).max(near + margin),
            is_perspective,
        }
    }

    /// For vertex shaders: column by column, with a depth from zero to one.
    pub fn view_projection(&self) -> [[f32; 4]; 4] {
        let range = self.far - self.near;
        let row = |axis: Vec3, scale: f64| {
            let offset = -dot(axis, self.eye) * scale;
            [axis[0] * scale, axis[1] * scale, axis[2] * scale, offset]
        };
        let x = row(self.right, 1.0 / self.half[0]);
        let y = row(self.up, 1.0 / self.half[1]);
        let depth = row(self.forward, 1.0);
        let (z, w) = if self.is_perspective {
            let scale = self.far / range;
            let mut z = depth.map(|v| v * scale);
            z[3] -= self.near * scale;
            (z, depth)
        } else {
            let mut z = depth.map(|v| v / range);
            z[3] -= self.near / range;
            (z, [0.0, 0.0, 0.0, 1.0])
        };
        [0, 1, 2, 3].map(|column| [x, y, z, w].map(|row| row[column] as f32))
    }

    /// Nothing closer or further away is drawn.
    pub fn depth_range(&self) -> [f64; 2] {
        [self.near, self.far]
    }

    /// Position across the view, and depth.
    pub fn to_camera(&self, p: [f64; 3]) -> [f64; 3] {
        let p = [0, 1, 2].map(|i| p[i] - self.eye[i]);
        [dot(self.right, p), dot(self.up, p), dot(self.forward, p)]
    }

    /// Pixel of a position of [`View3d::to_camera`] that is in front of the viewer.
    pub fn to_pixel(&self, [x, y, depth]: [f64; 3]) -> [f64; 2] {
        let scale = if self.is_perspective { depth } else { 1.0 };
        [
            (x / (self.half[0] * scale) + 1.0) / 2.0 * self.size_px[0],
            (1.0 - y / (self.half[1] * scale)) / 2.0 * self.size_px[1],
        ]
    }

    /// Whether the viewer is on the outer side of a face that is perpendicular to an axis.
    pub fn sees_face(&self, axis: usize, position: f64, is_upper: bool) -> bool {
        let toward_viewer = match self.is_perspective {
            true => self.eye[axis] - position,
            false => -self.forward[axis],
        };
        if is_upper {
            toward_viewer > 0.0
        } else {
            toward_viewer < 0.0
        }
    }

    /// The ray through a point of the screen. Pixels have their centers at halves.
    pub fn ray(&self, x_px: f64, y_px: f64) -> Ray3d {
        let x = (x_px / self.size_px[0] * 2.0 - 1.0) * self.half[0];
        let y = (1.0 - y_px / self.size_px[1] * 2.0) * self.half[1];
        let across = [0, 1, 2].map(|i| self.right[i] * x + self.up[i] * y);
        if self.is_perspective {
            Ray3d {
                origin: self.eye,
                direction: [0, 1, 2].map(|i| self.forward[i] + across[i]),
            }
        } else {
            Ray3d {
                origin: [0, 1, 2].map(|i| self.eye[i] + across[i]),
                direction: self.forward,
            }
        }
    }
}

/// How far a camera has to be from its target to have everything in `extent` on the screen.
pub(crate) fn distance_to_fit(
    camera: &Camera3d,
    target: Vec3,
    extent: &Extent,
    size_px: [u32; 2],
) -> f64 {
    const MARGIN: f64 = 1.06;
    let axes = Axes::new(camera);
    let tangent = (camera.fov_deg.to_radians() / 2.0).tan();
    let [width, height] = size_px.map(f64::from);
    let half = [tangent * width / height, tangent];
    let needed = extent.corners().map(|corner| {
        let p = [0, 1, 2].map(|i| corner[i] - target[i]);
        let across = (dot(axes.right, p).abs() / half[0]).max(dot(axes.up, p).abs() / half[1]);
        match camera.projection {
            Projection3d::Perspective => across * MARGIN - dot(axes.forward, p),
            Projection3d::Orthographic => across * MARGIN,
        }
    });
    needed.fold(1e-3, f64::max)
}
