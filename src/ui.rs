//! Custom OpenGL UI renderer mirroring the C app's approach: a 1920x1080
//! layout space, SDF rounded rectangles (fill / border / soft shadow),
//! cover-fit poster textures, gradient overlays and a glyph-atlas text
//! path — all in one shader, batched per texture.
//!
//! Blending is premultiplied alpha; colours are authored in sRGB and
//! blended in sRGB space like the reference apps.

use std::collections::HashMap;
use std::rc::Rc;

use cosmic_text::{Align, CacheKey};
use glow::HasContext;

use crate::text::{FontWeight, Layout, TextEngine};

pub const LAYOUT_W: f32 = 1920.0;
/// Layout width for a window aspect: height fixed at 1080 units,
/// width follows aspect (widescreen fills, no letterbox bars).
pub fn layout_w_for(win_w: u32, win_h: u32) -> f32 {
    (LAYOUT_H * win_w as f32 / win_h.max(1) as f32).clamp(1280.0, 2880.0)
}
pub const LAYOUT_H: f32 = 1080.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color(pub [f32; 4]);

impl Color {
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Color([
            r as f32 / 255.0,
            g as f32 / 255.0,
            b as f32 / 255.0,
            a as f32 / 255.0,
        ])
    }
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self::rgba(r, g, b, 255)
    }
    pub fn alpha(self, a: f32) -> Self {
        Color([self.0[0], self.0[1], self.0[2], self.0[3] * a])
    }
    pub fn lerp(self, other: Color, t: f32) -> Self {
        let mut out = [0.0; 4];
        for i in 0..4 {
            out[i] = self.0[i] + (other.0[i] - self.0[i]) * t;
        }
        Color(out)
    }
}

pub const WHITE: Color = Color::rgb(255, 255, 255);
pub const BLACK: Color = Color::rgb(0, 0, 0);
pub const BG: Color = Color::rgb(17, 17, 19);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Rect { x, y, w, h }
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
    pub fn scaled(&self, s: f32) -> Rect {
        let cx = self.x + self.w / 2.0;
        let cy = self.y + self.h / 2.0;
        Rect::new(
            cx - self.w * s / 2.0,
            cy - self.h * s / 2.0,
            self.w * s,
            self.h * s,
        )
    }
    pub fn inset(&self, d: f32) -> Rect {
        Rect::new(self.x + d, self.y + d, self.w - 2.0 * d, self.h - 2.0 * d)
    }
}

const MODE_SOLID: f32 = 0.0;
const MODE_TEXTURE: f32 = 1.0;
const MODE_TEXT: f32 = 2.0;
const MODE_BORDER: f32 = 3.0;
const MODE_SHADOW: f32 = 4.0;
const MODE_GLASS: f32 = 5.0;

#[repr(C)]
#[derive(Clone, Copy)]
struct Vertex {
    pos: [f32; 2],
    uv: [f32; 2],
    color: [f32; 4],
    /// centre xy, half-size xy (layout units) for the SDF
    rect: [f32; 4],
    radius: f32,
    mode: f32,
    /// border width (MODE_BORDER) or blur (MODE_SHADOW)
    param: f32,
}

struct Texture {
    id: glow::Texture,
    w: u32,
    h: u32,
}

struct AtlasEntry {
    uv: [f32; 4], // u0 v0 u1 v1
    w: u32,
    h: u32,
    left: i32,
    top: i32,
}

const ATLAS_SIZE: u32 = 2048;

pub struct Renderer {
    gl: glow::Context,
    program: glow::Program,
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    white: glow::Texture,
    atlas: glow::Texture,
    atlas_map: HashMap<CacheKey, Option<AtlasEntry>>,
    atlas_cursor: (u32, u32, u32), // x, y, row height
    images: HashMap<String, Texture>,
    batch: Vec<Vertex>,
    segments: Vec<(glow::Texture, usize, usize)>, // texture, start, count
    current_tex: Option<glow::Texture>,
    pub text: TextEngine,
    layout_cache: HashMap<(String, u32, FontWeight, u32), Rc<Layout>>,
    /// layout units per physical pixel inverse: physical px per layout unit
    pub scale: f32,
    u_aa: Option<glow::UniformLocation>,
    u_tex: Option<glow::UniformLocation>,
    video_fbo: Option<glow::Framebuffer>,
    video_tex: Option<glow::Texture>,
    video_size: (i32, i32),
    // Liquid-glass backdrop pipeline: scene -> quarter-res blur -> composite
    blur_program: glow::Program,
    blur_vao: glow::VertexArray,
    scene_fbo: Option<glow::Framebuffer>,
    scene_tex: Option<glow::Texture>,
    blur_fbos: [Option<glow::Framebuffer>; 2],
    blur_texs: [Option<glow::Texture>; 2],
    target_size: (i32, i32),
    viewport: (i32, i32, i32, i32),
    pub window_size: (i32, i32),
    u_blur: Option<glow::UniformLocation>,
    u_layout: Option<glow::UniformLocation>,
    pub layout_w: f32,
    /// Accessibility text scale (1.0 / 1.15 / 1.30), set by App from
    /// Settings every frame. Applied inside the text layout path so
    /// every measurement (text_width/ellipsize/wrap) agrees with what
    /// is drawn; layout positions stay in 1920x1080 units.
    pub text_scale: f32,
    /// Accessibility high contrast: near-opaque panels, visible
    /// borders, and boosted text alpha (see glass()/text_lh()).
    pub high_contrast: bool,
}

const VERT: &str = r#"#version 330 core
layout(location=0) in vec2 a_pos;
layout(location=1) in vec2 a_uv;
layout(location=2) in vec4 a_color;
layout(location=3) in vec4 a_rect;
layout(location=4) in vec3 a_misc;
out vec2 v_pos;
out vec2 v_uv;
out vec4 v_color;
out vec4 v_rect;
out vec3 v_misc;
uniform vec2 u_layout;
void main() {
    v_pos = a_pos;
    v_uv = a_uv;
    v_color = a_color;
    v_rect = a_rect;
    v_misc = a_misc;
    gl_Position = vec4(a_pos.x / (u_layout.x * 0.5) - 1.0, 1.0 - a_pos.y / (u_layout.y * 0.5), 0.0, 1.0);
}
"#;

const FRAG: &str = r#"#version 330 core
in vec2 v_pos;
in vec2 v_uv;
in vec4 v_color;
in vec4 v_rect;
in vec3 v_misc;
uniform sampler2D u_tex;
uniform sampler2D u_blur;
uniform float u_aa;
uniform vec2 u_layout;
out vec4 frag;
float sd_round_box(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + r;
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}
void main() {
    float radius = v_misc.x;
    float mode = v_misc.y;
    float param = v_misc.z;
    vec2 p = v_pos - v_rect.xy;
    float d = sd_round_box(p, v_rect.zw, radius);
    vec4 c = v_color;
    if (mode > 4.5) {
        // ---- Liquid glass: frosted backdrop blur + edge refraction ----
        // pseudo-normal from the rect centre (exact enough for pills/cards)
        vec2 n = normalize(p / max(v_rect.zw, vec2(1.0)) + vec2(0.0001));
        float edge = smoothstep(-34.0, 0.0, d);          // 0 centre -> 1 rim
        vec2 uv = vec2(v_pos.x / u_layout.x, 1.0 - v_pos.y / u_layout.y);
        // refraction: bend the backdrop sample outward near the rim,
        // strongest in the last few px like a real glass edge
        vec2 refract = n * (edge * edge) * vec2(16.0 / u_layout.x, -16.0 / u_layout.y);
        vec3 back = texture(u_blur, uv + refract).rgb;
        // saturation + brightness lift through the glass (Apple-style)
        float luma = dot(back, vec3(0.299, 0.587, 0.114));
        back = mix(vec3(luma), back, 1.42) * 1.07;
        // tint: vertex rgb mixed by vertex alpha
        vec3 col = mix(back, c.rgb, c.a);
        // specular rim: bright band just inside the edge, lit from above
        float rim = smoothstep(-4.5, -1.2, d) * (1.0 - smoothstep(-1.2, 0.6, d));
        float top_light = clamp(0.55 - n.y * 0.65, 0.0, 1.0);
        col += vec3(1.0) * rim * (0.10 + 0.50 * top_light);
        // soft inner shadow along the bottom edge
        float bottom = clamp(n.y, 0.0, 1.0);
        col *= 1.0 - rim * bottom * 0.22;
        // faint diagonal sheen
        float sheen = clamp(1.0 - (p.x / max(v_rect.z, 1.0) + p.y / max(v_rect.w, 1.0)) * 0.5, 0.0, 1.0);
        col += vec3(1.0) * sheen * 0.045;
        float coverage;
        if (param > 0.5) {
            // glass border ring (focus frame), param = ring width
            coverage = 1.0 - smoothstep(param * 0.5 - u_aa, param * 0.5 + u_aa, abs(d));
        } else {
            coverage = 1.0 - smoothstep(-u_aa, u_aa, d);
        }
        frag = vec4(col * coverage, coverage);
        return;
    }
    if (mode > 0.5 && mode < 1.5) {
        c *= texture(u_tex, v_uv);
    } else if (mode > 1.5 && mode < 2.5) {
        c.a *= texture(u_tex, v_uv).r;
    }
    float coverage;
    if (mode > 2.5 && mode < 3.5) {
        coverage = 1.0 - smoothstep(param * 0.5 - u_aa, param * 0.5 + u_aa, abs(d));
    } else if (mode > 3.5) {
        coverage = 1.0 - smoothstep(-param, param, d);
        coverage *= coverage;
    } else {
        coverage = 1.0 - smoothstep(-u_aa, u_aa, d);
    }
    float a = c.a * coverage;
    frag = vec4(c.rgb * a, a);
}
"#;

const BLUR_VERT: &str = r#"#version 330 core
layout(location=0) in vec2 a_pos;
out vec2 v_uv;
void main() {
    v_uv = a_pos * 0.5 + 0.5;
    gl_Position = vec4(a_pos, 0.0, 1.0);
}
"#;

// 9-tap separable gaussian; direction in texels of the source texture.
const BLUR_FRAG: &str = r#"#version 330 core
in vec2 v_uv;
uniform sampler2D u_tex;
uniform vec2 u_dir;
out vec4 frag;
void main() {
    vec3 sum = texture(u_tex, v_uv).rgb * 0.227027;
    vec2 o1 = u_dir * 1.384615;
    vec2 o2 = u_dir * 3.230769;
    sum += texture(u_tex, v_uv + o1).rgb * 0.316216;
    sum += texture(u_tex, v_uv - o1).rgb * 0.316216;
    sum += texture(u_tex, v_uv + o2).rgb * 0.070270;
    sum += texture(u_tex, v_uv - o2).rgb * 0.070270;
    frag = vec4(sum, 1.0);
}
"#;

impl Renderer {
    pub fn new(gl: glow::Context) -> Result<Self, String> {
        unsafe {
            let program = compile_program(&gl, VERT, FRAG)?;
            let vao = gl.create_vertex_array().map_err(|e| e.to_string())?;
            let vbo = gl.create_buffer().map_err(|e| e.to_string())?;
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            let stride = std::mem::size_of::<Vertex>() as i32;
            let attrib = |loc: u32, size: i32, offset: usize| {
                gl.enable_vertex_attrib_array(loc);
                gl.vertex_attrib_pointer_f32(loc, size, glow::FLOAT, false, stride, offset as i32);
            };
            attrib(0, 2, 0);
            attrib(1, 2, 8);
            attrib(2, 4, 16);
            attrib(3, 4, 32);
            attrib(4, 3, 48);

            let white = gl.create_texture().map_err(|e| e.to_string())?;
            gl.bind_texture(glow::TEXTURE_2D, Some(white));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                1,
                1,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&[255, 255, 255, 255])),
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::LINEAR as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MAG_FILTER,
                glow::LINEAR as i32,
            );

            let atlas = gl.create_texture().map_err(|e| e.to_string())?;
            gl.bind_texture(glow::TEXTURE_2D, Some(atlas));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::R8 as i32,
                ATLAS_SIZE as i32,
                ATLAS_SIZE as i32,
                0,
                glow::RED,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::LINEAR as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MAG_FILTER,
                glow::LINEAR as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_S,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_T,
                glow::CLAMP_TO_EDGE as i32,
            );

            let u_aa = gl.get_uniform_location(program, "u_aa");
            let u_tex = gl.get_uniform_location(program, "u_tex");
            let u_blur = gl.get_uniform_location(program, "u_blur");
            let u_layout = gl.get_uniform_location(program, "u_layout");

            let blur_program = compile_program(&gl, BLUR_VERT, BLUR_FRAG)?;
            let blur_vao = gl.create_vertex_array().map_err(|e| e.to_string())?;
            let blur_vbo = gl.create_buffer().map_err(|e| e.to_string())?;
            gl.bind_vertex_array(Some(blur_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(blur_vbo));
            let tri: [f32; 6] = [-1.0, -1.0, 3.0, -1.0, -1.0, 3.0];
            gl.buffer_data_u8_slice(
                glow::ARRAY_BUFFER,
                std::slice::from_raw_parts(tri.as_ptr() as *const u8, 24),
                glow::STATIC_DRAW,
            );
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 8, 0);

            Ok(Renderer {
                gl,
                program,
                vao,
                vbo,
                white,
                atlas,
                atlas_map: HashMap::new(),
                atlas_cursor: (1, 1, 0),
                images: HashMap::new(),
                batch: Vec::with_capacity(8192),
                segments: Vec::new(),
                current_tex: None,
                text: TextEngine::new(),
                layout_cache: HashMap::new(),
                scale: 1.0,
                u_aa,
                u_tex,
                u_layout,
                layout_w: LAYOUT_W,
                video_fbo: None,
                video_tex: None,
                video_size: (0, 0),
                blur_program,
                blur_vao,
                scene_fbo: None,
                scene_tex: None,
                blur_fbos: [None, None],
                blur_texs: [None, None],
                target_size: (0, 0),
                viewport: (0, 0, 1920, 1080),
                window_size: (1920, 1080),
                u_blur,
                text_scale: 1.0,
                high_contrast: false,
            })
        }
    }

    pub fn gl(&self) -> &glow::Context {
        &self.gl
    }

    /// Framebuffer + texture for libmpv to render into, sized to the
    /// letterboxed viewport. Returns (fbo id for mpv, texture to draw).
    pub fn ensure_video_target(&mut self, w: i32, h: i32) -> (i32, glow::Texture) {
        unsafe {
            if self.video_size != (w, h) || self.video_fbo.is_none() {
                if let Some(fbo) = self.video_fbo.take() {
                    self.gl.delete_framebuffer(fbo);
                }
                if let Some(tex) = self.video_tex.take() {
                    self.gl.delete_texture(tex);
                }
                let tex = self.gl.create_texture().expect("video texture");
                self.gl.bind_texture(glow::TEXTURE_2D, Some(tex));
                self.gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RGBA8 as i32,
                    w,
                    h,
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(None),
                );
                self.gl.tex_parameter_i32(
                    glow::TEXTURE_2D,
                    glow::TEXTURE_MIN_FILTER,
                    glow::LINEAR as i32,
                );
                self.gl.tex_parameter_i32(
                    glow::TEXTURE_2D,
                    glow::TEXTURE_MAG_FILTER,
                    glow::LINEAR as i32,
                );
                self.gl.tex_parameter_i32(
                    glow::TEXTURE_2D,
                    glow::TEXTURE_WRAP_S,
                    glow::CLAMP_TO_EDGE as i32,
                );
                self.gl.tex_parameter_i32(
                    glow::TEXTURE_2D,
                    glow::TEXTURE_WRAP_T,
                    glow::CLAMP_TO_EDGE as i32,
                );
                let fbo = self.gl.create_framebuffer().expect("video fbo");
                self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
                self.gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(tex),
                    0,
                );
                self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                self.video_fbo = Some(fbo);
                self.video_tex = Some(tex);
                self.video_size = (w, h);
            }
            let fbo = self.video_fbo.unwrap();
            // glow does not expose the raw id portably; mpv needs the GL
            // name. Framebuffer is a NonZeroU32 wrapper on native GL.
            let raw = {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    fbo.0.get() as i32
                }
                #[cfg(target_arch = "wasm32")]
                {
                    0
                }
            };
            (raw, self.video_tex.unwrap())
        }
    }

    /// Draw the mpv-rendered texture across the whole layout. mpv renders
    /// with flip_y=1 into the FBO, so v is inverted vs image textures.
    pub fn draw_video(&mut self, tex: glow::Texture) {
        self.quad(
            tex,
            Rect::new(0.0, 0.0, self.layout_w, LAYOUT_H),
            [0.0, 1.0, 1.0, 0.0],
            [WHITE; 4],
            0.0,
            MODE_TEXTURE,
            0.0,
        );
    }

    /// Draw the mpv texture into a layout rect (card/billboard
    /// preview), rounded corners via the SDF quad.
    pub fn draw_video_rect(&mut self, tex: glow::Texture, rect: Rect, radius: f32, uv: [f32; 4]) {
        self.quad(tex, rect, uv, [WHITE; 4], radius, MODE_TEXTURE, 0.0);
    }

    /// Start a frame. `viewport` is (x, y, w, h) in window pixels
    /// (letterboxed 16:9 rect); layout space maps onto it. The scene is
    /// rendered into an offscreen target so glass elements can sample a
    /// blurred copy of the artwork behind them (see `composite`).
    pub fn begin(&mut self, viewport: (i32, i32, i32, i32), clear: Color) {
        self.scale = viewport.3 as f32 / LAYOUT_H;
        self.layout_w = layout_w_for(viewport.2.max(1) as u32, viewport.3.max(1) as u32);
        self.viewport = viewport;
        self.batch.clear();
        self.segments.clear();
        self.current_tex = None;
        self.ensure_targets(viewport.2, viewport.3);
        unsafe {
            // Scene goes straight to the window; `composite` blits it
            // down to quarter resolution for the glass backdrop blur, so
            // there is no extra full-screen composite pass.
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            // Letterbox bars outside the 16:9 viewport must be black,
            // never undefined/white: clear the whole window first.
            self.gl.disable(glow::SCISSOR_TEST);
            self.gl
                .viewport(0, 0, self.window_size.0.max(1), self.window_size.1.max(1));
            self.gl.clear_color(0.0, 0.0, 0.0, 1.0);
            self.gl.clear(glow::COLOR_BUFFER_BIT);
            self.gl
                .viewport(viewport.0, viewport.1, viewport.2, viewport.3);
            self.gl
                .scissor(viewport.0, viewport.1, viewport.2, viewport.3);
            self.gl.enable(glow::SCISSOR_TEST);
            self.gl.clear_color(clear.0[0], clear.0[1], clear.0[2], 1.0);
            self.gl.clear(glow::COLOR_BUFFER_BIT);
            self.gl.disable(glow::SCISSOR_TEST);
            self.gl.enable(glow::BLEND);
            self.gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            self.gl.disable(glow::DEPTH_TEST);
        }
    }

    fn make_target(&self, w: i32, h: i32) -> (glow::Framebuffer, glow::Texture) {
        unsafe {
            let tex = self.gl.create_texture().expect("target texture");
            self.gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            self.gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                w,
                h,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            for (p, v) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                self.gl.tex_parameter_i32(glow::TEXTURE_2D, p, v as i32);
            }
            let fbo = self.gl.create_framebuffer().expect("target fbo");
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            self.gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(tex),
                0,
            );
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            (fbo, tex)
        }
    }

    fn ensure_targets(&mut self, w: i32, h: i32) {
        if self.target_size == (w, h) && self.blur_fbos[0].is_some() {
            return;
        }
        unsafe {
            if let Some(f) = self.scene_fbo.take() {
                self.gl.delete_framebuffer(f);
            }
            if let Some(t) = self.scene_tex.take() {
                self.gl.delete_texture(t);
            }
            for i in 0..2 {
                if let Some(f) = self.blur_fbos[i].take() {
                    self.gl.delete_framebuffer(f);
                }
                if let Some(t) = self.blur_texs[i].take() {
                    self.gl.delete_texture(t);
                }
            }
        }
        // Quarter-resolution blur targets: at 1080p this is 480x270, so the
        // four gaussian passes cost almost nothing even on an RX 580, and
        // the frosted look wants a wide radius anyway.
        let (bw, bh) = ((w / 4).max(1), (h / 4).max(1));
        for i in 0..2 {
            let (fbo, tex) = self.make_target(bw, bh);
            self.blur_fbos[i] = Some(fbo);
            self.blur_texs[i] = Some(tex);
        }
        self.target_size = (w, h);
    }

    /// Finish the scene pass: blit the window down to quarter
    /// resolution, blur it (separable gaussian, two iterations), and
    /// leave the renderer ready for the glass/UI pass, whose glass
    /// primitives sample the blurred backdrop. Blur targets are
    /// 480x270 at 1080p, so this costs almost nothing on a real GPU
    /// (RX 580 included) and never blurs at full resolution.
    pub fn check_error(&self, where_: &str) {
        let e = unsafe { self.gl.get_error() };
        if e != 0 {
            crate::log_line(&format!("gl_error 0x{e:04x} after {where_}"));
        }
    }

    pub fn composite(&mut self) {
        self.flush();
        self.check_error("scene flush");
        let (vx, vy, vw, vh) = self.viewport;
        let (bw, bh) = ((vw / 4).max(1), (vh / 4).max(1));
        unsafe {
            self.gl.disable(glow::BLEND);
            // downsample blit: window -> blur target A (linear filtering)
            self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
            self.gl
                .bind_framebuffer(glow::DRAW_FRAMEBUFFER, self.blur_fbos[0]);
            self.gl.blit_framebuffer(
                vx,
                vy,
                vx + vw,
                vy + vh,
                0,
                0,
                bw,
                bh,
                glow::COLOR_BUFFER_BIT,
                // NEAREST is required when resolving a multisampled
                // default framebuffer; LINEAR is INVALID_OPERATION there
                // (some drivers then leave the backdrop undefined).
                glow::NEAREST,
            );
            self.gl.use_program(Some(self.blur_program));
            self.gl.bind_vertex_array(Some(self.blur_vao));
            let u_tex = self.gl.get_uniform_location(self.blur_program, "u_tex");
            let u_dir = self.gl.get_uniform_location(self.blur_program, "u_dir");
            if let Some(loc) = &u_tex {
                self.gl.uniform_1_i32(Some(loc), 0);
            }
            self.gl.active_texture(glow::TEXTURE0);
            let passes: [(usize, usize, (f32, f32)); 3] = [
                (0, 1, (0.0, 1.6 / bh as f32)),
                (1, 0, (2.6 / bw as f32, 0.0)),
                (0, 1, (0.0, 2.6 / bh as f32)),
            ];
            for (src, dst, dir) in passes {
                self.gl
                    .bind_framebuffer(glow::FRAMEBUFFER, self.blur_fbos[dst]);
                self.gl.viewport(0, 0, bw, bh);
                self.gl.bind_texture(glow::TEXTURE_2D, self.blur_texs[src]);
                if let Some(loc) = &u_dir {
                    self.gl.uniform_2_f32(Some(loc), dir.0, dir.1);
                }
                self.gl.draw_arrays(glow::TRIANGLES, 0, 3);
            }
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            self.gl.viewport(vx, vy, vw, vh);
            let e = self.gl.get_error();
            if e != 0 {
                crate::log_line(&format!("gl_error 0x{e:04x} after composite"));
            }
            self.gl.enable(glow::BLEND);
            self.gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
        }
    }

    pub fn flush(&mut self) {
        if self.batch.is_empty() {
            return;
        }
        unsafe {
            self.gl.use_program(Some(self.program));
            self.gl.bind_vertex_array(Some(self.vao));
            self.gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vbo));
            let bytes: &[u8] = std::slice::from_raw_parts(
                self.batch.as_ptr() as *const u8,
                self.batch.len() * std::mem::size_of::<Vertex>(),
            );
            self.gl
                .buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes, glow::STREAM_DRAW);
            if let Some(loc) = &self.u_aa {
                self.gl
                    .uniform_1_f32(Some(loc), 0.75 / self.scale.max(0.01));
            }
            if let Some(loc) = &self.u_tex {
                self.gl.uniform_1_i32(Some(loc), 0);
            }
            if let Some(loc) = &self.u_blur {
                self.gl.uniform_1_i32(Some(loc), 1);
            }
            if let Some(loc) = &self.u_layout {
                self.gl.uniform_2_f32(Some(loc), self.layout_w, LAYOUT_H);
            }
            self.gl.active_texture(glow::TEXTURE1);
            self.gl
                .bind_texture(glow::TEXTURE_2D, self.blur_texs[1].or(Some(self.white)));
            self.gl.active_texture(glow::TEXTURE0);
            let segments = std::mem::take(&mut self.segments);
            for (tex, start, count) in segments {
                self.gl.bind_texture(glow::TEXTURE_2D, Some(tex));
                self.gl
                    .draw_arrays(glow::TRIANGLES, start as i32, count as i32);
            }
        }
        self.batch.clear();
        self.current_tex = None;
    }

    fn push_quad(&mut self, tex: glow::Texture, verts: [Vertex; 4]) {
        if self.current_tex != Some(tex) {
            self.current_tex = Some(tex);
            self.segments.push((tex, self.batch.len(), 0));
        }
        let idx = [0usize, 1, 2, 0, 2, 3];
        for i in idx {
            self.batch.push(verts[i]);
        }
        if let Some(seg) = self.segments.last_mut() {
            seg.2 += 6;
        }
    }

    fn quad(
        &mut self,
        tex: glow::Texture,
        r: Rect,
        uv: [f32; 4],
        colors: [Color; 4],
        radius: f32,
        mode: f32,
        param: f32,
    ) {
        let cx = r.x + r.w / 2.0;
        let cy = r.y + r.h / 2.0;
        let rect = [cx, cy, r.w / 2.0, r.h / 2.0];
        let mk = |x: f32, y: f32, u: f32, v: f32, c: Color| Vertex {
            pos: [x, y],
            uv: [u, v],
            color: c.0,
            rect,
            radius,
            mode,
            param,
        };
        self.push_quad(
            tex,
            [
                mk(r.x, r.y, uv[0], uv[1], colors[0]),
                mk(r.x + r.w, r.y, uv[2], uv[1], colors[1]),
                mk(r.x + r.w, r.y + r.h, uv[2], uv[3], colors[2]),
                mk(r.x, r.y + r.h, uv[0], uv[3], colors[3]),
            ],
        );
    }

    pub fn rect(&mut self, r: Rect, radius: f32, color: Color) {
        let white = self.white;
        self.quad(
            white,
            r,
            [0.0, 0.0, 1.0, 1.0],
            [color; 4],
            radius,
            MODE_SOLID,
            0.0,
        );
    }

    /// Vertical gradient (top -> bottom), clipped to the rounded rect.
    pub fn gradient_v(&mut self, r: Rect, radius: f32, top: Color, bottom: Color) {
        let white = self.white;
        self.quad(
            white,
            r,
            [0.0, 0.0, 1.0, 1.0],
            [top, top, bottom, bottom],
            radius,
            MODE_SOLID,
            0.0,
        );
    }

    /// Horizontal gradient (left -> right), clipped to the rounded rect.
    pub fn gradient_h(&mut self, r: Rect, radius: f32, left: Color, right: Color) {
        let white = self.white;
        self.quad(
            white,
            r,
            [0.0, 0.0, 1.0, 1.0],
            [left, right, right, left],
            radius,
            MODE_SOLID,
            0.0,
        );
    }

    /// Stroke exactly on `r`'s edge (centred on it).
    pub fn stroke(&mut self, r: Rect, radius: f32, width: f32, color: Color) {
        let white = self.white;
        let pad = width; // quad padding so the stroke is not clipped
        let cx = r.x + r.w / 2.0;
        let cy = r.y + r.h / 2.0;
        let e = r.inset(-pad);
        let rect = [cx, cy, r.w / 2.0, r.h / 2.0];
        let mk = |x: f32, y: f32| Vertex {
            pos: [x, y],
            uv: [0.0, 0.0],
            color: color.0,
            rect,
            radius,
            mode: MODE_BORDER,
            param: width,
        };
        self.push_quad(
            white,
            [
                mk(e.x, e.y),
                mk(e.x + e.w, e.y),
                mk(e.x + e.w, e.y + e.h),
                mk(e.x, e.y + e.h),
            ],
        );
    }

    pub fn shadow(&mut self, r: Rect, radius: f32, blur: f32, color: Color) {
        let white = self.white;
        let pad = blur * 1.5;
        let cx = r.x + r.w / 2.0;
        let cy = r.y + r.h / 2.0;
        let e = r.inset(-pad);
        let rect = [cx, cy, r.w / 2.0, r.h / 2.0];
        let mk = |x: f32, y: f32| Vertex {
            pos: [x, y],
            uv: [0.0, 0.0],
            color: color.0,
            rect,
            radius,
            mode: MODE_SHADOW,
            param: blur,
        };
        self.push_quad(
            white,
            [
                mk(e.x, e.y),
                mk(e.x + e.w, e.y),
                mk(e.x + e.w, e.y + e.h),
                mk(e.x, e.y + e.h),
            ],
        );
    }

    pub fn circle(&mut self, cx: f32, cy: f32, radius: f32, color: Color) {
        self.rect(
            Rect::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0),
            radius,
            color,
        );
    }

    pub fn ring(&mut self, cx: f32, cy: f32, radius: f32, width: f32, color: Color) {
        self.stroke(
            Rect::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0),
            radius,
            width,
            color,
        );
    }

    /// Liquid-glass surface: frosted backdrop blur with edge refraction,
    /// saturation lift, specular top rim and inner bottom shadow.
    /// `tint.a` is how strongly the tint colour mixes over the backdrop
    /// (0 = clear glass, 1 = solid tint). Must be drawn after `composite`.
    pub fn glass(&mut self, r: Rect, radius: f32, tint: Color) {
        let white = self.white;
        self.shadow(r, radius, 30.0, BLACK.alpha(0.38));
        // High contrast: translucent light glass (white text on a
        // barely-there tint over artwork) becomes a near-opaque dark
        // panel; already-opaque tints (white/green pills, dark cards)
        // just go fully opaque. A bright border is stroked after, so
        // panel edges never depend on the backdrop. The liquid-glass
        // material itself (blur/refraction) is unchanged.
        let tint = if self.high_contrast {
            let [cr, cg, cb, ca] = tint.0;
            let lum = 0.2126 * cr + 0.7152 * cg + 0.0722 * cb;
            if lum > 0.7 && ca < 0.6 {
                Color::rgba(10, 10, 14, 222)
            } else {
                Color([cr, cg, cb, ca.max(0.94)])
            }
        } else {
            tint
        };
        self.quad(
            white,
            r,
            [0.0, 0.0, 1.0, 1.0],
            [tint; 4],
            radius,
            MODE_GLASS,
            0.0,
        );
        if self.high_contrast {
            self.stroke(r, radius, 2.5, WHITE.alpha(0.85));
        }
    }

    /// Keyboard focus ring: a bright double ring (dark halo + white
    /// core) that stays legible over artwork and glass alike. App
    /// decides visibility from the last input modality; this only
    /// draws. High contrast makes it thicker.
    pub fn focus_ring(&mut self, r: Rect, radius: f32) {
        let w = if self.high_contrast { 6.0 } else { 4.5 };
        self.stroke(r.inset(-4.0), radius + 4.0, w + 3.5, BLACK.alpha(0.8));
        // Green core stays distinct from white high-contrast borders
        // and from artwork; the dark halo separates it from green
        // primary buttons.
        self.stroke(r.inset(-4.0), radius + 4.0, w, Color::rgb(74, 222, 128));
    }

    /// Liquid-glass ring (focus frame around a card).
    pub fn glass_ring(&mut self, r: Rect, radius: f32, width: f32, tint: Color) {
        let (width, tint) = if self.high_contrast {
            (
                width.max(6.0),
                Color([tint.0[0], tint.0[1], tint.0[2], 1.0]),
            )
        } else {
            (width, tint)
        };
        let white = self.white;
        let pad = width;
        let cx = r.x + r.w / 2.0;
        let cy = r.y + r.h / 2.0;
        let e = r.inset(-pad);
        let rect = [cx, cy, r.w / 2.0, r.h / 2.0];
        let mk = |x: f32, y: f32| Vertex {
            pos: [x, y],
            uv: [0.0, 0.0],
            color: tint.0,
            rect,
            radius,
            mode: MODE_GLASS,
            param: width,
        };
        self.push_quad(
            white,
            [
                mk(e.x, e.y),
                mk(e.x + e.w, e.y),
                mk(e.x + e.w, e.y + e.h),
                mk(e.x, e.y + e.h),
            ],
        );
    }

    /// Filled polygon (triangle fan from the first vertex). No SDF clip.
    pub fn polygon(&mut self, points: &[(f32, f32)], color: Color) {
        if points.len() < 3 {
            return;
        }
        let white = self.white;
        if self.current_tex != Some(white) {
            self.current_tex = Some(white);
            self.segments.push((white, self.batch.len(), 0));
        }
        let mk = |p: (f32, f32)| Vertex {
            pos: [p.0, p.1],
            uv: [0.0, 0.0],
            color: color.0,
            rect: [p.0, p.1, 100000.0, 100000.0],
            radius: 0.0,
            mode: MODE_SOLID,
            param: 0.0,
        };
        let mut count = 0;
        for i in 1..points.len() - 1 {
            self.batch.push(mk(points[0]));
            self.batch.push(mk(points[i]));
            self.batch.push(mk(points[i + 1]));
            count += 3;
        }
        if let Some(seg) = self.segments.last_mut() {
            seg.2 += count;
        }
    }

    pub fn line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: Color) {
        let dx = x2 - x1;
        let dy = y2 - y1;
        let len = (dx * dx + dy * dy).sqrt().max(0.001);
        let nx = -dy / len * width / 2.0;
        let ny = dx / len * width / 2.0;
        self.polygon(
            &[
                (x1 + nx, y1 + ny),
                (x2 + nx, y2 + ny),
                (x2 - nx, y2 - ny),
                (x1 - nx, y1 - ny),
            ],
            color,
        );
        self.circle(x1, y1, width / 2.0, color);
        self.circle(x2, y2, width / 2.0, color);
    }

    // ---- images -------------------------------------------------------

    pub fn upload_image(&mut self, url: &str, w: u32, h: u32, rgba: &[u8]) {
        unsafe {
            let tex = match self.gl.create_texture() {
                Ok(t) => t,
                Err(_) => return,
            };
            self.gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            self.gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                w as i32,
                h as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(rgba)),
            );
            self.gl.generate_mipmap(glow::TEXTURE_2D);
            self.gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::LINEAR_MIPMAP_LINEAR as i32,
            );
            self.gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MAG_FILTER,
                glow::LINEAR as i32,
            );
            self.gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_S,
                glow::CLAMP_TO_EDGE as i32,
            );
            self.gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_T,
                glow::CLAMP_TO_EDGE as i32,
            );
            if let Some(old) = self
                .images
                .insert(url.to_string(), Texture { id: tex, w, h })
            {
                self.gl.delete_texture(old.id);
            }
        }
    }

    pub fn has_image(&self, url: &str) -> bool {
        self.images.contains_key(url)
    }

    pub fn image_size(&self, url: &str) -> Option<(u32, u32)> {
        self.images.get(url).map(|t| (t.w, t.h))
    }

    /// Draw an image cover-fit into `r` with rounded corners.
    /// Returns false if the image is not uploaded yet.
    pub fn image_cover(&mut self, url: &str, r: Rect, radius: f32, alpha: f32) -> bool {
        let Some(tex) = self.images.get(url) else {
            return false;
        };
        let (id, tw, th) = (tex.id, tex.w as f32, tex.h as f32);
        let rect_aspect = r.w / r.h;
        let tex_aspect = tw / th;
        let (mut u0, mut v0, mut u1, mut v1) = (0.0f32, 0.0f32, 1.0f32, 1.0f32);
        if tex_aspect > rect_aspect {
            let visible = rect_aspect / tex_aspect;
            u0 = (1.0 - visible) / 2.0;
            u1 = u0 + visible;
        } else {
            let visible = tex_aspect / rect_aspect;
            v0 = (1.0 - visible) / 2.0;
            v1 = v0 + visible;
        }
        let color = WHITE.alpha(alpha);
        self.quad(
            id,
            r,
            [u0, v0, u1, v1],
            [color; 4],
            radius,
            MODE_TEXTURE,
            0.0,
        );
        true
    }

    /// Draw an image contain-fit inside `r`, anchored bottom-left (logos).
    /// Returns the rect actually drawn.
    pub fn image_contain_bottom_left(&mut self, url: &str, r: Rect, alpha: f32) -> Option<Rect> {
        let tex = self.images.get(url)?;
        let (id, tw, th) = (tex.id, tex.w as f32, tex.h as f32);
        let s = (r.w / tw).min(r.h / th);
        let w = tw * s;
        let h = th * s;
        let drawn = Rect::new(r.x, r.y + r.h - h, w, h);
        let color = WHITE.alpha(alpha);
        self.quad(
            id,
            drawn,
            [0.0, 0.0, 1.0, 1.0],
            [color; 4],
            0.0,
            MODE_TEXTURE,
            0.0,
        );
        Some(drawn)
    }

    // ---- text ---------------------------------------------------------

    fn layout(
        &mut self,
        text: &str,
        size: f32,
        weight: FontWeight,
        max_width: Option<f32>,
        line_height: f32,
    ) -> Rc<Layout> {
        // Accessibility text scale: shape at the scaled size so glyph
        // placement, measured widths and wrapping all use the same
        // (larger) metrics. max_width stays in layout units.
        let size = size * self.text_scale.clamp(1.0, 1.3);
        let key = (
            text.to_string(),
            size.to_bits(),
            weight,
            max_width.map(|w| w.to_bits()).unwrap_or(0),
        );
        if let Some(l) = self.layout_cache.get(&key) {
            return Rc::clone(l);
        }
        if self.layout_cache.len() > 512 {
            self.layout_cache.clear();
        }
        let layout =
            Rc::new(
                self.text
                    .layout(text, size, weight, max_width, line_height, Align::Left),
            );
        self.layout_cache.insert(key, Rc::clone(&layout));
        layout
    }

    pub fn text_width(&mut self, text: &str, size: f32, weight: FontWeight) -> f32 {
        self.layout(text, size, weight, None, 1.0).width
    }

    /// Truncate with an ellipsis to fit `max_width`.
    pub fn ellipsize(
        &mut self,
        text: &str,
        size: f32,
        weight: FontWeight,
        max_width: f32,
    ) -> String {
        if self.text_width(text, size, weight) <= max_width {
            return text.to_string();
        }
        let mut out = String::new();
        for ch in text.chars() {
            let candidate = format!("{out}{ch}…");
            if self.text_width(&candidate, size, weight) > max_width {
                break;
            }
            out.push(ch);
        }
        format!("{}…", out.trim_end())
    }

    fn atlas_entry(&mut self, key: CacheKey) -> Option<(AtlasEntry,)> {
        if let Some(entry) = self.atlas_map.get(&key) {
            return entry.as_ref().map(|e| {
                (AtlasEntry {
                    uv: e.uv,
                    w: e.w,
                    h: e.h,
                    left: e.left,
                    top: e.top,
                },)
            });
        }
        let bitmap = self.text.rasterize(key);
        let entry = bitmap.and_then(|bmp| {
            let (mut x, mut y, mut row_h) = self.atlas_cursor;
            if x + bmp.width + 1 > ATLAS_SIZE {
                x = 1;
                y += row_h + 1;
                row_h = 0;
            }
            if y + bmp.height + 1 > ATLAS_SIZE {
                return None; // atlas full; proof-scale UI never gets here
            }
            unsafe {
                self.gl.bind_texture(glow::TEXTURE_2D, Some(self.atlas));
                self.gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
                self.gl.tex_sub_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    x as i32,
                    y as i32,
                    bmp.width as i32,
                    bmp.height as i32,
                    glow::RED,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(&bmp.alpha)),
                );
                self.gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            }
            self.atlas_cursor = (x + bmp.width + 1, y, row_h.max(bmp.height));
            Some(AtlasEntry {
                uv: [
                    x as f32 / ATLAS_SIZE as f32,
                    y as f32 / ATLAS_SIZE as f32,
                    (x + bmp.width) as f32 / ATLAS_SIZE as f32,
                    (y + bmp.height) as f32 / ATLAS_SIZE as f32,
                ],
                w: bmp.width,
                h: bmp.height,
                left: bmp.left,
                top: bmp.top,
            })
        });
        let out = entry.as_ref().map(|e| {
            (AtlasEntry {
                uv: e.uv,
                w: e.w,
                h: e.h,
                left: e.left,
                top: e.top,
            },)
        });
        self.atlas_map.insert(key, entry);
        out
    }

    /// Draw text with its top-left at (x, y). Returns (width, height).
    /// `max_width` wraps; height then spans multiple lines.
    pub fn text(
        &mut self,
        text: &str,
        x: f32,
        y: f32,
        size: f32,
        weight: FontWeight,
        color: Color,
        max_width: Option<f32>,
    ) -> (f32, f32) {
        self.text_lh(text, x, y, size, weight, color, max_width, 1.28)
    }

    pub fn text_lh(
        &mut self,
        text: &str,
        x: f32,
        y: f32,
        size: f32,
        weight: FontWeight,
        color: Color,
        max_width: Option<f32>,
        line_height: f32,
    ) -> (f32, f32) {
        let layout = self.layout(text, size, weight, max_width, line_height);
        // Rasterise at >=1x layout scale: sub-1x glyph placement
        // shifted text down by half a line at small window sizes
        // (962x541 pill/tab text clipped). GL linear filtering
        // downscales the atlas cleanly instead.
        let scale = self.scale.max(1.0);
        // Collect glyph quads first (atlas upload borrows self mutably).
        let mut quads: Vec<(Rect, [f32; 4])> = Vec::with_capacity(layout.glyphs.len());
        for (glyph, line_y) in &layout.glyphs {
            let physical = glyph.physical((0.0, *line_y), scale);
            let Some((entry,)) = self.atlas_entry(physical.cache_key) else {
                continue;
            };
            let gx = x + (physical.x + entry.left) as f32 / scale;
            let gy = y + (physical.y - entry.top) as f32 / scale;
            quads.push((
                Rect::new(gx, gy, entry.w as f32 / scale, entry.h as f32 / scale),
                entry.uv,
            ));
        }
        // High contrast: faint secondary text (alpha 0.45-0.7) is
        // lifted toward full strength; dark text on bright pills is
        // left alone (it is already the high-contrast side).
        let color = if self.high_contrast {
            let [cr, cg, cb, ca] = color.0;
            let lum = 0.2126 * cr + 0.7152 * cg + 0.0722 * cb;
            if lum > 0.5 && ca < 1.0 {
                Color([cr, cg, cb, (ca * 1.5 + 0.3).min(1.0)])
            } else {
                color
            }
        } else {
            color
        };
        let atlas = self.atlas;
        for (r, uv) in quads {
            self.quad(atlas, r, uv, [color; 4], 0.0, MODE_TEXT, 0.0);
        }
        (layout.width, layout.height)
    }
}

fn compile_program(gl: &glow::Context, vert: &str, frag: &str) -> Result<glow::Program, String> {
    unsafe {
        let program = gl.create_program().map_err(|e| e.to_string())?;
        // Dual dialect: desktop GL 3.3 core, or GLES 3.0 under ANGLE
        // (Windows presentation path). Bodies are ES-compatible.
        let version = gl.get_parameter_string(glow::VERSION);
        let es = version.contains("OpenGL ES");
        for (kind, src) in [(glow::VERTEX_SHADER, vert), (glow::FRAGMENT_SHADER, frag)] {
            let shader = gl.create_shader(kind).map_err(|e| e.to_string())?;
            let adapted;
            let src = if es {
                adapted = src.replacen(
                    "#version 330 core",
                    "#version 300 es\nprecision highp float;",
                    1,
                );
                &adapted
            } else {
                src
            };
            gl.shader_source(shader, src);
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                return Err(gl.get_shader_info_log(shader));
            }
            gl.attach_shader(program, shader);
            gl.delete_shader(shader);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            return Err(gl.get_program_info_log(program));
        }
        Ok(program)
    }
}

/// Smoothstep easing used for focus / scroll animation.
pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Frame-rate independent exponential approach: `current -> target`.
pub fn approach(current: f32, target: f32, dt: f32, rate: f32) -> f32 {
    let t = 1.0 - (-rate * dt).exp();
    current + (target - current) * t
}

/// Spring integrator for Apple-style motion: focus expansion, sliding
/// tab pill, button press. Slightly underdamped by default so elements
/// settle with a soft overshoot instead of a linear glide.
#[derive(Debug, Clone, Copy)]
pub struct Spring {
    pub value: f32,
    pub velocity: f32,
}

impl Spring {
    pub fn new(value: f32) -> Self {
        Spring {
            value,
            velocity: 0.0,
        }
    }
    /// stiffness ~120-260, damping ~16-24 for UI; damping ratio < 1
    /// (2*sqrt(stiffness)) gives the liquid overshoot.
    pub fn update(&mut self, target: f32, dt: f32, stiffness: f32, damping: f32) -> f32 {
        let mut remaining = dt.min(0.05);
        while remaining > 0.0 {
            let step = remaining.min(1.0 / 240.0);
            let accel = (target - self.value) * stiffness - self.velocity * damping;
            self.velocity += accel * step;
            self.value += self.velocity * step;
            remaining -= step;
        }
        if (target - self.value).abs() < 0.0005 && self.velocity.abs() < 0.0005 {
            self.value = target;
            self.velocity = 0.0;
        }
        self.value
    }
}
