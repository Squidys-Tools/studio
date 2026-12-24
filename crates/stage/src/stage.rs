//! The D3D11 film renderer: the physical stage into a half-float scene target, then
//! depth of field, bloom and the final grade as fullscreen passes.

use crate::geometry::{self, Vertex, WindowGeometry};
use crate::lens::{self, CameraPose};
use crate::math::{self, FAR_DISTANCE_PT, MAX_BLUR_FRACT, MM_PER_PT, SENSOR_WIDTH_MM, TAPS_FULL};
use crate::shaders;
use std::ffi::CString;
use std::fmt;
use std::mem::size_of;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCompile, D3DCOMPILE_OPTIMIZATION_LEVEL3};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob, ID3DInclude};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::core::{Interface, PCSTR};

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub taps: usize,
    pub msaa: u32,
    pub warp: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            taps: TAPS_FULL,
            msaa: 4,
            warp: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pass {
    Scene,
    Depth,
    Coc,
    Dof,
    Bloom,
    Final,
}

impl Pass {
    pub fn parse(name: &str) -> Option<Pass> {
        match name {
            "scene" => Some(Pass::Scene),
            "depth" => Some(Pass::Depth),
            "coc" => Some(Pass::Coc),
            "dof" => Some(Pass::Dof),
            "bloom" => Some(Pass::Bloom),
            "final" => Some(Pass::Final),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct StageState {
    pub camera: CameraPose,
    pub focus_distance: f64,
    pub blur: f64,
    pub light_centre: (f64, f64),
    pub light_sigma: f64,
    pub light_edge: f64,
    pub light_peak: f64,
    pub exposure: f64,
    pub bloom: f64,
    pub shoulder: f64,
    pub vignette: f64,
    pub grain: f64,
    pub fade: f64,
    pub subpixel: f64,
    pub glass_sheen: f64,
    pub lift: f64,
    pub frame: u64,
}

impl From<&film::Frame> for StageState {
    fn from(frame: &film::Frame) -> Self {
        let get = |path| frame.get(path);
        StageState {
            camera: CameraPose {
                focal_length: get("camera.focalLength"),
                distance: get("camera.distance"),
                elevation: get("camera.elevation"),
                azimuth: get("camera.azimuth"),
                roll: get("camera.roll"),
                target: (get("camera.target.x"), get("camera.target.y")),
            },
            focus_distance: get("dof.focusDistance"),
            blur: get("dof.blur"),
            light_centre: (get("light.centre.x"), get("light.centre.y")),
            light_sigma: get("light.sigma"),
            light_edge: get("light.edge"),
            light_peak: get("light.peak"),
            exposure: get("grade.exposure"),
            bloom: get("grade.bloom"),
            shoulder: get("grade.shoulder"),
            vignette: get("grade.vignette"),
            grain: get("grade.grain"),
            fade: get("grade.fade"),
            subpixel: get("window.subpixel"),
            glass_sheen: get("window.glassSheen"),
            lift: get("window.lift"),
            frame: frame.frame,
        }
    }
}

#[derive(Debug)]
pub struct StageError(String);

impl fmt::Display for StageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for StageError {}
impl From<windows::core::Error> for StageError {
    fn from(error: windows::core::Error) -> Self {
        StageError(error.to_string())
    }
}
fn err<T>(msg: impl Into<String>) -> Result<T, StageError> {
    Err(StageError(msg.into()))
}

#[derive(Clone)]
struct Target {
    texture: ID3D11Texture2D,
    srv: Option<ID3D11ShaderResourceView>,
    rtv: Option<ID3D11RenderTargetView>,
    width: u32,
    height: u32,
}

struct Targets {
    scene_msaa: Target,
    scene: Target,
    coc: Target,
    depth_viz: Target,
    coc_viz: Target,
    dof: Target,
    bloom_quarter: Target,
    bloom_eighth: Target,
    bloom_sixteenth: Target,
    bloom_eighth_up: Target,
    bloom_out: Target,
    final_u8: Target,
    depth_view: ID3D11DepthStencilView,
    readback: ID3D11Texture2D,
}

struct Mesh {
    vertices: ID3D11Buffer,
    indices: ID3D11Buffer,
    index_count: u32,
}

struct Texture {
    texture: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    width: u32,
    height: u32,
}

pub struct Stage {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    width: u32,
    height: u32,
    options: Options,
    msaa: u32,
    targets: Targets,
    surface: Mesh,
    window: Mesh,
    window_geometry: WindowGeometry,
    shaders: ShaderSet,
    input_layout: ID3D11InputLayout,
    scene_cb: ID3D11Buffer,
    object_cb: ID3D11Buffer,
    post_cb: ID3D11Buffer,
    taps_cb: ID3D11Buffer,
    depth_enabled: ID3D11DepthStencilState,
    depth_disabled: ID3D11DepthStencilState,
    rasterizer: ID3D11RasterizerState,
    linear_sampler: ID3D11SamplerState,
    aniso_sampler: ID3D11SamplerState,
    placeholder: Texture,
    twin: Option<Texture>,
    titles: Texture,
    adapter: String,
}

/// The graphics adapter `device` runs on, for the log: its name, PCI ids and memory.
fn describe_adapter(device: &ID3D11Device) -> windows::core::Result<String> {
    let desc = unsafe { device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()? };
    // The name ends at its first NUL; a driver need not clear the rest of the array.
    let name = desc.Description.split(|&c| c == 0).next().unwrap_or(&[]);
    Ok(format!(
        "{} (vendor {:04x}, device {:04x}, {} MiB dedicated)",
        String::from_utf16_lossy(name),
        desc.VendorId,
        desc.DeviceId,
        desc.DedicatedVideoMemory / (1024 * 1024),
    ))
}

fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()) }
}

fn compile_shader(source: &str, entry: &str, target: &str, label: &str) -> Result<ID3DBlob, StageError> {
    let entry = CString::new(entry).unwrap();
    let target = CString::new(target).unwrap();
    let name = CString::new(label).unwrap();
    let mut code = None;
    let mut errors = None;
    let result = unsafe {
        D3DCompile(
            source.as_ptr() as _,
            source.len(),
            PCSTR(name.as_ptr() as *const u8),
            None,
            Option::<&ID3DInclude>::None,
            PCSTR(entry.as_ptr() as *const u8),
            PCSTR(target.as_ptr() as *const u8),
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(error) = result {
        let detail = errors.as_ref().map(|blob| {
            String::from_utf8_lossy(blob_bytes(blob)).trim().to_string()
        });
        return err(match detail {
            Some(detail) if !detail.is_empty() => format!("{label}: {detail}"),
            _ => format!("{label}: shader compile failed: {error}"),
        });
    }
    code.ok_or_else(|| StageError(format!("{label}: shader compile returned no bytecode")))
}

fn align16(n: usize) -> usize {
    (n + 15) & !15
}

fn srgb_hex(hex: &str) -> [f32; 3] {
    let value = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap();
    let mut out = [0.0; 3];
    for (i, channel) in out.iter_mut().enumerate() {
        let byte = ((value >> (16 - i * 8)) & 0xff) as f32 / 255.0;
        *channel = if byte <= 0.04045 {
            byte / 12.92
        } else {
            ((byte + 0.055) / 1.055).powf(2.4)
        };
    }
    out
}

impl Stage {
    pub fn new(width: u32, height: u32, options: Options) -> Result<Stage, StageError> {
        if width == 0 || height == 0 {
            return err("stage size must be nonzero");
        }
        if options.taps == 0 || options.taps > TAPS_FULL {
            return err(format!("taps must be 1..{TAPS_FULL}"));
        }
        let driver = if options.warp {
            D3D_DRIVER_TYPE_WARP
        } else {
            D3D_DRIVER_TYPE_HARDWARE
        };
        let mut device = None;
        let mut context = None;
        unsafe {
            D3D11CreateDevice(
                Option::<&windows::Win32::Graphics::Dxgi::IDXGIAdapter>::None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        let device = device.ok_or_else(|| StageError("D3D11CreateDevice returned no device".into()))?;
        let context = context.ok_or_else(|| StageError("D3D11CreateDevice returned no context".into()))?;
        // A failed query only costs the log its name; it must not fail the stage.
        let adapter = describe_adapter(&device).unwrap_or_else(|e| format!("unknown adapter: {e}"));
        let driver_name = if options.warp { "WARP" } else { "hardware" };
        // stderr, because `studio serve --stdio` keeps stdout for the protocol.
        eprintln!("stage {width}x{height} on {driver_name} adapter: {adapter}");

        let mut msaa = options.msaa.max(1);
        while msaa > 1 {
            let levels = unsafe { device.CheckMultisampleQualityLevels(DXGI_FORMAT_R16G16B16A16_FLOAT, msaa) }.unwrap_or(0);
            if levels > 0 {
                break;
            }
            msaa /= 2;
        }

        let shaders = compile_shaders(&device, options.taps)?;
        let input_layout = create_input_layout(&device, &shaders.scene_vs_source)?;
        let surface_geometry = geometry::create_surface_geometry();
        let window_geometry = geometry::create_window_geometry();
        let surface = create_mesh(&device, &surface_geometry.0, &surface_geometry.1)?;
        let window = create_mesh(
            &device,
            &window_geometry.vertices,
            &window_geometry.indices,
        )?;
        let targets = create_targets(&device, width, height, msaa)?;
        let scene_cb = create_constant_buffer(&device, 44 * size_of::<f32>())?;
        let object_cb = create_constant_buffer(&device, 24 * size_of::<f32>())?;
        let post_cb = create_constant_buffer(&device, 16 * size_of::<f32>())?;
        let taps_cb = create_constant_buffer(&device, options.taps * 4 * size_of::<f32>())?;
        let depth_enabled = create_depth_state(&device, true)?;
        let depth_disabled = create_depth_state(&device, false)?;
        let rasterizer = create_rasterizer(&device)?;
        let linear_sampler = create_sampler(&device, false)?;
        let aniso_sampler = create_sampler(&device, true)?;
        let placeholder = create_placeholder(&device)?;
        let titles = create_titles_texture(&device, width, height)?;
        let zeros = vec![0u8; width as usize * height as usize * 4];
        unsafe {
            context.UpdateSubresource(&titles.texture, 0, None, zeros.as_ptr() as _, width * 4, width * height * 4);
        }

        let mut stage = Stage {
            device,
            context,
            width,
            height,
            options,
            msaa,
            targets,
            surface,
            window,
            window_geometry,
            shaders,
            input_layout,
            scene_cb,
            object_cb,
            post_cb,
            taps_cb,
            depth_enabled,
            depth_disabled,
            rasterizer,
            linear_sampler,
            aniso_sampler,
            placeholder,
            twin: None,
            titles,
            adapter,
        };
        stage.upload_taps()?;
        Ok(stage)
    }

    /// The graphics adapter this stage renders on, as it was logged.
    pub fn adapter(&self) -> &str {
        &self.adapter
    }

    pub fn set_twin(&mut self, rgba: &[u8], width: u32, height: u32) -> Result<(), StageError> {
        if width != 2880 || height != 1800 {
            return err(format!("the twin texture must be 2880×1800 (1440×900 at scale 2), got {width}×{height}"));
        }
        if rgba.len() != width as usize * height as usize * 4 {
            return err("twin rgba length does not match its size");
        }
        if self.twin.as_ref().is_none_or(|t| t.width != width || t.height != height) {
            self.twin = Some(create_twin_texture(&self.device, width, height)?);
        }
        let twin = self.twin.as_ref().unwrap();
        unsafe {
            self.context.UpdateSubresource(
                &twin.texture,
                0,
                None,
                rgba.as_ptr() as _,
                width * 4,
                width * height * 4,
            );
            self.context.GenerateMips(&twin.srv);
        }
        Ok(())
    }

    pub fn clear_twin(&mut self) {
        self.twin = None;
    }

    /// Upload premultiplied, sRGB-encoded RGBA titles at the output size. `None` clears them.
    pub fn set_titles(&mut self, rgba: Option<&[u8]>) -> Result<(), StageError> {
        let len = self.width as usize * self.height as usize * 4;
        let zeros;
        let data = match rgba {
            Some(data) => {
                if data.len() != len {
                    return err(format!("titles must be {}×{} RGBA, {} bytes", self.width, self.height, len));
                }
                data
            }
            None => {
                zeros = vec![0u8; len];
                &zeros
            }
        };
        unsafe {
            self.context.UpdateSubresource(
                &self.titles.texture,
                0,
                None,
                data.as_ptr() as _,
                self.width * 4,
                self.width * self.height * 4,
            );
        }
        Ok(())
    }

    pub fn render(&mut self, state: &StageState) -> Result<Vec<u8>, StageError> {
        self.render_pass(state, Pass::Final)
    }

    pub fn render_pass(&mut self, state: &StageState, pass: Pass) -> Result<Vec<u8>, StageError> {
        self.render_pipeline(state, pass != Pass::Final)?;
        if pass != Pass::Final {
            let input = match pass {
                Pass::Scene => self.targets.scene.srv.clone().unwrap(),
                Pass::Depth => self.targets.depth_viz.srv.clone().unwrap(),
                Pass::Coc => self.targets.coc_viz.srv.clone().unwrap(),
                Pass::Dof => self.targets.dof.srv.clone().unwrap(),
                Pass::Bloom => self.targets.bloom_out.srv.clone().unwrap(),
                Pass::Final => unreachable!(),
            };
            self.run_post(
                self.shaders.copy_ps.clone(),
                self.targets.final_u8.clone(),
                &[Some(input)],
                self.post_cb.clone(),
                [0.0; 16],
            )?;
        }
        self.readback_u8()
    }

    pub fn window_geometry(&self) -> &WindowGeometry {
        &self.window_geometry
    }

    fn upload_taps(&mut self) -> Result<(), StageError> {
        let mut data = vec![0.0f32; self.options.taps * 4];
        for i in 0..self.options.taps {
            let (x, y) = math::golden_tap(i, self.options.taps);
            data[i * 4] = x as f32;
            // D3D uv v grows downward; the GL tap spiral's y grows upward.
            data[i * 4 + 1] = -(y as f32);
            data[i * 4 + 2] = (x * x + y * y).sqrt() as f32;
        }
        unsafe {
            self.context.UpdateSubresource(&self.taps_cb, 0, None, data.as_ptr() as _, 0, 0);
        }
        Ok(())
    }

    fn write_scene_constants(&self, state: &StageState) {
        let aspect = self.width as f64 / self.height as f64;
        let (view, projection) = lens::shader_matrices(&state.camera, aspect, state.lift);
        let lens_position = lens::pose_position(&state.camera);
        let mut values = [0.0f32; 44];
        values[..16].copy_from_slice(&view);
        values[16..32].copy_from_slice(&projection);
        values[32] = (state.light_centre.0 - 720.0) as f32;
        values[33] = (state.light_centre.1 - 450.0) as f32;
        values[34] = state.light_sigma as f32;
        values[36] = state.light_edge as f32;
        values[37] = state.light_peak as f32;
        values[40] = lens_position[0] as f32;
        values[41] = lens_position[1] as f32;
        values[42] = lens_position[2] as f32;
        unsafe {
            self.context.UpdateSubresource(&self.scene_cb, 0, None, values.as_ptr() as _, 0, 0);
        }
    }

    fn write_object_constants(&self, lift: Option<f64>, color: [f32; 3], params: [f32; 4]) {
        let mut values = [0.0f32; 24];
        // Row-vector translation matrix. The window vertices already extrude downward from y=0.
        values[0] = 1.0;
        values[5] = 1.0;
        values[10] = 1.0;
        values[15] = 1.0;
        if let Some(lift) = lift {
            values[13] = lift as f32;
        }
        values[16] = color[0];
        values[17] = color[1];
        values[18] = color[2];
        values[19] = 1.0;
        values[20..24].copy_from_slice(&params);
        unsafe {
            self.context.UpdateSubresource(&self.object_cb, 0, None, values.as_ptr() as _, 0, 0);
        }
    }

    fn render_pipeline(&self, state: &StageState, visualizations: bool) -> Result<(), StageError> {
        self.write_scene_constants(state);
        unsafe {
            let scene_buffers = [Some(self.scene_cb.clone()), Some(self.object_cb.clone())];
            self.context.VSSetConstantBuffers(0, Some(&scene_buffers));
            self.context.PSSetConstantBuffers(0, Some(&scene_buffers));
            self.context.RSSetState(&self.rasterizer);
            self.context.OMSetBlendState(Option::<&ID3D11BlendState>::None, None, 0xffffffff);
            self.set_viewport(self.width, self.height);

            // Scene: surface, window rim and window cap into the MSAA half-float target.
            let rtvs = [self.targets.scene_msaa.rtv.clone()];
            self.context.OMSetRenderTargets(Some(&rtvs), Some(&self.targets.depth_view));
            self.context.ClearRenderTargetView(rtvs[0].as_ref().unwrap(), &[0.0, 0.0, 0.0, FAR_DISTANCE_PT]);
            self.context.ClearDepthStencilView(Some(&self.targets.depth_view), D3D11_CLEAR_DEPTH.0 | D3D11_CLEAR_STENCIL.0, 1.0, 0);
            self.context.OMSetDepthStencilState(&self.depth_enabled, 0);
            self.context.IASetInputLayout(&self.input_layout);
            self.context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.context.VSSetShader(&self.shaders.scene_vs, None);

            self.write_object_constants(None, srgb_hex("0f0e0d"), [state.lift as f32, 0.0, 0.0, 0.0]);
            self.draw_mesh(&self.surface, &self.shaders.surface_ps, None);

            self.write_object_constants(Some(state.lift), srgb_hex("1a1816"), [0.0; 4]);
            self.draw_mesh_group(&self.window, &self.shaders.edge_ps, 1);

            self.write_object_constants(
                Some(state.lift),
                [1.0, 1.0, 1.0],
                [state.subpixel as f32, state.glass_sheen as f32, 0.0, 0.0],
            );
            let frame_srv = self.twin.as_ref().map_or(self.placeholder.srv.clone(), |t| t.srv.clone());
            let views = [Some(frame_srv)];
            self.context.PSSetShaderResources(0, Some(&views));
            let samplers = [Some(self.aniso_sampler.clone())];
            self.context.PSSetSamplers(0, Some(&samplers));
            self.draw_mesh_group(&self.window, &self.shaders.window_ps, 0);

            if self.msaa > 1 {
                self.context.ResolveSubresource(
                    &self.targets.scene.texture,
                    0,
                    &self.targets.scene_msaa.texture,
                    0,
                    DXGI_FORMAT_R16G16B16A16_FLOAT,
                );
            } else {
                self.context.CopyResource(&self.targets.scene.texture, &self.targets.scene_msaa.texture);
            }
        }

        let focus = state.focus_distance as f32;
        let focal_mm = state.camera.focal_length as f32;
        let focal_pt = (state.camera.focal_length / MM_PER_PT) as f32;
        let aperture = state.blur as f32;
        let px_per_mm = (self.width as f64 / SENSOR_WIDTH_MM) as f32;
        let max_coc = (MAX_BLUR_FRACT * self.height as f64) as f32;
        let mut coc = [0.0f32; 16];
        coc[0] = focus;
        coc[1] = focal_pt;
        coc[2] = focal_mm;
        coc[3] = aperture;
        coc[4] = px_per_mm;
        coc[5] = max_coc;

        self.run_post(
            self.shaders.coc_ps.clone(),
            self.targets.coc.clone(),
            &[self.targets.scene.srv.clone()],
            self.post_cb.clone(),
            coc,
        )?;
        let mut depth = [0.0f32; 16];
        depth[0] = focus;
        if visualizations {
            self.run_post(
                self.shaders.depth_viz_ps.clone(),
                self.targets.depth_viz.clone(),
                &[self.targets.scene.srv.clone()],
                self.post_cb.clone(),
                depth,
            )?;
            self.run_post(
                self.shaders.coc_viz_ps.clone(),
                self.targets.coc_viz.clone(),
                &[self.targets.coc.srv.clone()],
                self.post_cb.clone(),
                [0.0; 16],
            )?;
        }

        let mut dof = coc;
        dof[6] = 1.0 / self.width as f32;
        dof[7] = 1.0 / self.height as f32;
        self.run_post_taps(
            self.targets.dof.clone(),
            self.targets.scene.srv.clone().unwrap(),
            dof,
        )?;

        let mut bloom = [0.0f32; 16];
        bloom[0] = 1.0 / self.width as f32;
        bloom[1] = 1.0 / self.height as f32;
        bloom[2] = 1.0;
        bloom[3] = 0.5;
        self.run_post(
            self.shaders.bloom_prefilter_ps.clone(),
            self.targets.bloom_quarter.clone(),
            &[self.targets.dof.srv.clone()],
            self.post_cb.clone(),
            bloom,
        )?;

        let mut down = [0.0f32; 16];
        down[0] = 1.0 / self.targets.bloom_quarter.width as f32;
        down[1] = 1.0 / self.targets.bloom_quarter.height as f32;
        self.run_post(
            self.shaders.bloom_down_ps.clone(),
            self.targets.bloom_eighth.clone(),
            &[self.targets.bloom_quarter.srv.clone()],
            self.post_cb.clone(),
            down,
        )?;
        down[0] = 1.0 / self.targets.bloom_eighth.width as f32;
        down[1] = 1.0 / self.targets.bloom_eighth.height as f32;
        self.run_post(
            self.shaders.bloom_down_ps.clone(),
            self.targets.bloom_sixteenth.clone(),
            &[self.targets.bloom_eighth.srv.clone()],
            self.post_cb.clone(),
            down,
        )?;
        down[0] = 1.0 / self.targets.bloom_sixteenth.width as f32;
        down[1] = 1.0 / self.targets.bloom_sixteenth.height as f32;
        self.run_post2(
            self.shaders.bloom_up_ps.clone(),
            self.targets.bloom_eighth_up.clone(),
            self.targets.bloom_sixteenth.srv.clone().unwrap(),
            self.targets.bloom_eighth.srv.clone().unwrap(),
            down,
        )?;
        down[0] = 1.0 / self.targets.bloom_eighth.width as f32;
        down[1] = 1.0 / self.targets.bloom_eighth.height as f32;
        self.run_post2(
            self.shaders.bloom_up_ps.clone(),
            self.targets.bloom_out.clone(),
            self.targets.bloom_eighth_up.srv.clone().unwrap(),
            self.targets.bloom_quarter.srv.clone().unwrap(),
            down,
        )?;

        let mut final_values = [0.0f32; 16];
        final_values[0] = self.width as f32;
        final_values[1] = self.height as f32;
        final_values[2] = state.exposure as f32;
        final_values[3] = state.bloom as f32;
        final_values[4] = state.shoulder as f32;
        final_values[5] = state.vignette as f32;
        final_values[6] = state.grain as f32;
        final_values[7] = state.fade as f32;
        final_values[8] = state.frame as f32;
        self.run_post3(
            self.shaders.final_ps.clone(),
            self.targets.final_u8.clone(),
            self.targets.dof.srv.clone().unwrap(),
            self.targets.bloom_out.srv.clone().unwrap(),
            self.titles.srv.clone(),
            final_values,
        )?;
        Ok(())
    }

    unsafe fn set_viewport(&self, width: u32, height: u32) {
        let viewport = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: width as f32,
            Height: height as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        unsafe { self.context.RSSetViewports(Some(&[viewport])) };
    }

    unsafe fn bind_mesh(&self, mesh: &Mesh) {
        let stride = size_of::<Vertex>() as u32;
        let offset = 0u32;
        let buffers = [Some(mesh.vertices.clone())];
        unsafe {
            self.context.IASetVertexBuffers(0, 1, Some(buffers.as_ptr()), Some(&stride), Some(&offset));
            self.context.IASetIndexBuffer(&mesh.indices, DXGI_FORMAT_R32_UINT, 0);
        }
    }

    unsafe fn draw_mesh(&self, mesh: &Mesh, pixel_shader: &ID3D11PixelShader, _group: Option<usize>) {
        unsafe {
            self.bind_mesh(mesh);
            self.context.PSSetShader(pixel_shader, None);
            self.context.DrawIndexed(mesh.index_count, 0, 0);
        }
    }

    unsafe fn draw_mesh_group(&self, mesh: &Mesh, pixel_shader: &ID3D11PixelShader, group: usize) {
        let group = self.window_geometry().groups[group];
        unsafe {
            self.bind_mesh(mesh);
            self.context.PSSetShader(pixel_shader, None);
            self.context.DrawIndexed(group.count, group.start, 0);
        }
    }

    fn run_post_taps(&self, target: Target, input: ID3D11ShaderResourceView, values: [f32; 16]) -> Result<(), StageError> {
        unsafe {
            self.context.UpdateSubresource(&self.post_cb, 0, None, values.as_ptr() as _, 0, 0);
            let pixel = self.shaders.dof_ps.clone();
            self.begin_post(&target, &pixel)?;
            let views = [Some(input)];
            self.context.PSSetShaderResources(0, Some(&views));
            let constants = [Some(self.post_cb.clone()), Some(self.taps_cb.clone())];
            self.context.PSSetConstantBuffers(0, Some(&constants));
            self.context.Draw(3, 0);
        }
        Ok(())
    }

    fn run_post(&self, pixel: ID3D11PixelShader, target: Target, inputs: &[Option<ID3D11ShaderResourceView>], cb: ID3D11Buffer, values: [f32; 16]) -> Result<(), StageError> {
        unsafe {
            self.context.UpdateSubresource(&cb, 0, None, values.as_ptr() as _, 0, 0);
            self.begin_post(&target, &pixel)?;
            self.context.PSSetShaderResources(0, Some(inputs));
            let constants = [Some(cb)];
            self.context.PSSetConstantBuffers(0, Some(&constants));
            self.context.Draw(3, 0);
        }
        Ok(())
    }

    fn run_post2(&self, pixel: ID3D11PixelShader, target: Target, a: ID3D11ShaderResourceView, b: ID3D11ShaderResourceView, values: [f32; 16]) -> Result<(), StageError> {
        self.run_post(pixel, target, &[Some(a), Some(b)], self.post_cb.clone(), values)
    }

    fn run_post3(&self, pixel: ID3D11PixelShader, target: Target, a: ID3D11ShaderResourceView, b: ID3D11ShaderResourceView, c: ID3D11ShaderResourceView, values: [f32; 16]) -> Result<(), StageError> {
        self.run_post(pixel, target, &[Some(a), Some(b), Some(c)], self.post_cb.clone(), values)
    }

    unsafe fn begin_post(&self, target: &Target, pixel: &ID3D11PixelShader) -> Result<(), StageError> {
        let rtvs = [target.rtv.clone()];
        let samplers = [Some(self.linear_sampler.clone())];
        unsafe {
            self.set_viewport(target.width, target.height);
            self.context.OMSetRenderTargets(Some(&rtvs), Option::<&ID3D11DepthStencilView>::None);
            self.context.OMSetDepthStencilState(&self.depth_disabled, 0);
            self.context.IASetInputLayout(Option::<&ID3D11InputLayout>::None);
            self.context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.context.VSSetShader(&self.shaders.pass_vs, None);
            self.context.PSSetShader(pixel, None);
            self.context.PSSetSamplers(0, Some(&samplers));
        }
        Ok(())
    }

    fn readback_u8(&self) -> Result<Vec<u8>, StageError> {
        unsafe {
            self.context.CopyResource(&self.targets.readback, &self.targets.final_u8.texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(
                &self.targets.readback,
                0,
                D3D11_MAP_READ,
                0,
                Some(&mut mapped),
            )?;
            let width_bytes = self.width as usize * 4;
            let mut out = vec![0u8; width_bytes * self.height as usize];
            let src = mapped.pData as *const u8;
            for y in 0..self.height as usize {
                let src_row = src.add(y * mapped.RowPitch as usize);
                let dst_row = out.as_mut_ptr().add(y * width_bytes);
                std::ptr::copy_nonoverlapping(src_row, dst_row, width_bytes);
            }
            self.context.Unmap(&self.targets.readback, 0);
            Ok(out)
        }
    }
}

struct ShaderSet {
    scene_vs: ID3D11VertexShader,
    scene_vs_source: ID3DBlob,
    surface_ps: ID3D11PixelShader,
    edge_ps: ID3D11PixelShader,
    window_ps: ID3D11PixelShader,
    pass_vs: ID3D11VertexShader,
    coc_ps: ID3D11PixelShader,
    depth_viz_ps: ID3D11PixelShader,
    coc_viz_ps: ID3D11PixelShader,
    dof_ps: ID3D11PixelShader,
    bloom_prefilter_ps: ID3D11PixelShader,
    bloom_down_ps: ID3D11PixelShader,
    bloom_up_ps: ID3D11PixelShader,
    final_ps: ID3D11PixelShader,
    copy_ps: ID3D11PixelShader,
}

fn compile_shaders(device: &ID3D11Device, taps: usize) -> Result<ShaderSet, StageError> {
    let scene_vs_blob = compile_shader(shaders::SCENE_VERTEX, "main", "vs_4_0", "scene vertex")?;
    let pass_vs_blob = compile_shader(shaders::PASS_VERTEX, "main", "vs_4_0", "pass vertex")?;
    let make_vs = |blob: &ID3DBlob| -> Result<ID3D11VertexShader, StageError> {
        let mut shader = None;
        unsafe { device.CreateVertexShader(blob_bytes(blob), Option::<&ID3D11ClassLinkage>::None, Some(&mut shader))? };
        shader.ok_or_else(|| StageError("no vertex shader".into()))
    };
    let make_ps = |source: &str, label: &str| -> Result<ID3D11PixelShader, StageError> {
        let blob = compile_shader(source, "main", "ps_4_0", label)?;
        let mut shader = None;
        unsafe { device.CreatePixelShader(blob_bytes(&blob), Option::<&ID3D11ClassLinkage>::None, Some(&mut shader))? };
        shader.ok_or_else(|| StageError("no pixel shader".into()))
    };
    let scene_prefix = format!("{}{}", shaders::SCENE_UNIFORMS, shaders::LIGHT_POOL);
    let post_prefix = shaders::POST_VERTEX_INPUT;
    let dof_source = format!(
        "#define TAPS {}\n{}{}{}",
        taps,
        post_prefix,
        shaders::DOF_UNIFORMS,
        shaders::DOF_PIXEL
    );
    Ok(ShaderSet {
        scene_vs: make_vs(&scene_vs_blob)?,
        scene_vs_source: scene_vs_blob,
        surface_ps: make_ps(&format!("{}{}", scene_prefix, shaders::SURFACE_PIXEL), "surface")?,
        edge_ps: make_ps(&format!("{}{}", scene_prefix, shaders::EDGE_PIXEL), "edge")?,
        window_ps: make_ps(&format!("{}{}", scene_prefix, shaders::WINDOW_PIXEL), "window")?,
        pass_vs: make_vs(&pass_vs_blob)?,
        coc_ps: make_ps(&format!("{}{}{}", post_prefix, shaders::COC_UNIFORMS, shaders::COC_PIXEL), "coc")?,
        depth_viz_ps: make_ps(&format!("{}{}", post_prefix, shaders::DEPTH_VIZ_PIXEL), "depth viz")?,
        coc_viz_ps: make_ps(&format!("{}{}", post_prefix, shaders::COC_VIZ_PIXEL), "coc viz")?,
        dof_ps: make_ps(&dof_source, "depth of field")?,
        bloom_prefilter_ps: make_ps(&format!("{}{}", post_prefix, shaders::BLOOM_PREFILTER_PIXEL), "bloom prefilter")?,
        bloom_down_ps: make_ps(&format!("{}{}{}", post_prefix, shaders::BLUR9, shaders::BLOOM_DOWN_PIXEL), "bloom down")?,
        bloom_up_ps: make_ps(&format!("{}{}{}", post_prefix, shaders::BLUR9, shaders::BLOOM_UP_PIXEL), "bloom up")?,
        final_ps: make_ps(&format!("{}{}", post_prefix, shaders::FINAL_PIXEL), "final")?,
        copy_ps: make_ps(&format!("{}{}", post_prefix, shaders::COPY_PIXEL), "copy")?,
    })
}

fn create_input_layout(device: &ID3D11Device, shader: &ID3DBlob) -> Result<ID3D11InputLayout, StageError> {
    static POSITION: &[u8] = b"POSITION\0";
    static NORMAL: &[u8] = b"NORMAL\0";
    static TEXCOORD: &[u8] = b"TEXCOORD\0";
    let elements = [
        D3D11_INPUT_ELEMENT_DESC {
            SemanticName: PCSTR(POSITION.as_ptr()),
            SemanticIndex: 0,
            Format: DXGI_FORMAT_R32G32B32_FLOAT,
            InputSlot: 0,
            AlignedByteOffset: 0,
            InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        },
        D3D11_INPUT_ELEMENT_DESC {
            SemanticName: PCSTR(NORMAL.as_ptr()),
            SemanticIndex: 0,
            Format: DXGI_FORMAT_R32G32B32_FLOAT,
            InputSlot: 0,
            AlignedByteOffset: 12,
            InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        },
        D3D11_INPUT_ELEMENT_DESC {
            SemanticName: PCSTR(TEXCOORD.as_ptr()),
            SemanticIndex: 0,
            Format: DXGI_FORMAT_R32G32_FLOAT,
            InputSlot: 0,
            AlignedByteOffset: 24,
            InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        },
    ];
    let mut layout = None;
    unsafe { device.CreateInputLayout(&elements, blob_bytes(shader), Some(&mut layout))? };
    layout.ok_or_else(|| StageError("no input layout".into()))
}

fn create_buffer(device: &ID3D11Device, bytes: usize, bind: D3D11_BIND_FLAG, data: Option<(*const core::ffi::c_void, usize)>) -> Result<ID3D11Buffer, StageError> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: bytes as u32,
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
        StructureByteStride: 0,
    };
    let initial = data.map(|(ptr, _)| D3D11_SUBRESOURCE_DATA {
        pSysMem: ptr,
        SysMemPitch: 0,
        SysMemSlicePitch: 0,
    });
    let mut buffer = None;
    unsafe { device.CreateBuffer(&desc, initial.as_ref().map(|x| x as *const _), Some(&mut buffer))? };
    buffer.ok_or_else(|| StageError("buffer creation returned no buffer".into()))
}

fn create_constant_buffer(device: &ID3D11Device, bytes: usize) -> Result<ID3D11Buffer, StageError> {
    create_buffer(device, align16(bytes), D3D11_BIND_CONSTANT_BUFFER, None)
}

fn create_mesh(device: &ID3D11Device, vertices: &[Vertex], indices: &[u32]) -> Result<Mesh, StageError> {
    let vertices_buffer = create_buffer(
        device,
        std::mem::size_of_val(vertices),
        D3D11_BIND_VERTEX_BUFFER,
        Some((vertices.as_ptr() as _, vertices.len())),
    )?;
    let indices_buffer = create_buffer(
        device,
        std::mem::size_of_val(indices),
        D3D11_BIND_INDEX_BUFFER,
        Some((indices.as_ptr() as _, indices.len())),
    )?;
    Ok(Mesh {
        vertices: vertices_buffer,
        indices: indices_buffer,
        index_count: indices.len() as u32,
    })
}

fn create_render_target(device: &ID3D11Device, width: u32, height: u32, format: DXGI_FORMAT, samples: u32, rtv: bool, srv: bool) -> Result<Target, StageError> {
    let mut bind = 0;
    if rtv { bind |= D3D11_BIND_RENDER_TARGET.0 as u32; }
    if srv { bind |= D3D11_BIND_SHADER_RESOURCE.0 as u32; }
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: samples, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    let texture = texture.ok_or_else(|| StageError("texture creation returned no texture".into()))?;
    let rtv_view = if rtv {
        let mut view = None;
        unsafe { device.CreateRenderTargetView(&texture, None, Some(&mut view))? };
        Some(view.ok_or_else(|| StageError("no render target view".into()))?)
    } else { None };
    let srv_view = if srv {
        let mut view = None;
        unsafe { device.CreateShaderResourceView(&texture, None, Some(&mut view))? };
        Some(view.ok_or_else(|| StageError("no shader resource view".into()))?)
    } else { None };
    Ok(Target { texture, srv: srv_view, rtv: rtv_view, width, height })
}

fn create_targets(device: &ID3D11Device, width: u32, height: u32, msaa: u32) -> Result<Targets, StageError> {
    let half = DXGI_FORMAT_R16G16B16A16_FLOAT;
    let u8 = DXGI_FORMAT_R8G8B8A8_UNORM;
    let q = (width.div_ceil(4).max(1), height.div_ceil(4).max(1));
    let e = (width.div_ceil(8).max(1), height.div_ceil(8).max(1));
    let s = (width.div_ceil(16).max(1), height.div_ceil(16).max(1));
    let scene_msaa = create_render_target(device, width, height, half, msaa, true, msaa == 1)?;
    let scene = if msaa == 1 {
        // The single-sample scene target is both rendered and resolved by copying; keep a
        // separate shader-readable texture so the rest of the pipeline has one shape.
        create_render_target(device, width, height, half, 1, false, true)?
    } else {
        create_render_target(device, width, height, half, 1, false, true)?
    };
    let readback_desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: u8,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let depth_desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_D24_UNORM_S8_UINT,
        SampleDesc: DXGI_SAMPLE_DESC { Count: msaa, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_DEPTH_STENCIL.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut depth_texture = None;
    unsafe { device.CreateTexture2D(&depth_desc, None, Some(&mut depth_texture))? };
    let depth_texture = depth_texture.ok_or_else(|| StageError("no depth texture".into()))?;
    let mut depth_view = None;
    unsafe { device.CreateDepthStencilView(&depth_texture, None, Some(&mut depth_view))? };
    let mut readback = None;
    unsafe { device.CreateTexture2D(&readback_desc, None, Some(&mut readback))? };
    Ok(Targets {
        scene_msaa,
        scene,
        coc: create_render_target(device, width, height, half, 1, true, true)?,
        depth_viz: create_render_target(device, width, height, half, 1, true, true)?,
        coc_viz: create_render_target(device, width, height, half, 1, true, true)?,
        dof: create_render_target(device, width, height, half, 1, true, true)?,
        bloom_quarter: create_render_target(device, q.0, q.1, half, 1, true, true)?,
        bloom_eighth: create_render_target(device, e.0, e.1, half, 1, true, true)?,
        bloom_sixteenth: create_render_target(device, s.0, s.1, half, 1, true, true)?,
        bloom_eighth_up: create_render_target(device, e.0, e.1, half, 1, true, true)?,
        bloom_out: create_render_target(device, q.0, q.1, half, 1, true, true)?,
        final_u8: create_render_target(device, width, height, u8, 1, true, true)?,
        depth_view: depth_view.ok_or_else(|| StageError("no depth view".into()))?,
        readback: readback.ok_or_else(|| StageError("no readback texture".into()))?,
    })
}

fn create_depth_state(device: &ID3D11Device, enable: bool) -> Result<ID3D11DepthStencilState, StageError> {
    let desc = D3D11_DEPTH_STENCIL_DESC {
        DepthEnable: enable.into(),
        DepthWriteMask: if enable { D3D11_DEPTH_WRITE_MASK_ALL } else { D3D11_DEPTH_WRITE_MASK_ZERO },
        DepthFunc: D3D11_COMPARISON_LESS,
        StencilEnable: false.into(),
        StencilReadMask: 0,
        StencilWriteMask: 0,
        FrontFace: D3D11_DEPTH_STENCILOP_DESC::default(),
        BackFace: D3D11_DEPTH_STENCILOP_DESC::default(),
    };
    let mut state = None;
    unsafe { device.CreateDepthStencilState(&desc, Some(&mut state))? };
    state.ok_or_else(|| StageError("no depth state".into()))
}

fn create_rasterizer(device: &ID3D11Device) -> Result<ID3D11RasterizerState, StageError> {
    let desc = D3D11_RASTERIZER_DESC {
        FillMode: D3D11_FILL_SOLID,
        CullMode: D3D11_CULL_NONE,
        FrontCounterClockwise: false.into(),
        DepthBias: 0,
        DepthBiasClamp: 0.0,
        SlopeScaledDepthBias: 0.0,
        DepthClipEnable: true.into(),
        ScissorEnable: false.into(),
        MultisampleEnable: true.into(),
        AntialiasedLineEnable: false.into(),
    };
    let mut state = None;
    unsafe { device.CreateRasterizerState(&desc, Some(&mut state))? };
    state.ok_or_else(|| StageError("no rasterizer state".into()))
}

fn create_sampler(device: &ID3D11Device, anisotropic: bool) -> Result<ID3D11SamplerState, StageError> {
    let desc = D3D11_SAMPLER_DESC {
        Filter: if anisotropic { D3D11_FILTER_ANISOTROPIC } else { D3D11_FILTER_MIN_MAG_MIP_LINEAR },
        AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
        MipLODBias: 0.0,
        MaxAnisotropy: if anisotropic { 8 } else { 1 },
        ComparisonFunc: D3D11_COMPARISON_NEVER,
        BorderColor: [0.0; 4],
        MinLOD: 0.0,
        MaxLOD: f32::MAX,
    };
    let mut sampler = None;
    unsafe { device.CreateSamplerState(&desc, Some(&mut sampler))? };
    sampler.ok_or_else(|| StageError("no sampler".into()))
}

fn create_placeholder(device: &ID3D11Device) -> Result<Texture, StageError> {
    let pixel = [12u8, 11, 10, 255];
    let desc = D3D11_TEXTURE2D_DESC {
        Width: 1,
        Height: 1,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let initial = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixel.as_ptr() as _,
        SysMemPitch: 4,
        SysMemSlicePitch: 4,
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, Some(&initial), Some(&mut texture))? };
    let texture = texture.ok_or_else(|| StageError("no placeholder texture".into()))?;
    let mut srv = None;
    unsafe { device.CreateShaderResourceView(&texture, None, Some(&mut srv))? };
    Ok(Texture { texture, srv: srv.ok_or_else(|| StageError("no placeholder srv".into()))?, width: 1, height: 1 })
}

fn create_twin_texture(device: &ID3D11Device, width: u32, height: u32) -> Result<Texture, StageError> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 0,
        ArraySize: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32,
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    let texture = texture.ok_or_else(|| StageError("no twin texture".into()))?;
    let mut srv = None;
    unsafe { device.CreateShaderResourceView(&texture, None, Some(&mut srv))? };
    Ok(Texture { texture, srv: srv.ok_or_else(|| StageError("no twin srv".into()))?, width, height })
}

fn create_titles_texture(device: &ID3D11Device, width: u32, height: u32) -> Result<Texture, StageError> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    let texture = texture.ok_or_else(|| StageError("no titles texture".into()))?;
    let mut srv = None;
    unsafe { device.CreateShaderResourceView(&texture, None, Some(&mut srv))? };
    Ok(Texture { texture, srv: srv.ok_or_else(|| StageError("no titles srv".into()))?, width, height })
}
