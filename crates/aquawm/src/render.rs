//! Output rendering: ordered render elements for wallpaper, layer-shell
//! surfaces, windows, decorations, warning bar, and cursor.

use crate::state::{AquaWM, CursorStatus};
use smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement;
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::surface::{
    WaylandSurfaceRenderElement, render_elements_from_surface_tree,
};
use smithay::backend::renderer::element::{Kind, render_elements};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::utils::CommitCounter;
use smithay::backend::renderer::{ImportAll, ImportMem};
use smithay::desktop::{LayerSurface as DesktopLayerSurface, layer_map_for_output};
use smithay::input::pointer::CursorImageStatus;
use smithay::utils::{IsAlive, Logical, Physical, Point, Rectangle, Scale, Size};
use smithay::wayland::shell::wlr_layer::Layer as WlrLayer;

render_elements! {
    pub OutputElement<R> where R: ImportAll + ImportMem;
    Surface=WaylandSurfaceRenderElement<R>,
    Memory=MemoryRenderBufferRenderElement<R>,
    Solid=SolidColorRenderElement,
}

impl<R: ImportAll + ImportMem> std::fmt::Debug for OutputElement<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Surface(arg0) => f.debug_tuple("Surface").field(arg0).finish(),
            Self::Memory(arg0) => f.debug_tuple("Memory").field(arg0).finish(),
            Self::Solid(arg0) => f.debug_tuple("Solid").field(arg0).finish(),
            Self::_GenericCatcher(arg0) => f.debug_tuple("_GenericCatcher").field(arg0).finish(),
        }
    }
}

fn layer_entries(
    state: &AquaWM,
    layer: WlrLayer,
) -> Vec<(DesktopLayerSurface, Rectangle<i32, Logical>)> {
    let map = layer_map_for_output(&state.output);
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
    layer: WlrLayer,
    scale: impl Into<Scale<f64>> + Copy,
    elements: &mut Vec<OutputElement<GlesRenderer>>,
) {
    for (layer_surface, geo) in layer_entries(state, layer) {
        let loc = geo.loc.to_physical_precise_round(scale);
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

/// Build the full ordered element list for the current output frame.
pub fn build_output_elements(
    renderer: &mut GlesRenderer,
    state: &AquaWM,
    output_size: Size<i32, Logical>,
) -> Vec<OutputElement<GlesRenderer>> {
    let mut elements: Vec<OutputElement<GlesRenderer>> = Vec::new();
    let scale_val = state.output.current_scale().fractional_scale();
    let scale = Scale::from(scale_val);

    // Wallpaper: cover-fit crop from the decoded image.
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
            elements.push(OutputElement::Memory(el));
        }
    }

    render_layer_group(renderer, state, WlrLayer::Background, scale, &mut elements);
    render_layer_group(renderer, state, WlrLayer::Bottom, scale, &mut elements);

    // Soft drop shadows behind floating windows.
    let shadow = &state.config.decorations.shadow;
    if shadow.enabled && shadow.size > 0 {
        let spread = shadow.size / 2;
        let alpha = (shadow.opacity * 0.55).clamp(0.0, 1.0);
        let color = smithay::backend::renderer::Color32F::new(
            shadow.color.r as f32 / 255.0,
            shadow.color.g as f32 / 255.0,
            shadow.color.b as f32 / 255.0,
            shadow.color.a as f32 / 255.0 * alpha,
        );
        for view in &state.views {
            if view.workspace != state.active_workspace
                || !view.window.alive()
                || !view.floating
                || view.fullscreen
            {
                continue;
            }
            let rect = Rectangle::<i32, Physical>::new(
                (view.x - spread, view.y + spread / 2).into(),
                (view.w + spread * 2, view.h + spread).into(),
            );
            elements.push(OutputElement::Solid(SolidColorRenderElement::new(
                smithay::backend::renderer::element::Id::new(),
                rect,
                CommitCounter::default(),
                color,
                Kind::Unspecified,
            )));
        }
    }

    // Windows from the space (tiled + floating, active workspace only).
    let region = Rectangle::new((0, 0).into(), output_size);
    let opacity = state.config.effects.window_opacity.clamp(0.1, 1.0);
    let windows: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = state
        .space
        .render_elements_for_region(renderer, &region, scale, opacity);
    elements.extend(windows.into_iter().map(OutputElement::Surface));

    // Window borders (active/inactive focus ring).
    let deco = &state.config.decorations;
    if deco.border_width > 0 {
        for view in &state.views {
            if view.workspace != state.active_workspace || !view.window.alive() {
                continue;
            }
            let color = if state.focused == Some(view.id) {
                deco.active_border
            } else {
                deco.inactive_border
            };
            let c = smithay::backend::renderer::Color32F::new(
                color.r as f32 / 255.0,
                color.g as f32 / 255.0,
                color.b as f32 / 255.0,
                color.a as f32 / 255.0,
            );
            let bw = deco.border_width;
            let (x, y, w, h) = (view.x, view.y, view.w, view.h);
            let strips = [
                Rectangle::<i32, Physical>::new((x, y).into(), (w, bw).into()),
                Rectangle::<i32, Physical>::new((x, y + h - bw).into(), (w, bw).into()),
                Rectangle::<i32, Physical>::new((x, y).into(), (bw, h).into()),
                Rectangle::<i32, Physical>::new((x + w - bw, y).into(), (bw, h).into()),
            ];
            for (i, strip) in strips.into_iter().enumerate() {
                let id = smithay::backend::renderer::element::Id::new();
                let _ = i;
                elements.push(OutputElement::Solid(SolidColorRenderElement::new(
                    id,
                    strip,
                    CommitCounter::default(),
                    c,
                    Kind::Unspecified,
                )));
            }
        }
    }

    render_layer_group(renderer, state, WlrLayer::Top, scale, &mut elements);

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

    render_layer_group(renderer, state, WlrLayer::Overlay, scale, &mut elements);

    // Software cursor at the pointer location.
    let cursor_loc = Point::<f64, Physical>::from((
        state.pointer_location.x * scale_val,
        state.pointer_location.y * scale_val,
    ));
    match &state.cursor_status {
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
                None,
                Kind::Cursor,
            ) {
                elements.push(OutputElement::Memory(el));
            }
        }
    }

    elements
}
