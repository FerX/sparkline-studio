//! Isolated Glow surface pass. Source geometry never enters this GPU resource owner.
use eframe::{egui, glow};
use glow::HasContext;
use std::sync::{Arc, Mutex};

pub(super) type Shared = Arc<Mutex<SurfaceRenderer>>;
const KEY: &str = "box-surface-renderer";

pub(super) struct Batch {
    /// Interleaved clip XYZ and unpremultiplied display RGB, six f32 per vertex.
    pub vertices: Vec<f32>,
    pub surface_vertices: i32,
}

pub(super) fn install(ctx: &egui::Context) -> Shared {
    let shared = Arc::new(Mutex::new(SurfaceRenderer::default()));
    ctx.data_mut(|data| data.insert_temp(egui::Id::new(KEY), Arc::clone(&shared)));
    shared
}

pub(super) fn shared(ctx: &egui::Context) -> Option<Shared> {
    ctx.data(|data| data.get_temp(egui::Id::new(KEY)))
}

#[derive(Default)]
pub(super) struct SurfaceRenderer {
    program: Option<glow::Program>,
    vao: Option<glow::VertexArray>,
    vbo: Option<glow::Buffer>,
    framebuffer: Option<glow::Framebuffer>,
    color: Option<glow::Renderbuffer>,
    depth: Option<glow::Renderbuffer>,
    size: [i32; 2],
    samples: i32,
    uploaded: Option<Arc<Batch>>,
    error: Option<String>,
}

impl SurfaceRenderer {
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Called only while eframe owns a current GL context, including on_exit.
    pub fn destroy(&mut self, gl: &glow::Context) {
        // SAFETY: all names belong to the current application context and are deleted once.
        unsafe {
            if let Some(value) = self.program.take() {
                gl.delete_program(value);
            }
            if let Some(value) = self.vao.take() {
                gl.delete_vertex_array(value);
            }
            if let Some(value) = self.vbo.take() {
                gl.delete_buffer(value);
            }
            if let Some(value) = self.framebuffer.take() {
                gl.delete_framebuffer(value);
            }
            if let Some(value) = self.color.take() {
                gl.delete_renderbuffer(value);
            }
            if let Some(value) = self.depth.take() {
                gl.delete_renderbuffer(value);
            }
        }
        self.size = [0, 0];
        self.uploaded = None;
    }

    fn initialize(&mut self, gl: &glow::Context) -> Result<(), String> {
        if self.program.is_some() {
            return Ok(());
        }
        // SAFETY: invoked from a Glow paint callback with the current context.
        unsafe {
            let version = eframe::egui_glow::ShaderVersion::get(gl);
            if !version.is_new_shader_interface() {
                return Err("Box 3D requires OpenGL 3 / GLSL 1.40 or newer".into());
            }
            let prefix = format!(
                "{}{}",
                version.version_declaration(),
                if version.is_embedded() {
                    "precision highp float;\n"
                } else {
                    ""
                }
            );
            let program = gl.create_program()?;
            self.program = Some(program);
            let mut shaders = Vec::new();
            for (kind, source) in [
                (glow::VERTEX_SHADER,"in vec3 position; in vec3 color; out vec3 surface_color; void main(){gl_Position=vec4(position,1.0);surface_color=color;}"),
                (glow::FRAGMENT_SHADER,"in vec3 surface_color; uniform float opacity; out vec4 out_color; void main(){out_color=vec4(surface_color,opacity);}")
            ] {
                let shader = match gl.create_shader(kind) {
                    Ok(shader) => shader,
                    Err(error) => { for old in shaders { gl.delete_shader(old); } return Err(error); }
                };
                gl.shader_source(shader,&format!("{prefix}{source}")); gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    let error=gl.get_shader_info_log(shader); gl.delete_shader(shader);
                    for old in shaders {gl.delete_shader(old);}
                    return Err(error);
                }
                gl.attach_shader(program,shader); shaders.push(shader);
            }
            gl.bind_attrib_location(program, 0, "position");
            gl.bind_attrib_location(program, 1, "color");
            gl.link_program(program);
            for shader in shaders {
                gl.detach_shader(program, shader);
                gl.delete_shader(shader);
            }
            if !gl.get_program_link_status(program) {
                return Err(gl.get_program_info_log(program));
            }
            self.vao = Some(gl.create_vertex_array()?);
            self.vbo = Some(gl.create_buffer()?);
            gl.bind_vertex_array(self.vao);
            gl.bind_buffer(glow::ARRAY_BUFFER, self.vbo);
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, 24, 0);
            gl.enable_vertex_attrib_array(1);
            gl.vertex_attrib_pointer_f32(1, 3, glow::FLOAT, false, 24, 12);
            self.samples = gl.get_parameter_i32(glow::MAX_SAMPLES).clamp(1, 4);
            self.framebuffer = Some(gl.create_framebuffer()?);
            self.color = Some(gl.create_renderbuffer()?);
            self.depth = Some(gl.create_renderbuffer()?);
        }
        Ok(())
    }

    fn paint(
        &mut self,
        gl: &glow::Context,
        painter: &eframe::egui_glow::Painter,
        info: egui::PaintCallbackInfo,
        batch: &Arc<Batch>,
        opacity: f32,
        background: egui::Color32,
    ) -> Result<(), String> {
        if !batch.vertices.len().is_multiple_of(6)
            || batch.surface_vertices < 0
            || batch.surface_vertices as usize > batch.vertices.len() / 6
            || batch.surface_vertices % 3 != 0
        {
            return Err("Box 3D contains an invalid display draw range".into());
        }
        self.initialize(gl)?;
        let viewport = info.viewport_in_pixels();
        let size = [viewport.width_px, viewport.height_px];
        if size.iter().any(|v| *v <= 0) {
            return Ok(());
        }
        // SAFETY: dimensions and uploads are bounded, all buffers belong to this context.
        unsafe {
            let maximum = gl.get_parameter_i32(glow::MAX_RENDERBUFFER_SIZE);
            if size.iter().any(|v| *v > maximum || *v > 8192)
                || i64::from(size[0]) * i64::from(size[1]) > 16_777_216
            {
                return Err("Box 3D viewport exceeds the render resource limit".into());
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, self.framebuffer);
            if self.size != size {
                gl.bind_renderbuffer(glow::RENDERBUFFER, self.color);
                gl.renderbuffer_storage_multisample(
                    glow::RENDERBUFFER,
                    self.samples,
                    glow::RGBA8,
                    size[0],
                    size[1],
                );
                gl.framebuffer_renderbuffer(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::RENDERBUFFER,
                    self.color,
                );
                gl.bind_renderbuffer(glow::RENDERBUFFER, self.depth);
                gl.renderbuffer_storage_multisample(
                    glow::RENDERBUFFER,
                    self.samples,
                    glow::DEPTH_COMPONENT24,
                    size[0],
                    size[1],
                );
                gl.framebuffer_renderbuffer(
                    glow::FRAMEBUFFER,
                    glow::DEPTH_ATTACHMENT,
                    glow::RENDERBUFFER,
                    self.depth,
                );
                if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                    return Err("Box 3D depth framebuffer is incomplete".into());
                }
                self.size = size;
            }
            gl.bind_vertex_array(self.vao);
            gl.bind_buffer(glow::ARRAY_BUFFER, self.vbo);
            if self
                .uploaded
                .as_ref()
                .is_none_or(|old| !Arc::ptr_eq(old, batch))
            {
                if batch.vertices.len() > 24_000_000 {
                    return Err("Box 3D vertex upload exceeds the render resource limit".into());
                }
                let bytes = batch
                    .vertices
                    .iter()
                    .flat_map(|v| v.to_ne_bytes())
                    .collect::<Vec<_>>();
                gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::DYNAMIC_DRAW);
                self.uploaded = Some(Arc::clone(batch));
            }
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::CULL_FACE);
            gl.viewport(0, 0, size[0], size[1]);
            gl.depth_mask(true);
            let [r, g, b, _] = background.to_srgba_unmultiplied();
            gl.clear_color(
                f32::from(r) / 255.,
                f32::from(g) / 255.,
                f32::from(b) / 255.,
                1.,
            );
            gl.clear_depth_f32(1.);
            gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);
            gl.use_program(self.program);
            let location = gl
                .get_uniform_location(self.program.unwrap(), "opacity")
                .ok_or_else(|| "Box 3D opacity uniform is unavailable".to_owned())?;
            gl.uniform_1_f32(Some(&location), opacity);
            let total_vertices = (batch.vertices.len() / 6) as i32;
            let edge_vertices = total_vertices - batch.surface_vertices;
            if opacity >= 1. {
                gl.enable(glow::DEPTH_TEST);
                gl.depth_func(glow::LEQUAL);
                gl.disable(glow::BLEND);
                gl.draw_arrays(glow::TRIANGLES, 0, batch.surface_vertices);
            } else {
                gl.disable(glow::DEPTH_TEST);
                gl.depth_mask(false);
                gl.enable(glow::BLEND);
                gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
                if opacity > 0. {
                    gl.draw_arrays(glow::TRIANGLES, 0, batch.surface_vertices);
                }
                // Populate nearest-surface depth without affecting translucent color.
                gl.color_mask(false, false, false, false);
                gl.enable(glow::DEPTH_TEST);
                gl.depth_mask(true);
                gl.depth_func(glow::LEQUAL);
                gl.draw_arrays(glow::TRIANGLES, 0, batch.surface_vertices);
                gl.color_mask(true, true, true, true);
                gl.depth_mask(false);
                // Hidden edges are intentionally subdued until full transparency.
                gl.depth_func(glow::GREATER);
                gl.uniform_1_f32(Some(&location), 1. - opacity);
                if opacity < 1. {
                    gl.draw_arrays(glow::TRIANGLES, batch.surface_vertices, edge_vertices);
                }
            }
            gl.enable(glow::DEPTH_TEST);
            gl.depth_mask(false);
            gl.depth_func(glow::LEQUAL);
            gl.disable(glow::BLEND);
            gl.uniform_1_f32(Some(&location), 1.);
            gl.draw_arrays(glow::TRIANGLES, batch.surface_vertices, edge_vertices);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, self.framebuffer);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, painter.intermediate_fbo());
            let clip = info.clip_rect_in_pixels();
            gl.enable(glow::SCISSOR_TEST);
            gl.scissor(
                clip.left_px,
                clip.from_bottom_px,
                clip.width_px,
                clip.height_px,
            );
            gl.blit_framebuffer(
                0,
                0,
                size[0],
                size[1],
                viewport.left_px,
                viewport.from_bottom_px,
                viewport.left_px + size[0],
                viewport.from_bottom_px + size[1],
                glow::COLOR_BUFFER_BIT,
                glow::NEAREST,
            );
        }
        Ok(())
    }
}

pub(super) fn callback(
    rect: egui::Rect,
    shared: Shared,
    batch: Arc<Batch>,
    opacity: f32,
    background: egui::Color32,
    ctx: egui::Context,
) -> egui::PaintCallback {
    egui::PaintCallback {
        rect,
        callback: Arc::new(eframe::egui_glow::CallbackFn::new(move |info, painter| {
            let Ok(mut state) = shared.lock() else {
                return;
            };
            if state.error.is_some() {
                return;
            }
            let gl = painter.gl();
            // Save states not covered by egui_glow's documented post-callback reset.
            // SAFETY: the callback is invoked with a valid current context.
            let (depth_enabled, depth_mask, scissor, scissor_box, viewport, srgb, depth_function) = unsafe {
                let mut scissor_box = [0; 4];
                let mut viewport = [0; 4];
                gl.get_parameter_i32_slice(glow::SCISSOR_BOX, &mut scissor_box);
                gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
                (
                    gl.is_enabled(glow::DEPTH_TEST),
                    gl.get_parameter_bool(glow::DEPTH_WRITEMASK),
                    gl.is_enabled(glow::SCISSOR_TEST),
                    scissor_box,
                    viewport,
                    gl.is_enabled(glow::FRAMEBUFFER_SRGB),
                    gl.get_parameter_i32(glow::DEPTH_FUNC) as u32,
                )
            };
            // SAFETY: this native desktop renderer uses sRGB byte colors, as egui does.
            unsafe {
                gl.disable(glow::FRAMEBUFFER_SRGB);
            }
            let result = state.paint(gl, painter, info, &batch, opacity, background);
            // SAFETY: inspect the bounded pass before returning control to egui.
            let result = result.and_then(|()| unsafe {
                let code = gl.get_error();
                if code == glow::NO_ERROR {
                    Ok(())
                } else {
                    Err(format!("Box 3D rendering failed (OpenGL {code:#x})"))
                }
            });
            // SAFETY: restore the host target and depth/scissor/viewport on every path.
            unsafe {
                gl.bind_framebuffer(glow::FRAMEBUFFER, painter.intermediate_fbo());
                gl.bind_renderbuffer(glow::RENDERBUFFER, None);
                gl.depth_mask(depth_mask);
                gl.depth_func(depth_function);
                gl.color_mask(true, true, true, true);
                if srgb {
                    gl.enable(glow::FRAMEBUFFER_SRGB);
                } else {
                    gl.disable(glow::FRAMEBUFFER_SRGB);
                }
                if depth_enabled {
                    gl.enable(glow::DEPTH_TEST);
                } else {
                    gl.disable(glow::DEPTH_TEST);
                }
                if scissor {
                    gl.enable(glow::SCISSOR_TEST);
                } else {
                    gl.disable(glow::SCISSOR_TEST);
                }
                gl.scissor(
                    scissor_box[0],
                    scissor_box[1],
                    scissor_box[2],
                    scissor_box[3],
                );
                gl.viewport(viewport[0], viewport[1], viewport[2], viewport[3]);
            }
            if let Err(error) = result {
                state.destroy(gl);
                state.error = Some(error);
                ctx.request_repaint();
            }
        })),
    }
}
