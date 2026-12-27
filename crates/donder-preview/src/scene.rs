use bytemuck::{Pod, Zeroable};
use glam::camera::rh::proj::directx::{orthographic, perspective};
use glam::camera::rh::view::look_at_mat4;
use glam::{Mat4, Vec3};

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct PreviewInstance {
    /// The light's layout position in meters (x right, y up, z toward the
    /// viewer) and its radius in meters.
    pub position_radius: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct PreviewColor {
    rgba: [u8; 4],
}

impl PreviewColor {
    pub const fn opaque(rgb: [u8; 3]) -> Self {
        Self {
            rgba: [rgb[0], rgb[1], rgb[2], u8::MAX],
        }
    }
}

#[derive(Clone, Debug)]
pub struct PreviewScene {
    pub revision: u64,
    pub instances: Vec<PreviewInstance>,
    bounds: PreviewBounds,
}

impl PreviewScene {
    pub fn new(revision: u64, instances: Vec<PreviewInstance>) -> Self {
        let bounds = PreviewBounds::from_instances(&instances);
        Self {
            revision,
            instances,
            bounds,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PreviewBounds {
    min: Vec3,
    max: Vec3,
}

impl PreviewBounds {
    fn from_instances(instances: &[PreviewInstance]) -> Self {
        let Some(first) = instances.first() else {
            return Self::default();
        };
        let mut min = instance_position(first);
        let mut max = min;
        for instance in instances.iter().skip(1) {
            let position = instance_position(instance);
            min = min.min(position);
            max = max.max(position);
        }
        Self { min, max }
    }
}

impl Default for PreviewBounds {
    fn default() -> Self {
        Self {
            min: Vec3::ZERO,
            max: Vec3::ONE,
        }
    }
}

fn instance_position(instance: &PreviewInstance) -> Vec3 {
    Vec3::new(
        instance.position_radius[0],
        instance.position_radius[1],
        instance.position_radius[2],
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreviewSize {
    pub width: u32,
    pub height: u32,
}

impl PreviewSize {
    pub fn nonzero(width: u32, height: u32) -> Self {
        Self {
            width: width.max(1),
            height: height.max(1),
        }
    }

    pub fn clamp_to(self, max_dimension: u32) -> Self {
        Self {
            width: self.width.min(max_dimension),
            height: self.height.min(max_dimension),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PreviewStyle {
    pub background_rgb: [u8; 3],
    pub unlit_rgb: [u8; 3],
    pub canvas_fill_ratio: f32,
    pub minimum_radius_pixels: f32,
}

impl PreviewStyle {
    pub fn from_appearance(
        appearance: donder_editor::dto::PreviewAppearance,
    ) -> Result<Self, String> {
        Self {
            background_rgb: appearance.background_rgb,
            unlit_rgb: appearance.unlit_rgb,
            canvas_fill_ratio: appearance.canvas_fill_ratio,
            minimum_radius_pixels: appearance.minimum_radius_pixels,
        }
        .validate()
        .map_err(|error| format!("Preview appearance is invalid: {error}"))
    }

    fn validate(self) -> Result<Self, PreviewStyleError> {
        if !self.canvas_fill_ratio.is_finite()
            || self.canvas_fill_ratio <= 0.0
            || self.canvas_fill_ratio > 1.0
        {
            return Err(PreviewStyleError::CanvasFillRatio);
        }
        if !self.minimum_radius_pixels.is_finite() || self.minimum_radius_pixels < 0.0 {
            return Err(PreviewStyleError::MinimumRadius);
        }
        Ok(self)
    }

    pub fn unlit_color(self) -> PreviewColor {
        PreviewColor::opaque(self.unlit_rgb)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewStyleError {
    CanvasFillRatio,
    MinimumRadius,
}

impl std::fmt::Display for PreviewStyleError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::CanvasFillRatio => "the canvas fill ratio must be above 0 and at most 1",
            Self::MinimumRadius => "the minimum radius must be zero or more pixels",
        })
    }
}

/// How the Preview looks at the layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PreviewView {
    /// Straight on, flat: depth only decides which light is in front.
    Flat,
    /// In perspective from a camera circling the layout's middle.
    Orbit(PreviewOrbit),
}

/// Where the orbiting camera stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreviewOrbit {
    /// Round to the right of straight on, in degrees.
    pub yaw_degrees: f32,
    /// Up above straight on, in degrees.
    pub pitch_degrees: f32,
    /// How much nearer than the distance that fits the whole layout; 1 fits it.
    pub zoom: f32,
}

impl PreviewOrbit {
    /// A little to the left of and above straight on, so depth shows.
    pub const ANGLED: Self = Self {
        yaw_degrees: -20.0,
        pitch_degrees: 12.0,
        zoom: 1.0,
    };
    const MAX_PITCH_DEGREES: f32 = 85.0;
    const ZOOM_RANGE: (f32, f32) = (0.25, 12.0);

    /// A camera that fits the whole layout from this angle.
    pub fn facing(yaw_degrees: f32, pitch_degrees: f32) -> Result<Self, String> {
        if !yaw_degrees.is_finite() {
            return Err("The yaw must be a number of degrees.".into());
        }
        let limit = Self::MAX_PITCH_DEGREES;
        if !(-limit..=limit).contains(&pitch_degrees) {
            return Err(format!(
                "The pitch must be from -{limit} to {limit} degrees."
            ));
        }
        Ok(Self {
            yaw_degrees,
            pitch_degrees,
            zoom: 1.0,
        })
    }

    /// Turn by a drag of this many degrees across and up.
    pub fn turned(self, yaw_degrees: f32, pitch_degrees: f32) -> Self {
        Self {
            yaw_degrees: (self.yaw_degrees + yaw_degrees + 180.0).rem_euclid(360.0) - 180.0,
            pitch_degrees: (self.pitch_degrees + pitch_degrees)
                .clamp(-Self::MAX_PITCH_DEGREES, Self::MAX_PITCH_DEGREES),
            ..self
        }
    }

    /// Move nearer by `factor`, or further for a factor below 1.
    pub fn zoomed(self, factor: f32) -> Self {
        Self {
            zoom: (self.zoom * factor).clamp(Self::ZOOM_RANGE.0, Self::ZOOM_RANGE.1),
            ..self
        }
    }
}

/// The view's transform to clip space, and how many pixels a meter is at
/// clip `w` 1, so the shader sizes each light for its distance.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PreviewCamera {
    pub view_projection: Mat4,
    pub pixels_per_meter: f32,
}

impl PreviewCamera {
    /// The vertical field of view in perspective.
    const FIELD_OF_VIEW_DEGREES: f32 = 35.0;

    pub(crate) fn new(
        scene: &PreviewScene,
        size: PreviewSize,
        fill_ratio: f32,
        view: PreviewView,
    ) -> Self {
        let bounds = scene.bounds;
        let width = size.width as f32;
        let height = size.height as f32;
        let middle = (bounds.min + bounds.max) * 0.5;
        let span = (bounds.max - bounds.min).max(Vec3::ONE);
        match view {
            PreviewView::Flat => {
                let zoom = (width * fill_ratio / span.x)
                    .min(height * fill_ratio / span.y)
                    .max(1.0);
                // Depth only orders the lights: nearer ones, with a higher z, draw in front.
                let depth = span.z * 2.0;
                let projection = orthographic(
                    -width * 0.5 / zoom,
                    width * 0.5 / zoom,
                    -height * 0.5 / zoom,
                    height * 0.5 / zoom,
                    -depth,
                    depth,
                );
                let look = Mat4::from_translation(-middle);
                Self {
                    view_projection: projection * look,
                    pixels_per_meter: zoom,
                }
            }
            PreviewView::Orbit(orbit) => {
                let half_field = Self::FIELD_OF_VIEW_DEGREES.to_radians() * 0.5;
                let aspect = width / height;
                let (yaw, pitch) = (
                    orbit.yaw_degrees.to_radians(),
                    orbit.pitch_degrees.to_radians(),
                );
                let toward_eye = Vec3::new(
                    yaw.sin() * pitch.cos(),
                    pitch.sin(),
                    yaw.cos() * pitch.cos(),
                );
                let right = Vec3::Y.cross(toward_eye).normalize();
                let up = toward_eye.cross(right);
                // Near enough that the lights fill the canvas from this angle as the
                // flat view fills it from the front.
                let (across, down) = (
                    half_field.tan() * aspect * fill_ratio,
                    half_field.tan() * fill_ratio,
                );
                let fit = scene
                    .instances
                    .iter()
                    .map(|instance| {
                        let offset = instance_position(instance) - middle;
                        let nearer = offset.dot(toward_eye);
                        (nearer + offset.dot(right).abs() / across)
                            .max(nearer + offset.dot(up).abs() / down)
                    })
                    // A single light still gets the meter around it that the flat view shows.
                    .fold(0.5 / across.min(down), f32::max);
                let distance = fit / orbit.zoom;
                let eye = middle + toward_eye * distance;
                let radius = span.length() * 0.5;
                let near = (distance - radius).max(distance * 0.01);
                let projection = perspective(half_field * 2.0, aspect, near, distance + radius);
                let look = look_at_mat4(eye, middle, Vec3::Y);
                Self {
                    view_projection: projection * look,
                    pixels_per_meter: height * 0.5 / half_field.tan(),
                }
            }
        }
    }
}
