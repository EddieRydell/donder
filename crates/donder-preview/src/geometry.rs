use donder_model::DonderProject;
use donder_model::PreparedFixtureDefinitions;

#[derive(Clone, Debug)]
pub struct PreviewGeometry {
    /// Each light's position in meters and its radius.
    pub instances: Vec<[f32; 4]>,
    pub fixtures: Vec<(u32, usize)>,
}

impl PreviewGeometry {
    pub fn from_project(project: &DonderProject) -> Self {
        let layout = project.layout();
        let definitions = PreparedFixtureDefinitions::prepare(
            project.reusable::<donder_model::FixtureDefinition>(),
        );
        let layout = definitions.prepare_layout(&layout);
        let mut instances = Vec::new();
        let mut fixtures = Vec::new();
        for fixture in &layout.instances {
            let pixels = fixture.pixels.as_ref();
            for pixel in pixels {
                let point = fixture.transform.transform_point3(pixel.position);
                instances.push([point.x, point.y, point.z, pixel.diameter_meters / 2.0]);
            }
            fixtures.push((fixture.id.0, pixels.len()));
        }
        Self {
            instances,
            fixtures,
        }
    }
}
