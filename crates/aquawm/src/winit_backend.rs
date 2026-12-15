//! Nested winit/GLES backend: event loop source and rendering.

use crate::CalloopData;
use crate::render;
use smithay::backend::egl::EGLDevice;
use smithay::backend::renderer::ImportDma;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::winit::{self, WinitEvent};
use smithay::desktop::layer_map_for_output;
use smithay::output::Mode;
use smithay::reexports::calloop::EventLoop;
use smithay::reexports::winit::dpi::LogicalSize;
use smithay::reexports::winit::window::Window as WinitWindow;
use smithay::utils::{IsAlive, Logical, Rectangle, Size, Transform};
use std::time::Duration;
use tracing::warn;

pub fn init_winit(
    event_loop: &mut EventLoop<CalloopData>,
    data: &mut CalloopData,
) -> Result<(), Box<dyn std::error::Error>> {
    let attributes = WinitWindow::default_attributes()
        .with_title("aquawm")
        .with_inner_size(LogicalSize::new(1280.0, 800.0))
        .with_visible(true);
    let (mut backend, winit) = winit::init_from_attributes::<GlesRenderer>(attributes)?;
    let dmabuf_formats = backend.renderer().dmabuf_formats();
    let dmabuf_render_formats = backend
        .renderer()
        .egl_context()
        .dmabuf_render_formats()
        .clone();
    let dmabuf_device = EGLDevice::device_for_display(backend.renderer().egl_context().display())
        .ok()
        .and_then(|device| device.try_get_render_node().ok().flatten())
        .map(|node| node.dev_id());
    data.enable_dmabuf(dmabuf_formats, dmabuf_render_formats, dmabuf_device);
    let state = &mut *data;

    let mode = Mode {
        size: backend.window_size(),
        refresh: 60_000,
    };
    let output = state
        .outputs
        .first()
        .map(|entry| entry.output.clone())
        .ok_or("no initial output")?;
    if let Some(entry) = state.outputs.first_mut() {
        entry.is_placeholder = false;
    }
    let _global = output.create_global::<crate::state::AquaWM>(&state.display_handle);
    output.set_preferred(mode);
    // The winit/EGL window surface presents with an inverted Y axis; the
    // output transform compensates so logical compositor coordinates render
    // upright (same convention as Smithay's anvil/smallvil winit backends).
    output.change_current_state(Some(mode), Some(Transform::Flipped180), None, None);
    state.sync_all_output_scales();
    state.space.map_output(&output, (0, 0));
    state.arrange();
    let mut damage_tracker = OutputDamageTracker::from_output(&output);

    event_loop
        .handle()
        .insert_source(winit, move |event, _, data: &mut CalloopData| {
            let state = &mut *data;
            match event {
                WinitEvent::Resized { size, .. } => {
                    let mode = Mode {
                        size,
                        refresh: 60_000,
                    };
                    output.change_current_state(Some(mode), None, None, None);
                    layer_map_for_output(&output).arrange();
                    state.arrange();
                    state.space.refresh();
                    backend.window().request_redraw();
                }
                WinitEvent::Input(event) => state.process_input_event(event),
                WinitEvent::Redraw => {
                    let window_size = backend.window_size();
                    let damage = Rectangle::from_size(window_size);
                    let logical_size: Size<i32, Logical> = state
                        .space
                        .output_geometry(&output)
                        .map(|geo| geo.size)
                        .unwrap_or_else(|| (window_size.w, window_size.h).into());
                    state.tick_animations();
                    state.ensure_wallpaper();
                    state.ensure_warnbar(logical_size.w);
                    {
                        let (renderer, mut framebuffer) = match backend.bind() {
                            Ok(v) => v,
                            Err(e) => {
                                warn!("winit backend bind failed: {e}");
                                return;
                            }
                        };
                        let elements =
                            render::build_output_elements(renderer, state, 0, logical_size);
                        if let Err(e) = damage_tracker.render_output(
                            renderer,
                            &mut framebuffer,
                            0,
                            &elements,
                            [0.055, 0.065, 0.09, 1.0],
                        ) {
                            warn!("render_output failed: {e}");
                        }
                    }
                    if let Err(e) = backend.submit(Some(&[damage])) {
                        warn!("winit backend submit failed: {e}");
                    }
                    state.present_presentation_feedback_for(0);

                    let elapsed = state.start_time.elapsed();
                    let output_id = state.outputs.first().map(|entry| entry.id).unwrap_or(0);
                    for view in state
                        .views
                        .iter()
                        .filter(|view| view.output == output_id && view.window.alive())
                    {
                        view.window
                            .send_frame(&output, elapsed, Some(Duration::ZERO), |_, _| {
                                Some(output.clone())
                            });
                    }
                    {
                        let map = layer_map_for_output(&output);
                        for layer in map.layers() {
                            layer.send_frame(&output, elapsed, Some(Duration::ZERO), |_, _| {
                                Some(output.clone())
                            });
                        }
                    }
                    state.space.refresh();
                    state.popups.cleanup();
                    let _ = state.display_handle.flush_clients();
                    backend.window().request_redraw();
                }
                WinitEvent::CloseRequested => {
                    state.loop_signal.stop();
                }
                WinitEvent::Focus(_) => {}
            }
        })?;
    Ok(())
}
