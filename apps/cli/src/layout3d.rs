//! `openhighway layout3d` and `via-pillars`: layouts in three dimensions.

use clap::Args;
use openhighway_core::{
    ClipPlanes3d, CoreError, Projection3d, SaveLayout3dPngRequest, SaveLayout3dPngResponse,
    ViaPillar, ViaPillarRequest, ViaPillarResponse, Viewport3dRequest,
};
use openhighway_hw_probe::{DevicePreference, probe_hardware};
use openhighway_renderer::{save_layout_3d_png, select_render_backend};
use openhighway_viz_core::{FitView3d, LayoutDocument, LayoutStore, find_layer};
use std::path::PathBuf;
use std::process::ExitCode;

use crate::review::{notes, print};
use crate::{Error, WorkspaceArgs};

#[derive(Args)]
pub(crate) struct Layout3dArgs {
    /// Layout (.gds, .gds.gz, .oas, .oas.gz or .def), relative to the project directory
    layout: String,
    /// Picture to write. One that is there is replaced
    #[arg(long, value_name = "PNG")]
    out: PathBuf,
    #[command(flatten)]
    view: ViewArgs,
    /// Do not use a GPU
    #[arg(long)]
    force_cpu: bool,
    #[command(flatten)]
    workspace: WorkspaceArgs,
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct ViewArgs {
    /// Only show this region, in micrometers [default: all of the layout]
    #[arg(long, value_name = "X0,Y0,X1,Y1", value_parser = parse_numbers::<4>, allow_hyphen_values = true)]
    roi: Option<[f64; 4]>,
    /// In pixels
    #[arg(long, value_name = "PX", default_value_t = 1600)]
    width: u32,
    /// In pixels
    #[arg(long, value_name = "PX", default_value_t = 1000)]
    height: u32,
    /// Direction that the viewer is in, in degrees from the X axis
    #[arg(
        long,
        value_name = "DEG",
        default_value_t = 45.0,
        allow_hyphen_values = true
    )]
    yaw: f64,
    /// Height of the viewer, in degrees above the chip: 2 to 89
    #[arg(long, value_name = "DEG", default_value_t = 35.0)]
    pitch: f64,
    /// Distance of the viewer, in micrometers [default: to have everything in the picture]
    #[arg(long, value_name = "UM")]
    distance: Option<f64>,
    /// What is in the middle of the picture, in micrometers [default: the middle of the region]
    #[arg(long, value_name = "X,Y,Z", value_parser = parse_numbers::<3>, allow_hyphen_values = true)]
    target: Option<[f64; 3]>,
    /// Vertical field of view in degrees: 10 to 90
    #[arg(long, value_name = "DEG", default_value_t = 38.0)]
    fov: f64,
    /// Without perspective: what is far away is as large as what is close
    #[arg(long)]
    ortho: bool,
    /// Factor for all heights: 1 to 30
    #[arg(long, value_name = "FACTOR", default_value_t = 6.0)]
    z_scale: f64,
    /// How far to pull the layers apart: 0 to 3
    #[arg(long, value_name = "FACTOR", default_value_t = 0.0)]
    explode: f64,
    /// Only show these layers, by name or number, e.g. `met1,via,69/20`
    #[arg(long, value_name = "LAYERS", value_delimiter = ',')]
    layers: Vec<String>,
    /// Show the vias through everything else
    #[arg(long)]
    xray: bool,
    /// Without the silicon below the layers
    #[arg(long)]
    no_substrate: bool,
    /// Cut away what is outside of these shares of the width, e.g. `0.5,1`
    #[arg(long, value_name = "FROM,TO", value_parser = parse_numbers::<2>)]
    clip_x: Option<[f64; 2]>,
    /// Like `--clip-x`, for the depth
    #[arg(long, value_name = "FROM,TO", value_parser = parse_numbers::<2>)]
    clip_y: Option<[f64; 2]>,
    /// Like `--clip-x`, for the height
    #[arg(long, value_name = "FROM,TO", value_parser = parse_numbers::<2>)]
    clip_z: Option<[f64; 2]>,
    /// Show the markers of the file next to the layout (<layout>.markers.json)
    #[arg(long)]
    markers: bool,
}

#[derive(Args)]
pub(crate) struct ViaPillarArgs {
    /// Layout (.gds, .gds.gz, .oas or .oas.gz), relative to the project directory
    layout: String,
    /// Only analyze this region, in micrometers [default: all of the layout]
    #[arg(long, value_name = "X0,Y0,X1,Y1", value_parser = parse_numbers::<4>, allow_hyphen_values = true)]
    roi: Option<[f64; 4]>,
    /// Vias and contacts that have to be on top of each other, at least 2 [default: 2]
    #[arg(long, value_name = "N")]
    min_depth: Option<u32>,
    /// Pillars to list, at most 1000 [default: 200]
    #[arg(long, value_name = "N")]
    max: Option<usize>,
    #[command(flatten)]
    workspace: WorkspaceArgs,
    #[arg(long)]
    json: bool,
}

/// Numbers with commas between them.
fn parse_numbers<const N: usize>(text: &str) -> Result<[f64; N], String> {
    let numbers: Result<Vec<f64>, _> = text.split(',').map(|part| part.trim().parse()).collect();
    let numbers = numbers.ok().and_then(|numbers| numbers.try_into().ok());
    numbers.ok_or_else(|| format!("expected {N} numbers with commas between them"))
}

/// The numbers of layers that a user has named.
fn numbers_of(document: &LayoutDocument, names: &[String]) -> Result<Vec<(u16, u16)>, CoreError> {
    let stack = document.stack_info();
    let number = |name: &String| {
        let layer = find_layer(&stack, name).map(|i| &stack.layers[i]);
        layer
            .map(|layer| (layer.gds_layer, layer.gds_datatype))
            .ok_or_else(|| {
                let known: Vec<&str> = stack.layers.iter().map(|l| l.name.as_str()).collect();
                let known = known.join(", ");
                CoreError::Config(format!(
                    "there is no layer '{name}'. The layout has {known}"
                ))
            })
    };
    names.iter().map(number).collect()
}

fn request_of(args: &ViewArgs, document: &LayoutDocument) -> Result<Viewport3dRequest, CoreError> {
    let projection = match args.ortho {
        true => Projection3d::Orthographic,
        false => Projection3d::Perspective,
    };
    let view = FitView3d {
        yaw_deg: args.yaw,
        pitch_deg: args.pitch,
        fov_deg: args.fov,
        projection,
        size_px: [args.width, args.height],
        z_scale: args.z_scale,
        explode_factor: args.explode,
    };
    let mut camera = document.fit_camera_3d(args.roi, &view)?;
    camera.distance_um = args.distance.unwrap_or(camera.distance_um);
    camera.target_um = args.target.unwrap_or(camera.target_um);

    let [x, y, z] = [args.clip_x, args.clip_y, args.clip_z].map(|clip| clip.unwrap_or([0.0, 1.0]));
    Ok(Viewport3dRequest {
        document_id: document.id.clone(),
        width_px: args.width,
        height_px: args.height,
        roi_bounds_um: args.roi,
        camera,
        visible_layers: numbers_of(document, &args.layers)?,
        z_scale: args.z_scale,
        explode_factor: args.explode,
        show_substrate: !args.no_substrate,
        dim_non_vias: args.xray,
        clip: Some(ClipPlanes3d {
            x_min_frac: x[0],
            x_max_frac: x[1],
            y_min_frac: y[0],
            y_max_frac: y[1],
            z_min_frac: z[0],
            z_max_frac: z[1],
        }),
        overlay_boxes: vec![],
        show_document_overlays: args.markers,
        interactive: false,
        heatmap: None,
    })
}

pub(crate) fn draw(args: Layout3dArgs) -> Result<ExitCode, Error> {
    let text = |path: PathBuf| {
        let path = path.into_os_string().into_string();
        path.map_err(|_| "the path of the picture is not Unicode")
    };
    let path = text(std::path::absolute(&args.out)?)?;
    let out = text(args.out)?;
    let document = LayoutStore::new(args.workspace.root()?).open(&args.layout)?;
    let request = SaveLayout3dPngRequest {
        viewport: request_of(&args.view, &document)?,
        output_path: path,
    };
    let preference = match args.force_cpu {
        true => DevicePreference::ForceCpu,
        false => DevicePreference::Auto,
    };
    let renderer = select_render_backend(&probe_hardware(preference));
    let saved = SaveLayout3dPngResponse {
        // As it was given.
        output_path: out,
        ..save_layout_3d_png(renderer.as_ref(), &document, &request)?
    };
    print(&saved, args.json, |saved| {
        format!(
            "{}: {} x {} pixels, {} boxes, drawn by {}\n",
            saved.output_path,
            saved.width_px,
            saved.height_px,
            saved.rendered_primitives,
            saved.backend_name
        )
    })?;
    Ok(ExitCode::SUCCESS)
}

pub(crate) fn via_pillars(args: ViaPillarArgs) -> Result<ExitCode, Error> {
    let document = LayoutStore::new(args.workspace.root()?).open(&args.layout)?;
    let found = document.analyze_via_pillars(&ViaPillarRequest {
        document_id: args.layout,
        roi_bounds_um: args.roi,
        min_stack_depth: args.min_depth,
        max_pillars: args.max,
    })?;
    print(&found, args.json, describe_pillars)?;
    Ok(ExitCode::SUCCESS)
}

fn describe_pillars(found: &ViaPillarResponse) -> String {
    let mut text: String = found.pillars.iter().map(describe_pillar).collect();
    text += &format!(
        "{} via pillars among {} vias and contacts, {} with a single cut somewhere, up to {} levels\n",
        found.total_pillars_found,
        found.total_via_shapes_scanned,
        found.single_cut_pillar_count,
        found.max_stack_depth
    );
    text + &notes(&found.warnings)
}

fn describe_pillar(pillar: &ViaPillar) -> String {
    let [x, y] = pillar.center_um;
    let levels = pillar.via_layers.iter().zip(&pillar.cut_counts);
    let levels: Vec<String> = levels
        .map(|(name, cuts)| format!("{name} x{cuts}"))
        .collect();
    let mut text = format!("{:<7} ({x:.3}, {y:.3}) {}", pillar.id, levels.join(", "));
    if let (Some(bottom), Some(top)) = (&pillar.bottom_metal, &pillar.top_metal) {
        text += &format!(", from {bottom} to {top}");
    }
    if pillar.single_cut_risk {
        text += ", single cut";
    }
    text + "\n"
}
