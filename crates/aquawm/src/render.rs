//! Output rendering: wallpaper, layer-shell surfaces, rounded/translucent
//! windows, blurred backdrop, borders, shadows, warning bar, and cursor.

use crate::imagecopy::{PendingExtCapture, fail_ext_capture, finish_ext_capture};
use crate::screencopy::{PendingScreencopy, finish_capture, valid_capture_region};
use crate::state::{AquaWM, CursorStatus};
use smithay::backend::allocator::{Buffer as AllocBuffer, Fourcc};
use smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement;
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::surface::{
    WaylandSurfaceRenderElement, render_elements_from_surface_tree,
};
use smithay::backend::renderer::element::texture::{TextureBuffer, TextureRenderElement};
use smithay::backend::renderer::element::{AsRenderElements, Element, Id, Kind, RenderElement};
use smithay::backend::renderer::gles::element::{PixelShaderElement, TextureShaderElement};
use smithay::backend::renderer::gles::{
    GlesError, GlesFrame, GlesPixelProgram, GlesRenderer, GlesTexProgram, GlesTexture, Uniform,
    UniformName, UniformType, UniformValue,
};
use smithay::backend::renderer::utils::{CommitCounter as ElementCommitCounter, OpaqueRegions};
use smithay::backend::renderer::{
    Bind, Color32F, ExportMem, Frame, Offscreen, Renderer, Texture, TextureMapping,
};
use smithay::desktop::{LayerSurface as DesktopLayerSurface, PopupManager, layer_map_for_output};
use smithay::input::pointer::CursorImageStatus;
use smithay::reexports::wayland_server::Resource;
use smithay::utils::{
    Buffer as BufferCoord, IsAlive, Logical, Physical, Point, Rectangle, Scale, Size, Transform,
};
use smithay::wayland::dmabuf::get_dmabuf;
use smithay::wayland::shell::wlr_layer::Layer as WlrLayer;

#[derive(Default)]
pub struct ShaderCache {
    pub rounded: Option<GlesTexProgram>,
    pub blur_down: Option<GlesTexProgram>,
    pub blur_up: Option<GlesTexProgram>,
    pub blur_mask: Option<GlesTexProgram>,
    pub border: Option<GlesPixelProgram>,
    pub shadow: Option<GlesPixelProgram>,
}

const ROUNDED_SHADER: &str = r#"
//_DEFINES_
precision mediump float;
uniform sampler2D tex;
uniform float alpha;
uniform vec2 size;
uniform float radius;
varying vec2 v_coords;

void main() {
    vec4 color = texture2D(tex, v_coords) * alpha;
    vec2 p = v_coords * size;
    vec2 half_size = size * 0.5;
    float r = min(radius, min(half_size.x, half_size.y));
    vec2 q = abs(p - half_size) - (half_size - vec2(r));
    float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
    float aa = clamp(0.5 - d, 0.0, 1.0);
    gl_FragColor = color * aa;
}
"#;

const KAWASE_DOWN_SHADER: &str = r#"
//_DEFINES_
precision mediump float;
uniform sampler2D tex;
uniform float alpha;
uniform vec2 texel_size;
uniform float radius;
varying vec2 v_coords;

vec4 tap(vec2 uv) {
    return texture2D(tex, clamp(uv, vec2(0.0), vec2(1.0)));
}

void main() {
    vec2 off = texel_size * max(radius, 0.5);
    vec4 sum = tap(v_coords) * 4.0;
    sum += tap(v_coords + vec2(-off.x, -off.y));
    sum += tap(v_coords + vec2( off.x, -off.y));
    sum += tap(v_coords + vec2(-off.x,  off.y));
    sum += tap(v_coords + vec2( off.x,  off.y));
    gl_FragColor = sum / 8.0 * alpha;
}
"#;

const KAWASE_UP_SHADER: &str = r#"
//_DEFINES_
precision mediump float;
uniform sampler2D tex;
uniform float alpha;
uniform vec2 texel_size;
uniform float radius;
varying vec2 v_coords;

vec4 tap(vec2 uv) {
    return texture2D(tex, clamp(uv, vec2(0.0), vec2(1.0)));
}

void main() {
    vec2 off = texel_size * max(radius, 0.5);
    vec4 sum = tap(v_coords) * 4.0;
    sum += tap(v_coords + vec2(-off.x, 0.0)) * 2.0;
    sum += tap(v_coords + vec2( off.x, 0.0)) * 2.0;
    sum += tap(v_coords + vec2(0.0, -off.y)) * 2.0;
    sum += tap(v_coords + vec2(0.0,  off.y)) * 2.0;
    sum += tap(v_coords + vec2(-off.x, -off.y));
    sum += tap(v_coords + vec2( off.x, -off.y));
    sum += tap(v_coords + vec2(-off.x,  off.y));
    sum += tap(v_coords + vec2( off.x,  off.y));
    gl_FragColor = sum / 16.0 * alpha;
}
"#;

const BLUR_MASK_SHADER: &str = r#"
//_DEFINES_
precision mediump float;
uniform sampler2D tex;
uniform float alpha;
uniform vec2 tex_size;
uniform vec4 rect;
uniform float radius;
varying vec2 v_coords;

void main() {
    vec4 color = texture2D(tex, v_coords);
    vec2 p = v_coords * tex_size;
    vec2 local = p - rect.xy;
    vec2 half_size = rect.zw * 0.5;
    float r = min(radius, min(half_size.x, half_size.y));
    vec2 q = abs(local - half_size) - (half_size - vec2(r));
    float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
    float mask = clamp(0.5 - d, 0.0, 1.0);
    gl_FragColor = vec4(color.rgb * mask, color.a * mask) * alpha;
}
"#;

const BORDER_SHADER: &str = r#"
precision mediump float;
varying vec2 v_coords;
uniform vec2 size;
uniform float alpha;
uniform float radius;
uniform float border;
uniform vec4 color;

void main() {
    vec2 p = v_coords * size;
    vec2 half_size = size * 0.5;
    float r = min(radius, min(half_size.x, half_size.y));
    vec2 q = abs(p - half_size) - (half_size - vec2(r));
    float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
    float outer = 1.0 - smoothstep(-0.5, 0.5, d);
    float inner = 1.0 - smoothstep(-0.5, 0.5, d + border);
    float ring = clamp(outer - inner, 0.0, 1.0);
    float a = color.a * ring * alpha;
    gl_FragColor = vec4(color.rgb * a, a);
}
"#;

const SHADOW_SHADER: &str = r#"
precision mediump float;
varying vec2 v_coords;
uniform vec2 size;
uniform float alpha;
uniform float margin;
uniform float radius;
uniform vec4 color;

void main() {
    vec2 p = v_coords * size;
    vec2 half_size = size * 0.5;
    vec2 inner = max(half_size - vec2(margin), vec2(0.0));
    float r = min(radius, min(inner.x, inner.y));
    vec2 q = abs(p - half_size) - (inner - vec2(r));
    float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
    float falloff = max(margin, 1.0);
    float a = (1.0 - smoothstep(-falloff * 0.15, falloff, d)) * color.a * alpha;
    gl_FragColor = vec4(color.rgb * a, a);
}
"#;

/// A blurred backdrop element masked to a rounded window rectangle.
///
/// The texture covers `dst` (an expanded region around the window) and is
/// drawn with a custom shader that samples the blurred backdrop and applies a
/// rounded-rectangle mask in physical pixels, so crisp desktop remains
/// untouched outside windows and transparent windows reveal a true blur of
/// everything underneath them.
#[derive(Debug)]
pub struct MaskedBlurElement {
    id: Id,
    texture: GlesTexture,
    program: GlesTexProgram,
    dst: Rectangle<i32, Physical>,
    uniforms: Vec<Uniform<'static>>,
}

impl MaskedBlurElement {
    fn new(
        texture: GlesTexture,
        program: GlesTexProgram,
        dst: Rectangle<i32, Physical>,
        uniforms: Vec<Uniform<'_>>,
    ) -> Self {
        Self {
            id: Id::new(),
            texture,
            program,
            dst,
            uniforms: uniforms.into_iter().map(|u| u.into_owned()).collect(),
        }
    }
}

impl Element for MaskedBlurElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> ElementCommitCounter {
        ElementCommitCounter::default()
    }

    fn location(&self, _scale: Scale<f64>) -> Point<i32, Physical> {
        self.dst.loc
    }

    fn src(&self) -> Rectangle<f64, BufferCoord> {
        Rectangle::from_size(self.texture.size()).to_f64()
    }

    fn transform(&self) -> Transform {
        Transform::Normal
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.dst
    }

    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::default()
    }

    fn alpha(&self) -> f32 {
        1.0
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for MaskedBlurElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        let _ = src;
        frame.render_texture_from_to(
            &self.texture,
            Rectangle::from_size(self.texture.size()).to_f64(),
            dst,
            damage,
            opaque_regions,
            Transform::Normal,
            1.0,
            Some(&self.program),
            &self.uniforms,
        )
    }
}

pub enum OutputElement {
    Surface(WaylandSurfaceRenderElement<GlesRenderer>),
    Memory(MemoryRenderBufferRenderElement<GlesRenderer>),
    Solid(SolidColorRenderElement),
    Texture(TextureRenderElement<GlesTexture>),
    Shader(TextureShaderElement),
    Pixel(PixelShaderElement),
    Blur(MaskedBlurElement),
}

impl std::fmt::Debug for OutputElement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Surface(e) => f.debug_tuple("Surface").field(e).finish(),
            Self::Memory(e) => f.debug_tuple("Memory").field(e).finish(),
            Self::Solid(e) => f.debug_tuple("Solid").field(e).finish(),
            Self::Texture(e) => f.debug_tuple("Texture").field(e).finish(),
            Self::Shader(e) => f.debug_tuple("Shader").field(e).finish(),
            Self::Pixel(e) => f.debug_tuple("Pixel").field(e).finish(),
            Self::Blur(e) => f.debug_tuple("Blur").field(e).finish(),
        }
    }
}

impl Element for OutputElement {
    fn id(&self) -> &Id {
        match self {
            Self::Surface(e) => e.id(),
            Self::Memory(e) => e.id(),
            Self::Solid(e) => e.id(),
            Self::Texture(e) => e.id(),
            Self::Shader(e) => e.id(),
            Self::Pixel(e) => e.id(),
            Self::Blur(e) => e.id(),
        }
    }

    fn current_commit(&self) -> ElementCommitCounter {
        match self {
            Self::Surface(e) => e.current_commit(),
            Self::Memory(e) => e.current_commit(),
            Self::Solid(e) => e.current_commit(),
            Self::Texture(e) => e.current_commit(),
            Self::Shader(e) => e.current_commit(),
            Self::Pixel(e) => e.current_commit(),
            Self::Blur(e) => e.current_commit(),
        }
    }

    fn location(&self, scale: Scale<f64>) -> Point<i32, Physical> {
        match self {
            Self::Surface(e) => e.location(scale),
            Self::Memory(e) => e.location(scale),
            Self::Solid(e) => e.location(scale),
            Self::Texture(e) => e.location(scale),
            Self::Shader(e) => e.location(scale),
            Self::Pixel(e) => e.location(scale),
            Self::Blur(e) => e.location(scale),
        }
    }

    fn src(&self) -> Rectangle<f64, BufferCoord> {
        match self {
            Self::Surface(e) => e.src(),
            Self::Memory(e) => e.src(),
            Self::Solid(e) => e.src(),
            Self::Texture(e) => e.src(),
            Self::Shader(e) => e.src(),
            Self::Pixel(e) => e.src(),
            Self::Blur(e) => e.src(),
        }
    }

    fn transform(&self) -> Transform {
        match self {
            Self::Surface(e) => e.transform(),
            Self::Memory(e) => e.transform(),
            Self::Solid(e) => e.transform(),
            Self::Texture(e) => e.transform(),
            Self::Shader(e) => e.transform(),
            Self::Pixel(e) => e.transform(),
            Self::Blur(e) => e.transform(),
        }
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        match self {
            Self::Surface(e) => e.geometry(scale),
            Self::Memory(e) => e.geometry(scale),
            Self::Solid(e) => e.geometry(scale),
            Self::Texture(e) => e.geometry(scale),
            Self::Shader(e) => e.geometry(scale),
            Self::Pixel(e) => e.geometry(scale),
            Self::Blur(e) => e.geometry(scale),
        }
    }

    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        match self {
            Self::Surface(e) => e.opaque_regions(scale),
            Self::Memory(e) => e.opaque_regions(scale),
            Self::Solid(e) => e.opaque_regions(scale),
            Self::Texture(e) => e.opaque_regions(scale),
            Self::Shader(e) => e.opaque_regions(scale),
            Self::Pixel(e) => e.opaque_regions(scale),
            Self::Blur(e) => e.opaque_regions(scale),
        }
    }

    fn alpha(&self) -> f32 {
        match self {
            Self::Surface(e) => e.alpha(),
            Self::Memory(e) => e.alpha(),
            Self::Solid(e) => e.alpha(),
            Self::Texture(e) => e.alpha(),
            Self::Shader(e) => e.alpha(),
            Self::Pixel(e) => e.alpha(),
            Self::Blur(e) => e.alpha(),
        }
    }

    fn kind(&self) -> Kind {
        match self {
            Self::Surface(e) => e.kind(),
            Self::Memory(e) => e.kind(),
            Self::Solid(e) => e.kind(),
            Self::Texture(e) => e.kind(),
            Self::Shader(e) => e.kind(),
            Self::Pixel(e) => e.kind(),
            Self::Blur(e) => e.kind(),
        }
    }
}

impl RenderElement<GlesRenderer> for OutputElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        match self {
            Self::Surface(e) => {
                RenderElement::<GlesRenderer>::draw(e, frame, src, dst, damage, opaque_regions)
            }
            Self::Memory(e) => {
                RenderElement::<GlesRenderer>::draw(e, frame, src, dst, damage, opaque_regions)
            }
            Self::Solid(e) => {
                RenderElement::<GlesRenderer>::draw(e, frame, src, dst, damage, opaque_regions)
            }
            Self::Texture(e) => {
                RenderElement::<GlesRenderer>::draw(e, frame, src, dst, damage, opaque_regions)
            }
            Self::Shader(e) => {
                RenderElement::<GlesRenderer>::draw(e, frame, src, dst, damage, opaque_regions)
            }
            Self::Pixel(e) => {
                RenderElement::<GlesRenderer>::draw(e, frame, src, dst, damage, opaque_regions)
            }
            Self::Blur(e) => {
                RenderElement::<GlesRenderer>::draw(e, frame, src, dst, damage, opaque_regions)
            }
        }
    }
}

fn ensure_rounded_shader(
    renderer: &mut GlesRenderer,
    cache: &mut ShaderCache,
) -> Result<GlesTexProgram, GlesError> {
    if let Some(program) = &cache.rounded {
        return Ok(program.clone());
    }
    let program = renderer.compile_custom_texture_shader(
        ROUNDED_SHADER,
        &[
            UniformName::new("size", UniformType::_2f),
            UniformName::new("radius", UniformType::_1f),
        ],
    )?;
    cache.rounded = Some(program.clone());
    Ok(program)
}

fn ensure_kawase_shaders(
    renderer: &mut GlesRenderer,
    cache: &mut ShaderCache,
) -> Result<(GlesTexProgram, GlesTexProgram), GlesError> {
    let uniforms = [
        UniformName::new("texel_size", UniformType::_2f),
        UniformName::new("radius", UniformType::_1f),
    ];
    if let (Some(down), Some(up)) = (&cache.blur_down, &cache.blur_up) {
        return Ok((down.clone(), up.clone()));
    }
    if cache.blur_down.is_none() {
        cache.blur_down =
            Some(renderer.compile_custom_texture_shader(KAWASE_DOWN_SHADER, &uniforms)?);
    }
    if cache.blur_up.is_none() {
        cache.blur_up = Some(renderer.compile_custom_texture_shader(KAWASE_UP_SHADER, &uniforms)?);
    }
    Ok((
        cache.blur_down.clone().unwrap(),
        cache.blur_up.clone().unwrap(),
    ))
}

fn ensure_blur_mask_shader(
    renderer: &mut GlesRenderer,
    cache: &mut ShaderCache,
) -> Result<GlesTexProgram, GlesError> {
    if let Some(program) = &cache.blur_mask {
        return Ok(program.clone());
    }
    let program = renderer.compile_custom_texture_shader(
        BLUR_MASK_SHADER,
        &[
            UniformName::new("tex_size", UniformType::_2f),
            UniformName::new("rect", UniformType::_4f),
            UniformName::new("radius", UniformType::_1f),
        ],
    )?;
    cache.blur_mask = Some(program.clone());
    Ok(program)
}

fn ensure_border_shader(
    renderer: &mut GlesRenderer,
    cache: &mut ShaderCache,
) -> Result<GlesPixelProgram, GlesError> {
    if let Some(program) = &cache.border {
        return Ok(program.clone());
    }
    let program = renderer.compile_custom_pixel_shader(
        BORDER_SHADER,
        &[
            UniformName::new("radius", UniformType::_1f),
            UniformName::new("border", UniformType::_1f),
            UniformName::new("color", UniformType::_4f),
        ],
    )?;
    cache.border = Some(program.clone());
    Ok(program)
}

fn ensure_shadow_shader(
    renderer: &mut GlesRenderer,
    cache: &mut ShaderCache,
) -> Result<GlesPixelProgram, GlesError> {
    if let Some(program) = &cache.shadow {
        return Ok(program.clone());
    }
    let program = renderer.compile_custom_pixel_shader(
        SHADOW_SHADER,
        &[
            UniformName::new("margin", UniformType::_1f),
            UniformName::new("radius", UniformType::_1f),
            UniformName::new("color", UniformType::_4f),
        ],
    )?;
    cache.shadow = Some(program.clone());
    Ok(program)
}

fn render_slices_to_texture<E: RenderElement<GlesRenderer>>(
    renderer: &mut GlesRenderer,
    size: Size<i32, Physical>,
    parts: &[&[E]],
    clear: [f32; 4],
    existing: Option<GlesTexture>,
    scale: Scale<f64>,
    origin: Point<i32, Physical>,
) -> Result<GlesTexture, GlesError> {
    let buf_size = Size::<i32, BufferCoord>::from((size.w.max(1), size.h.max(1)));
    let mut texture = match existing {
        Some(tex) if tex.size() == buf_size => tex,
        _ => renderer.create_buffer(Fourcc::Abgr8888, buf_size)?,
    };
    let full = Rectangle::from_size(size);
    let res = (|| -> Result<(), GlesError> {
        let mut target = renderer.bind(&mut texture)?;
        let mut frame = renderer.render(&mut target, size, Transform::Normal)?;
        frame.clear(
            Color32F::new(clear[0], clear[1], clear[2], clear[3]),
            &[full],
        )?;
        for part in parts {
            for el in *part {
                let src = el.src();
                let mut dst = el.geometry(scale);
                // Translate screen-space element geometry into the offscreen
                // target; GL scissor clips anything outside the target.
                dst.loc.x -= origin.x;
                dst.loc.y -= origin.y;
                if dst.size.w <= 0 || dst.size.h <= 0 {
                    continue;
                }
                let local_damage = [Rectangle::from_size(dst.size)];
                RenderElement::<GlesRenderer>::draw(el, &mut frame, src, dst, &local_damage, &[])?;
            }
        }
        Ok(())
    })();
    // Dropping the offscreen target leaves its FBO bound; restore the default
    // framebuffer so the resulting texture can be sampled by the output pass.
    let reset = aquawm_egl::reset_framebuffer(renderer);
    res?;
    reset?;
    Ok(texture)
}

#[allow(clippy::too_many_arguments)]
fn render_parts_to_texture(
    renderer: &mut GlesRenderer,
    size: Size<i32, Physical>,
    parts: &[&[OutputElement]],
    clear: [f32; 4],
    existing: Option<GlesTexture>,
    scale: Scale<f64>,
    origin: Point<i32, Physical>,
) -> Result<GlesTexture, GlesError> {
    render_slices_to_texture(renderer, size, parts, clear, existing, scale, origin)
}

fn render_elements_to_texture_reusing<E: RenderElement<GlesRenderer>>(
    renderer: &mut GlesRenderer,
    size: Size<i32, Physical>,
    elements: &[E],
    clear: [f32; 4],
    existing: Option<GlesTexture>,
    scale: Scale<f64>,
) -> Result<GlesTexture, GlesError> {
    render_slices_to_texture(
        renderer,
        size,
        &[elements],
        clear,
        existing,
        scale,
        Point::<i32, Physical>::from((0, 0)),
    )
}

fn render_texture_pass(
    renderer: &mut GlesRenderer,
    source: &GlesTexture,
    target_size: Size<i32, Physical>,
    program: &GlesTexProgram,
    radius: f32,
) -> Result<GlesTexture, GlesError> {
    let w = target_size.w.max(1);
    let h = target_size.h.max(1);
    let buf_size = Size::<i32, BufferCoord>::from((w, h));
    let mut next = renderer.create_buffer(Fourcc::Abgr8888, buf_size)?;
    let dst_size: Size<i32, Physical> = (w, h).into();
    let full = Rectangle::from_size(dst_size);
    let src_size = source.size();
    let uniforms = [
        Uniform::new(
            "texel_size",
            UniformValue::_2f(
                1.0 / src_size.w.max(1) as f32,
                1.0 / src_size.h.max(1) as f32,
            ),
        ),
        Uniform::new("radius", UniformValue::_1f(radius)),
    ];
    let res = (|| -> Result<(), GlesError> {
        let mut target = renderer.bind(&mut next)?;
        let mut frame = renderer.render(&mut target, dst_size, Transform::Normal)?;
        frame.clear(Color32F::new(0.0, 0.0, 0.0, 0.0), &[full])?;
        frame.render_texture_from_to(
            source,
            Rectangle::from_size(source.size()).to_f64(),
            full,
            &[full],
            &[],
            Transform::Normal,
            1.0,
            Some(program),
            &uniforms,
        )?;
        Ok(())
    })();
    let reset = aquawm_egl::reset_framebuffer(renderer);
    res?;
    reset?;
    Ok(next)
}

/// Dual Kawase blur: progressive halving downsamples followed by matching
/// upsamples. Much cheaper than a full-resolution multi-pass blur.
fn blur_texture(
    renderer: &mut GlesRenderer,
    mut current: GlesTexture,
    size: Size<i32, Physical>,
    passes: i32,
    radius: f32,
    down: &GlesTexProgram,
    up: &GlesTexProgram,
) -> Result<GlesTexture, GlesError> {
    let full_size: Size<i32, Physical> = (size.w.max(1), size.h.max(1)).into();
    let mut cur_size = full_size;
    let passes = passes.clamp(1, 4);
    let mut down_sizes: Vec<Size<i32, Physical>> = Vec::with_capacity(passes as usize);
    for _ in 0..passes {
        let next_size: Size<i32, Physical> =
            ((cur_size.w / 2).max(1), (cur_size.h / 2).max(1)).into();
        current = render_texture_pass(renderer, &current, next_size, down, radius)?;
        cur_size = next_size;
        down_sizes.push(next_size);
    }
    let mut targets: Vec<Size<i32, Physical>> = down_sizes.iter().rev().skip(1).copied().collect();
    targets.push(full_size);
    for target in targets {
        current = render_texture_pass(renderer, &current, target, up, radius)?;
    }
    Ok(current)
}

fn blur_region(
    window_rect: Rectangle<i32, Physical>,
    output_size: Size<i32, Physical>,
    blur_radius: i32,
    scale_val: f64,
) -> Option<Rectangle<i32, Physical>> {
    let margin = ((blur_radius.max(0) as f64 * scale_val).ceil() as i32) + 2;
    let x0 = (window_rect.loc.x - margin).max(0);
    let y0 = (window_rect.loc.y - margin).max(0);
    let x1 = (window_rect.loc.x + window_rect.size.w + margin).min(output_size.w);
    let y1 = (window_rect.loc.y + window_rect.size.h + margin).min(output_size.h);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(Rectangle::<i32, Physical>::new(
        (x0, y0).into(),
        ((x1 - x0).max(1), (y1 - y0).max(1)).into(),
    ))
}

fn blur_mask_uniforms(
    src_rect: Rectangle<i32, Physical>,
    window_rect: Rectangle<i32, Physical>,
    corner_radius: i32,
    scale_val: f64,
) -> Vec<Uniform<'static>> {
    [
        Uniform::new(
            "tex_size",
            UniformValue::_2f(src_rect.size.w as f32, src_rect.size.h as f32),
        ),
        Uniform::new(
            "rect",
            UniformValue::_4f(
                (window_rect.loc.x - src_rect.loc.x) as f32,
                (window_rect.loc.y - src_rect.loc.y) as f32,
                window_rect.size.w as f32,
                window_rect.size.h as f32,
            ),
        ),
        Uniform::new(
            "radius",
            UniformValue::_1f(corner_radius.max(0) as f32 * scale_val as f32),
        ),
    ]
    .into_iter()
    .map(|u| u.into_owned())
    .collect()
}

/// Render the scene below one window, run Dual Kawase blur on it, and return
/// a rounded-window-masked backdrop element. Only the expanded window region
/// is rendered/blurred, leaving the rest of the desktop crisp and fast.
#[allow(clippy::too_many_arguments)]
fn render_window_blur(
    renderer: &mut GlesRenderer,
    background: &[OutputElement],
    lower_windows: &[OutputElement],
    window_rect: Rectangle<i32, Physical>,
    output_size: Size<i32, Physical>,
    scale: Scale<f64>,
    scale_val: f64,
    corner_radius: i32,
    blur_radius: i32,
    blur_passes: i32,
    down: &GlesTexProgram,
    up: &GlesTexProgram,
    mask: &GlesTexProgram,
) -> Result<MaskedBlurElement, GlesError> {
    let src_rect = blur_region(window_rect, output_size, blur_radius, scale_val)
        .ok_or(GlesError::UnexpectedSize)?;
    let parts: Vec<&[OutputElement]> = vec![background, lower_windows];
    let texture = render_parts_to_texture(
        renderer,
        src_rect.size,
        &parts,
        [0.055, 0.065, 0.09, 1.0],
        None,
        scale,
        src_rect.loc,
    )?;
    let blurred = blur_texture(
        renderer,
        texture,
        src_rect.size,
        blur_passes,
        (blur_radius as f32 * 0.125).max(0.5),
        down,
        up,
    )?;
    let uniforms = blur_mask_uniforms(src_rect, window_rect, corner_radius, scale_val);
    Ok(MaskedBlurElement::new(
        blurred,
        mask.clone(),
        src_rect,
        uniforms,
    ))
}

fn layer_entries(
    _state: &AquaWM,
    output: &smithay::output::Output,
    layer: WlrLayer,
) -> Vec<(DesktopLayerSurface, Rectangle<i32, Logical>)> {
    let map = layer_map_for_output(output);
    map.layers_on(layer)
        .filter_map(|surface| {
            map.layer_geometry(surface)
                .map(|geo| (surface.clone(), geo))
        })
        .collect()
}

fn render_layer_group(
    renderer: &mut GlesRenderer,
    state: &AquaWM,
    output: &smithay::output::Output,
    layer: WlrLayer,
    scale: impl Into<Scale<f64>> + Copy,
    elements: &mut Vec<OutputElement>,
) {
    for (layer_surface, geo) in layer_entries(state, output, layer) {
        let loc = geo.loc.to_physical_precise_round(scale);
        for (popup, popup_offset) in PopupManager::popups_for_surface(layer_surface.wl_surface()) {
            let offset = (popup_offset - popup.geometry().loc).to_physical_precise_round(scale);
            let els: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                render_elements_from_surface_tree(
                    renderer,
                    popup.wl_surface(),
                    loc + offset,
                    scale,
                    1.0,
                    Kind::Unspecified,
                );
            elements.extend(els.into_iter().map(OutputElement::Surface));
        }
        let els: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = render_elements_from_surface_tree(
            renderer,
            layer_surface.wl_surface(),
            loc,
            scale,
            1.0,
            Kind::Unspecified,
        );
        elements.extend(els.into_iter().map(OutputElement::Surface));
    }
}

fn copy_capture_to_buffer(
    renderer: &mut GlesRenderer,
    texture: &GlesTexture,
    read_region: Rectangle<i32, BufferCoord>,
    buffer: &smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer,
) -> Result<(i32, i32), String> {
    let tex_h = texture.size().h;
    let gl_region = Rectangle::<i32, BufferCoord>::new(
        (
            read_region.loc.x,
            tex_h - read_region.loc.y - read_region.size.h,
        )
            .into(),
        read_region.size,
    );
    let dmabuf = get_dmabuf(buffer).ok();
    if let Some(dmabuf) = dmabuf {
        let width = AllocBuffer::width(dmabuf) as i32;
        let height = AllocBuffer::height(dmabuf) as i32;
        if width != read_region.size.w || height != read_region.size.h {
            return Err(format!(
                "dmabuf size {}x{} does not match capture {}x{}",
                width, height, read_region.size.w, read_region.size.h
            ));
        }
        let format = AllocBuffer::format(dmabuf);
        if !matches!(format.code, Fourcc::Abgr8888 | Fourcc::Xbgr8888) {
            return Err(format!("unsupported dmabuf format {:?}", format.code));
        }
        if u64::from(format.modifier) != 0 {
            return Err(format!(
                "unsupported dmabuf modifier {:?} (linear required)",
                format.modifier
            ));
        }
        let mapping = renderer
            .copy_texture(texture, gl_region, Fourcc::Abgr8888)
            .map_err(|e| format!("readback failed: {e}"))?;
        let flipped = mapping.flipped();
        let mw = mapping.width();
        let mh = mapping.height();
        let result = match renderer.map_texture(&mapping) {
            Ok(pixels) => aquawm_egl::write_dmabuf_rgba(dmabuf, pixels, mw, mh, flipped),
            Err(e) => Err(format!("map failed: {e}")),
        };
        drop(mapping);
        result?;
        return Ok((width, height));
    }
    let mapping = renderer
        .copy_texture(texture, gl_region, Fourcc::Argb8888)
        .map_err(|e| format!("readback failed: {e}"))?;
    let flipped = mapping.flipped();
    let width = mapping.width();
    let height = mapping.height();
    let result = match renderer.map_texture(&mapping) {
        Ok(pixels) => aquawm_egl::write_shm_argb(buffer, pixels, width, height, flipped),
        Err(e) => Err(format!("map failed: {e}")),
    };
    drop(mapping);
    result.map(|()| (width as i32, height as i32))
}

fn capture_snapshot(
    renderer: &mut GlesRenderer,
    physical_size: Size<i32, Physical>,
    elements: &[OutputElement],
    scale: Scale<f64>,
) -> Result<GlesTexture, GlesError> {
    render_parts_to_texture(
        renderer,
        physical_size,
        &[elements],
        [0.055, 0.065, 0.09, 1.0],
        None,
        scale,
        Point::<i32, Physical>::from((0, 0)),
    )
}

fn process_screencopies(
    renderer: &mut GlesRenderer,
    output_size: Size<i32, Logical>,
    physical_size: Size<i32, Physical>,
    elements: &[OutputElement],
    scale: Scale<f64>,
    captures: Vec<PendingScreencopy>,
) {
    let texture = match capture_snapshot(renderer, physical_size, elements, scale) {
        Ok(texture) => texture,
        Err(e) => {
            tracing::warn!("screencopy offscreen render failed: {e}");
            for pending in captures {
                if pending.frame.is_alive() {
                    pending.frame.failed();
                }
            }
            return;
        }
    };
    for pending in captures {
        if !pending.frame.is_alive() {
            continue;
        }
        if !pending.buffer.is_alive() {
            pending.frame.failed();
            continue;
        }
        let Some(region) = valid_capture_region(pending.region, output_size) else {
            pending.frame.failed();
            continue;
        };
        let ratio_x = physical_size.w as f64 / output_size.w.max(1) as f64;
        let ratio_y = physical_size.h as f64 / output_size.h.max(1) as f64;
        let read_region = Rectangle::<i32, BufferCoord>::new(
            (
                (region.loc.x as f64 * ratio_x).round() as i32,
                (region.loc.y as f64 * ratio_y).round() as i32,
            )
                .into(),
            (
                (region.size.w as f64 * ratio_x).round().max(1.0) as i32,
                (region.size.h as f64 * ratio_y).round().max(1.0) as i32,
            )
                .into(),
        );
        match copy_capture_to_buffer(renderer, &texture, read_region, &pending.buffer) {
            Ok((w, h)) => finish_capture(&pending, w, h),
            Err(e) => {
                tracing::warn!("screencopy buffer write failed: {e}");
                pending.frame.failed();
            }
        }
    }
}

fn process_ext_captures(
    renderer: &mut GlesRenderer,
    _output_size: Size<i32, Logical>,
    physical_size: Size<i32, Physical>,
    elements: &[OutputElement],
    scale: Scale<f64>,
    captures: Vec<PendingExtCapture>,
) {
    let texture = match capture_snapshot(renderer, physical_size, elements, scale) {
        Ok(texture) => texture,
        Err(e) => {
            tracing::warn!("image-copy capture offscreen render failed: {e}");
            for pending in captures {
                if pending.frame.is_alive() {
                    fail_ext_capture(&pending);
                }
            }
            return;
        }
    };
    let read_region = Rectangle::<i32, BufferCoord>::new(
        (0, 0).into(),
        (physical_size.w, physical_size.h).into(),
    );
    for pending in captures {
        if !pending.frame.is_alive() {
            continue;
        }
        if !pending.buffer.is_alive() {
            fail_ext_capture(&pending);
            continue;
        }
        match copy_capture_to_buffer(renderer, &texture, read_region, &pending.buffer) {
            Ok(_) => finish_ext_capture(&pending, physical_size.w, physical_size.h),
            Err(e) => {
                tracing::warn!("image-copy capture buffer write failed: {e}");
                fail_ext_capture(&pending);
            }
        }
    }
}

/// Build the full ordered element list for the current output frame.
pub fn build_output_elements(
    renderer: &mut GlesRenderer,
    state: &mut AquaWM,
    output_idx: usize,
    output_size: Size<i32, Logical>,
) -> Vec<OutputElement> {
    let Some(output_entry) = state.outputs.get(output_idx) else {
        return Vec::new();
    };
    let output = output_entry.output.clone();
    let output_id = output_entry.id;
    let mut elements: Vec<OutputElement> = Vec::new();
    let scene_revision = state.scene_revision;
    let scale_val = output.current_scale().fractional_scale();
    let scale = Scale::from(scale_val);
    let output_origin = state
        .space
        .output_geometry(&output)
        .map(|geo| geo.loc)
        .unwrap_or_else(|| (0, 0).into());
    let origin_x = output_origin.x;
    let origin_y = output_origin.y;
    let physical_size: Size<i32, Physical> = output
        .current_mode()
        .map(|mode| (mode.size.w.max(1), mode.size.h.max(1)).into())
        .unwrap_or_else(|| {
            (
                (output_size.w as f64 * scale_val).ceil().max(1.0) as i32,
                (output_size.h as f64 * scale_val).ceil().max(1.0) as i32,
            )
                .into()
        });
    let phys_rect = |x: i32, y: i32, w: i32, h: i32| -> Rectangle<i32, Physical> {
        let x0 = (x as f64 * scale_val).round() as i32;
        let y0 = (y as f64 * scale_val).round() as i32;
        let x1 = ((x + w) as f64 * scale_val).round() as i32;
        let y1 = ((y + h) as f64 * scale_val).round() as i32;
        Rectangle::new((x0, y0).into(), ((x1 - x0).max(1), (y1 - y0).max(1)).into())
    };
    let opacity = state.config.effects.window_opacity.clamp(0.1, 1.0);
    let inactive_opacity = state.config.effects.inactive_opacity.clamp(0.1, 1.0);
    let deco = state.config.decorations.clone();

    // ----- background: wallpaper + background/bottom layer surfaces -----
    let mut background: Vec<OutputElement> = Vec::new();
    if let Some(buffer) = &state.wallpaper.buffer {
        let iw = state.wallpaper.width.max(1) as f64;
        let ih = state.wallpaper.height.max(1) as f64;
        let ow = output_size.w.max(1) as f64;
        let oh = output_size.h.max(1) as f64;
        let factor = (ow / iw).max(oh / ih);
        let crop_w = ow / factor;
        let crop_h = oh / factor;
        let crop_x = (iw - crop_w) / 2.0;
        let crop_y = (ih - crop_h) / 2.0;
        let src: Rectangle<f64, Logical> =
            Rectangle::new((crop_x, crop_y).into(), (crop_w, crop_h).into());
        let dest: Size<i32, Logical> = (output_size.w, output_size.h).into();
        if let Ok(el) = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            Point::<f64, Physical>::from((0.0, 0.0)),
            buffer,
            None,
            Some(src),
            Some(dest),
            Kind::Unspecified,
        ) {
            background.push(OutputElement::Memory(el));
        }
    }
    render_layer_group(
        renderer,
        state,
        &output,
        WlrLayer::Background,
        scale,
        &mut background,
    );
    render_layer_group(
        renderer,
        state,
        &output,
        WlrLayer::Bottom,
        scale,
        &mut background,
    );

    // Backdrop blur: Dual Kawase blur is rendered per-window from the scene
    // underneath (background + lower windows) and masked to the window's
    // rounded shape. This keeps the desktop crisp outside windows and makes
    // translucent windows reveal a true blur of whatever is behind them.
    let blur_cfg = state.config.effects.blur.clone();
    let blur_programs = if blur_cfg.enabled && blur_cfg.radius > 0 {
        match ensure_kawase_shaders(renderer, &mut state.shaders) {
            Ok((down, up)) => match ensure_blur_mask_shader(renderer, &mut state.shaders) {
                Ok(mask) => Some((down, up, mask)),
                Err(e) => {
                    tracing::warn!("failed to compile Dual Kawase mask shader: {e}");
                    None
                }
            },
            Err(e) => {
                tracing::warn!("failed to compile Dual Kawase shaders: {e}");
                None
            }
        }
    } else {
        None
    };

    // ----- soft rounded drop shadows -----
    let shadow = &deco.shadow;
    let radius = deco.corner_radius.max(0);
    if shadow.enabled && shadow.size > 0 {
        match ensure_shadow_shader(renderer, &mut state.shaders) {
            Ok(program) => {
                let margin = shadow.size;
                let shadow_alpha = shadow.opacity.clamp(0.0, 1.0);
                for view in &state.views {
                    if !state.is_view_on_output(output_id, view)
                        || !view.window.alive()
                        || view.fullscreen
                        || view.unmanaged
                        || view.render_w <= 0.0
                        || view.render_h <= 0.0
                    {
                        continue;
                    }
                    if !view.floating && !shadow.all_windows {
                        continue;
                    }
                    let x = view.render_x.round() as i32 - origin_x;
                    let y = view.render_y.round() as i32 - origin_y;
                    let rw = view.render_w.max(1.0).round() as i32;
                    let rh = view.render_h.max(1.0).round() as i32;
                    let area = Rectangle::<i32, Logical>::new(
                        (x - margin, y - margin).into(),
                        (rw + margin * 2, rh + margin * 2).into(),
                    );
                    let dim = if state.focused == Some(view.id) {
                        1.0
                    } else {
                        inactive_opacity
                    };
                    let view_alpha =
                        (view.opacity * dim * view.rule_opacity.unwrap_or(1.0)).clamp(0.0, 1.0);
                    let uniforms = vec![
                        Uniform::new("margin", UniformValue::_1f(margin as f32)),
                        Uniform::new("radius", UniformValue::_1f(radius as f32)),
                        Uniform::new(
                            "color",
                            UniformValue::_4f(
                                shadow.color.r as f32 / 255.0,
                                shadow.color.g as f32 / 255.0,
                                shadow.color.b as f32 / 255.0,
                                shadow.color.a as f32 / 255.0 * shadow_alpha * view_alpha,
                            ),
                        ),
                    ];
                    elements.push(OutputElement::Pixel(PixelShaderElement::new(
                        program.clone(),
                        area,
                        None,
                        1.0,
                        uniforms,
                        Kind::Unspecified,
                    )));
                }
            }
            Err(e) => {
                tracing::warn!("failed to compile shadow shader: {e}");
                let spread = shadow.size / 2;
                let alpha = (shadow.opacity * 0.55).clamp(0.0, 1.0);
                let color = Color32F::new(
                    shadow.color.r as f32 / 255.0,
                    shadow.color.g as f32 / 255.0,
                    shadow.color.b as f32 / 255.0,
                    shadow.color.a as f32 / 255.0 * alpha,
                );
                for view in &state.views {
                    if !state.is_view_on_output(output_id, view)
                        || !view.window.alive()
                        || view.fullscreen
                        || view.unmanaged
                        || view.render_w <= 0.0
                        || view.render_h <= 0.0
                    {
                        continue;
                    }
                    if !view.floating && !shadow.all_windows {
                        continue;
                    }
                    let x = view.render_x.round() as i32 - origin_x;
                    let y = view.render_y.round() as i32 - origin_y;
                    let rw = view.render_w.max(1.0).round() as i32;
                    let rh = view.render_h.max(1.0).round() as i32;
                    let rect = phys_rect(x - spread, y + spread / 2, rw + spread * 2, rh + spread);
                    elements.push(OutputElement::Solid(SolidColorRenderElement::new(
                        Id::new(),
                        rect,
                        ElementCommitCounter::default(),
                        color,
                        Kind::Unspecified,
                    )));
                }
            }
        }
    }

    // ----- windows (rounded corners via offscreen texture + shader) -----
    // Always use the clipped offscreen path when available so painted content
    // exactly matches the view rectangle used for hit-testing, even for
    // clients that ignore a configure size or have effects disabled.
    let use_rounded = true;
    let rounded_program = if radius > 0 {
        ensure_rounded_shader(renderer, &mut state.shaders).ok()
    } else {
        None
    };
    let border_program = if radius > 0 && deco.border_width > 0 {
        match ensure_border_shader(renderer, &mut state.shaders) {
            Ok(program) => Some(program),
            Err(e) => {
                tracing::warn!("failed to compile border shader: {e}");
                None
            }
        }
    } else {
        None
    };
    if use_rounded && (radius == 0 || rounded_program.is_some()) {
        // Rounded focus borders drawn underneath the window shader.
        if let Some(program) = border_program.clone() {
            let bw = deco.border_width;
            let r_outer = radius as f32 + bw as f32;
            for view in &state.views {
                if !state.is_view_on_output(output_id, view)
                    || !view.window.alive()
                    || view.fullscreen
                    || view.unmanaged
                    || view.render_w <= 0.0
                    || view.render_h <= 0.0
                {
                    continue;
                }
                let x = view.render_x.round() as i32 - origin_x;
                let y = view.render_y.round() as i32 - origin_y;
                let rw = view.render_w.max(1.0).round() as i32;
                let rh = view.render_h.max(1.0).round() as i32;
                let color = view.border_color;
                let area = Rectangle::<i32, Logical>::new(
                    (x - bw, y - bw).into(),
                    (rw + 2 * bw, rh + 2 * bw).into(),
                );
                let dim = if state.focused == Some(view.id) {
                    1.0
                } else {
                    inactive_opacity
                };
                let fade = (view.opacity * dim * view.rule_opacity.unwrap_or(1.0)).clamp(0.0, 1.0);
                let uniforms = vec![
                    Uniform::new("radius", UniformValue::_1f(r_outer)),
                    Uniform::new("border", UniformValue::_1f(bw as f32)),
                    Uniform::new(
                        "color",
                        UniformValue::_4f(
                            color.r as f32 / 255.0,
                            color.g as f32 / 255.0,
                            color.b as f32 / 255.0,
                            color.a as f32 / 255.0 * fade,
                        ),
                    ),
                ];
                elements.push(OutputElement::Pixel(PixelShaderElement::new(
                    program.clone(),
                    area,
                    None,
                    1.0,
                    uniforms,
                    Kind::Unspecified,
                )));
            }
        }

        // Follow Space's z-order (back-to-front) so rounded rendering matches
        // hit-testing and focus stacking for overlapping floating/maximized
        // windows.
        struct ActiveViewRender {
            id: u64,
            x: i32,
            y: i32,
            disp_w: i32,
            disp_h: i32,
            target_w: i32,
            target_h: i32,
            opacity: f32,
        }
        let active_views: Vec<ActiveViewRender> = state
            .space
            .elements()
            .filter_map(|window| state.views.iter().find(|v| &v.window == window))
            .filter(|v| {
                v.rules_applied
                    && state.is_view_on_output(output_id, v)
                    && v.window.alive()
                    && v.w > 0
                    && v.h > 0
            })
            .map(|v| {
                let dim = if state.focused == Some(v.id) {
                    1.0
                } else {
                    inactive_opacity
                };
                ActiveViewRender {
                    id: v.id,
                    x: v.render_x.round() as i32 - origin_x,
                    y: v.render_y.round() as i32 - origin_y,
                    disp_w: v.render_w.max(1.0).round() as i32,
                    disp_h: v.render_h.max(1.0).round() as i32,
                    target_w: v.w,
                    target_h: v.h,
                    opacity: (v.opacity * dim * v.rule_opacity.unwrap_or(1.0)).clamp(0.0, 1.0),
                }
            })
            .collect();
        let mut lower_windows: Vec<OutputElement> = Vec::new();
        for ActiveViewRender {
            id,
            x,
            y,
            disp_w,
            disp_h,
            target_w,
            target_h,
            opacity: view_opacity,
        } in active_views
        {
            let Some(idx) = state.view_index_by_id(id) else {
                continue;
            };
            let window = state.views[idx].window.clone();
            let is_fullscreen = state.views[idx].fullscreen;
            let animating = state.views[idx].anim.is_some();
            let view_radius = if is_fullscreen { 0 } else { radius };
            // Match Space's placement: the surface-tree origin is offset by
            // the window geometry location (e.g. client-side decoration
            // margins), so align the slot origin to the window geometry.
            let geo = window.geometry();
            let origin = Point::<i32, Physical>::from((
                (-geo.loc.x as f64 * scale_val).round() as i32,
                (-geo.loc.y as f64 * scale_val).round() as i32,
            ));
            let win_elems: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                AsRenderElements::render_elements(&window, renderer, origin, scale, 1.0);
            let phys = Size::<i32, Physical>::from((
                (target_w as f64 * scale_val).round().max(1.0) as i32,
                (target_h as f64 * scale_val).round().max(1.0) as i32,
            ));
            let cached_frame = state.views[idx]
                .last_frame
                .as_ref()
                .filter(|frame| {
                    frame.revision == scene_revision
                        && frame.w == target_w
                        && frame.h == target_h
                        && frame.texture.size().w == phys.w
                        && frame.texture.size().h == phys.h
                })
                .map(|frame| frame.texture.clone());
            let tex = if let Some(tex) = cached_frame {
                tex
            } else {
                let reusable = state.views[idx].last_frame.take().and_then(|frame| {
                    (frame.w == target_w
                        && frame.h == target_h
                        && frame.texture.size().w == phys.w
                        && frame.texture.size().h == phys.h)
                        .then_some(frame.texture)
                });
                match render_elements_to_texture_reusing(
                    renderer,
                    phys,
                    &win_elems,
                    [0.0, 0.0, 0.0, 0.0],
                    reusable,
                    scale,
                ) {
                    Ok(tex) => tex,
                    Err(e) => {
                        tracing::warn!("window offscreen render failed: {e}");
                        continue;
                    }
                }
            };
            state.views[idx].last_frame = Some(crate::state::LastFrame {
                texture: tex.clone(),
                x,
                y,
                w: target_w,
                h: target_h,
                revision: scene_revision,
            });
            if let Some((down, up, mask)) = &blur_programs
                && !is_fullscreen
                && !animating
            {
                let win_rect = Rectangle::<i32, Physical>::new(
                    (
                        (x as f64 * scale_val).round() as i32,
                        (y as f64 * scale_val).round() as i32,
                    )
                        .into(),
                    (phys.w, phys.h).into(),
                );
                let scale_milli = (scale_val * 1000.0).round() as u32;
                let expected_src = blur_region(win_rect, physical_size, blur_cfg.radius, scale_val);
                let cached_blur = state.views[idx]
                    .blur_cache
                    .as_ref()
                    .filter(|cache| {
                        cache.revision == scene_revision
                            && Some(cache.src_rect) == expected_src
                            && cache.window_rect == win_rect
                            && cache.radius == radius
                            && cache.blur_radius == blur_cfg.radius
                            && cache.passes == blur_cfg.passes
                            && cache.scale_milli == scale_milli
                    })
                    .map(|cache| (cache.texture.clone(), cache.src_rect));
                if let Some((texture, src_rect)) = cached_blur {
                    let uniforms = blur_mask_uniforms(src_rect, win_rect, radius, scale_val);
                    elements.push(OutputElement::Blur(MaskedBlurElement::new(
                        texture,
                        mask.clone(),
                        src_rect,
                        uniforms,
                    )));
                } else {
                    match render_window_blur(
                        renderer,
                        &background,
                        &lower_windows,
                        win_rect,
                        physical_size,
                        scale,
                        scale_val,
                        radius,
                        blur_cfg.radius,
                        blur_cfg.passes,
                        down,
                        up,
                        mask,
                    ) {
                        Ok(blur) => {
                            state.views[idx].blur_cache = Some(crate::state::BlurCache {
                                texture: blur.texture.clone(),
                                src_rect: blur.dst,
                                window_rect: win_rect,
                                radius,
                                blur_radius: blur_cfg.radius,
                                passes: blur_cfg.passes,
                                scale_milli,
                                revision: scene_revision,
                            });
                            elements.push(OutputElement::Blur(blur));
                        }
                        Err(e) => tracing::warn!("Dual Kawase blur pass failed: {e}"),
                    }
                }
            }
            let buffer = TextureBuffer::from_texture(renderer, tex, 1, Transform::Normal, None);
            let elem_alpha = (opacity * view_opacity).clamp(0.0, 1.0);
            let inner = TextureRenderElement::from_texture_buffer(
                Point::<f64, Physical>::from((x as f64 * scale_val, y as f64 * scale_val)),
                &buffer,
                Some(elem_alpha),
                None,
                Some((disp_w, disp_h).into()),
                Kind::Unspecified,
            );
            if view_radius > 0 {
                let Some(program) = rounded_program.clone() else {
                    continue;
                };
                let disp_phys_w = (disp_w as f64 * scale_val).round().max(1.0) as i32;
                let disp_phys_h = (disp_h as f64 * scale_val).round().max(1.0) as i32;
                let uniforms = vec![
                    Uniform::new(
                        "size",
                        UniformValue::_2f(disp_phys_w as f32, disp_phys_h as f32),
                    ),
                    Uniform::new(
                        "radius",
                        UniformValue::_1f(view_radius as f32 * scale_val as f32),
                    ),
                ];
                let shader = TextureShaderElement::new(inner, program, uniforms);
                elements.push(OutputElement::Shader(shader));
            } else {
                elements.push(OutputElement::Texture(inner));
            }
            if blur_programs.is_some() && !is_fullscreen && !animating {
                // Raw surface elements of this window become part of the
                // backdrop for windows stacked above it.
                let abs_origin = Point::<i32, Physical>::from((
                    ((x as f64 - geo.loc.x as f64) * scale_val).round() as i32,
                    ((y as f64 - geo.loc.y as f64) * scale_val).round() as i32,
                ));
                let abs_alpha = (opacity * view_opacity).clamp(0.0, 1.0);
                let lower_els: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                    AsRenderElements::render_elements(
                        &window, renderer, abs_origin, scale, abs_alpha,
                    );
                lower_windows.extend(lower_els.into_iter().map(OutputElement::Surface));
            }
        }
        if radius == 0 && deco.border_width > 0 {
            for view in &state.views {
                if !state.is_view_on_output(output_id, view)
                    || !view.window.alive()
                    || view.fullscreen
                    || view.unmanaged
                {
                    continue;
                }
                let color = view.border_color;
                let dim = if state.focused == Some(view.id) {
                    1.0
                } else {
                    inactive_opacity
                };
                let fade = (view.opacity * dim * view.rule_opacity.unwrap_or(1.0)).clamp(0.0, 1.0);
                let c = Color32F::new(
                    color.r as f32 / 255.0,
                    color.g as f32 / 255.0,
                    color.b as f32 / 255.0,
                    color.a as f32 / 255.0 * fade,
                );
                let bw = deco.border_width;
                let x = view.render_x.round() as i32 - origin_x;
                let y = view.render_y.round() as i32 - origin_y;
                let w = view.render_w.max(1.0).round() as i32;
                let h = view.render_h.max(1.0).round() as i32;
                for strip in [
                    phys_rect(x, y, w, bw),
                    phys_rect(x, y + h - bw, w, bw),
                    phys_rect(x, y, bw, h),
                    phys_rect(x + w - bw, y, bw, h),
                ] {
                    elements.push(OutputElement::Solid(SolidColorRenderElement::new(
                        Id::new(),
                        strip,
                        ElementCommitCounter::default(),
                        c,
                        Kind::Unspecified,
                    )));
                }
            }
        }
    } else {
        // Normal (unrounded) window rendering, with optional square borders.
        let region = Rectangle::new((origin_x, origin_y).into(), output_size);
        let windows: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = state
            .space
            .render_elements_for_region(renderer, &region, scale, opacity);
        elements.extend(windows.into_iter().map(OutputElement::Surface));
        if deco.border_width > 0 {
            for view in &state.views {
                if !state.is_view_on_output(output_id, view)
                    || !view.window.alive()
                    || view.fullscreen
                    || view.unmanaged
                {
                    continue;
                }
                let color = view.border_color;
                let dim = if state.focused == Some(view.id) {
                    1.0
                } else {
                    inactive_opacity
                };
                let fade = (view.opacity * dim * view.rule_opacity.unwrap_or(1.0)).clamp(0.0, 1.0);
                let c = smithay::backend::renderer::Color32F::new(
                    color.r as f32 / 255.0,
                    color.g as f32 / 255.0,
                    color.b as f32 / 255.0,
                    color.a as f32 / 255.0 * fade,
                );
                let bw = deco.border_width;
                let x = view.render_x.round() as i32 - origin_x;
                let y = view.render_y.round() as i32 - origin_y;
                let w = view.render_w.max(1.0).round() as i32;
                let h = view.render_h.max(1.0).round() as i32;
                let strips = [
                    phys_rect(x, y, w, bw),
                    phys_rect(x, y + h - bw, w, bw),
                    phys_rect(x, y, bw, h),
                    phys_rect(x + w - bw, y, bw, h),
                ];
                for strip in strips {
                    elements.push(OutputElement::Solid(SolidColorRenderElement::new(
                        Id::new(),
                        strip,
                        ElementCommitCounter::default(),
                        c,
                        Kind::Unspecified,
                    )));
                }
            }
        }
    }
    // ----- live tiling drop preview (Hyprland-style snap target) -----
    if let Some(preview) = &state.drop_preview
        && preview.output == output_id
    {
        let x = preview.rect.x - origin_x;
        let y = preview.rect.y - origin_y;
        let w = preview.rect.w.max(1);
        let h = preview.rect.h.max(1);
        let accent = deco.active_border;
        let fill = Color32F::new(
            accent.r as f32 / 255.0,
            accent.g as f32 / 255.0,
            accent.b as f32 / 255.0,
            0.10,
        );
        let stroke = Color32F::new(
            accent.r as f32 / 255.0,
            accent.g as f32 / 255.0,
            accent.b as f32 / 255.0,
            0.82,
        );
        let bw = 2.max(deco.border_width);
        elements.push(OutputElement::Solid(SolidColorRenderElement::new(
            Id::new(),
            phys_rect(x, y, w, h),
            ElementCommitCounter::default(),
            fill,
            Kind::Unspecified,
        )));
        for strip in [
            phys_rect(x, y, w, bw),
            phys_rect(x, y + h - bw, w, bw),
            phys_rect(x, y, bw, h),
            phys_rect(x + w - bw, y, bw, h),
        ] {
            elements.push(OutputElement::Solid(SolidColorRenderElement::new(
                Id::new(),
                strip,
                ElementCommitCounter::default(),
                stroke,
                Kind::Unspecified,
            )));
        }
    }

    // ----- closing-window fade-out ghosts (last rendered frames) -----
    if !state.closing.is_empty() {
        let ghost_program = if state.closing.iter().any(|g| g.radius > 0) {
            ensure_rounded_shader(renderer, &mut state.shaders).ok()
        } else {
            None
        };
        for ghost in &state.closing {
            if ghost.output != output_id {
                continue;
            }
            let buffer = TextureBuffer::from_texture(
                renderer,
                ghost.texture.clone(),
                1,
                Transform::Normal,
                None,
            );
            let alpha = (opacity * ghost.opacity).clamp(0.0, 1.0);
            let inner = TextureRenderElement::from_texture_buffer(
                Point::<f64, Physical>::from((
                    ghost.x as f64 * scale_val,
                    ghost.y as f64 * scale_val,
                )),
                &buffer,
                Some(alpha),
                None,
                Some((ghost.w, ghost.h).into()),
                Kind::Unspecified,
            );
            if ghost.radius > 0
                && let Some(program) = ghost_program.clone()
            {
                let uniforms = vec![
                    Uniform::new(
                        "size",
                        UniformValue::_2f(
                            ghost.w as f32 * scale_val as f32,
                            ghost.h as f32 * scale_val as f32,
                        ),
                    ),
                    Uniform::new(
                        "radius",
                        UniformValue::_1f(ghost.radius as f32 * scale_val as f32),
                    ),
                ];
                let shader = TextureShaderElement::new(inner, program, uniforms);
                elements.push(OutputElement::Shader(shader));
            } else {
                elements.push(OutputElement::Texture(inner));
            }
        }
    }

    render_layer_group(
        renderer,
        state,
        &output,
        WlrLayer::Top,
        scale,
        &mut elements,
    );

    // Input-method popup surfaces (IME candidate windows).
    for popup in &state.ime_popups {
        if !popup.alive() {
            continue;
        }
        let parent_loc = popup
            .get_parent()
            .map(|parent| parent.location.loc)
            .unwrap_or_default();
        let loc = (parent_loc + popup.location()).to_physical_precise_round(scale);
        let els: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = render_elements_from_surface_tree(
            renderer,
            popup.wl_surface(),
            loc,
            scale,
            1.0,
            Kind::Unspecified,
        );
        elements.extend(els.into_iter().map(OutputElement::Surface));
    }

    // Fallback-config warning bar above windows and top layers.
    if state.warn_bar_active()
        && let Some(buffer) = &state.warnbar.buffer
    {
        let dest: Size<i32, Logical> =
            (output_size.w, aquawm_core::warnbar::WARN_BAR_HEIGHT).into();
        if let Ok(el) = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            Point::<f64, Physical>::from((0.0, 0.0)),
            buffer,
            None,
            None,
            Some(dest),
            Kind::Unspecified,
        ) {
            elements.push(OutputElement::Memory(el));
        }
    }

    render_layer_group(
        renderer,
        state,
        &output,
        WlrLayer::Overlay,
        scale,
        &mut elements,
    );

    // Session lock surfaces cover everything, including overlay layers and
    // the cursor, while the session is locked.
    if state.locked {
        let full = Rectangle::<i32, Physical>::new(
            (0, 0).into(),
            (physical_size.w.max(1), physical_size.h.max(1)).into(),
        );
        elements.push(OutputElement::Solid(SolidColorRenderElement::new(
            Id::new(),
            full,
            ElementCommitCounter::default(),
            Color32F::new(0.0, 0.0, 0.0, 1.0),
            Kind::Unspecified,
        )));
        for (lock_surface, lock_output) in &state.lock_surfaces {
            if !lock_surface.alive() || state.output_id_for_wl(lock_output) != Some(output_id) {
                continue;
            }
            let els: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                render_elements_from_surface_tree(
                    renderer,
                    lock_surface.wl_surface(),
                    Point::<i32, Physical>::from((0, 0)),
                    scale,
                    1.0,
                    Kind::Unspecified,
                );
            elements.extend(els.into_iter().map(OutputElement::Surface));
        }
    }

    // The background stayed separate while blur backdrops borrowed it; prepend
    // it now that all foreground/blur elements are built so captures and the
    // final output include the wallpaper and background/bottom layers.
    let mut with_background = background;
    with_background.append(&mut elements);
    elements = with_background;

    // Captures that do not want the cursor composited are serviced before
    // the cursor/drag-icon are appended to the element list.
    let mut overlay_captures = Vec::new();
    if !state.pending_screencopies.is_empty() {
        let captures = std::mem::take(&mut state.pending_screencopies);
        let (mut matching, rest): (Vec<_>, Vec<_>) =
            captures.into_iter().partition(|c| c.output_id == output_id);
        state.pending_screencopies = rest;
        let (without_cursor, with_cursor): (Vec<_>, Vec<_>) =
            matching.drain(..).partition(|c| !c.overlay_cursor);
        if !without_cursor.is_empty() {
            process_screencopies(
                renderer,
                output_size,
                physical_size,
                &elements,
                scale,
                without_cursor,
            );
        }
        overlay_captures = with_cursor;
    }
    let mut ext_overlay_captures = Vec::new();
    if !state.pending_ext_captures.is_empty() {
        let captures = std::mem::take(&mut state.pending_ext_captures);
        let (mut matching, rest): (Vec<_>, Vec<_>) =
            captures.into_iter().partition(|c| c.output_id == output_id);
        state.pending_ext_captures = rest;
        let (without_cursor, with_cursor): (Vec<_>, Vec<_>) =
            matching.drain(..).partition(|c| !c.paint_cursors);
        if !without_cursor.is_empty() {
            process_ext_captures(
                renderer,
                output_size,
                physical_size,
                &elements,
                scale,
                without_cursor,
            );
        }
        ext_overlay_captures = with_cursor;
    }

    // Software cursor at the pointer location.
    let cursor_in_output = state.pointer_location.x >= origin_x as f64
        && state.pointer_location.x < (origin_x + output_size.w) as f64
        && state.pointer_location.y >= origin_y as f64
        && state.pointer_location.y < (origin_y + output_size.h) as f64;
    let cursor_loc = Point::<f64, Physical>::from((
        (state.pointer_location.x - origin_x as f64) * scale_val,
        (state.pointer_location.y - origin_y as f64) * scale_val,
    ));
    // Drag-and-drop icon follows the cursor above normal surfaces.
    if cursor_in_output && let Some(icon) = &state.dnd_icon {
        let els: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = render_elements_from_surface_tree(
            renderer,
            icon,
            cursor_loc.to_i32_round(),
            scale,
            1.0,
            Kind::Cursor,
        );
        elements.extend(els.into_iter().map(OutputElement::Surface));
    }
    match &state.cursor_status {
        _ if state.locked || !cursor_in_output => {}
        CursorStatus::Hidden => {}
        CursorStatus::Image(CursorImageStatus::Hidden) => {}
        CursorStatus::Image(CursorImageStatus::Surface(surface)) => {
            let els: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                render_elements_from_surface_tree(
                    renderer,
                    surface,
                    cursor_loc.to_i32_round(),
                    scale,
                    1.0,
                    Kind::Cursor,
                );
            elements.extend(els.into_iter().map(OutputElement::Surface));
        }
        _ => {
            if let Ok(el) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                cursor_loc,
                &state.cursor_buffer,
                None,
                None,
                Some(Size::from((11, 18))),
                Kind::Cursor,
            ) {
                elements.push(OutputElement::Memory(el));
            }
        }
    }

    if !overlay_captures.is_empty() {
        process_screencopies(
            renderer,
            output_size,
            physical_size,
            &elements,
            scale,
            overlay_captures,
        );
    }
    if !ext_overlay_captures.is_empty() {
        process_ext_captures(
            renderer,
            output_size,
            physical_size,
            &elements,
            scale,
            ext_overlay_captures,
        );
    }

    // Smithay's damage tracker expects render elements in front-to-back
    // order and draws them in reverse; we built the list back-to-front.
    elements.reverse();
    elements
}
