//! Real-hardware backend: libseat session, udev/DRM/KMS output with GBM +
//! GLES rendering, VRR, and libinput input. Single-GPU, single-output MVP
//! (the same single-output tiling assumption as the original compositor).

use crate::CalloopData;
use crate::render::{self, OutputElement};
use crate::state::AquaWM;
use smithay::backend::allocator::Fourcc;
use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
use smithay::backend::drm::compositor::FrameFlags;
use smithay::backend::drm::exporter::gbm::GbmFramebufferExporter;
use smithay::backend::drm::output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements};
use smithay::backend::drm::{DrmDevice, DrmDeviceFd, DrmEvent, DrmEventMetadata};
use smithay::backend::egl::{EGLContext, EGLDevice};
use smithay::backend::input::InputEvent;
use smithay::backend::libinput::{LibinputInputBackend, LibinputSessionInterface};
use smithay::backend::renderer::ImportDma;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::session::libseat::LibSeatSession;
use smithay::backend::session::{Event as SessionEvent, Session};
use smithay::backend::udev::{UdevBackend, UdevEvent};
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::calloop::EventLoop;
use smithay::reexports::drm::control::{Device as _, ModeFlags, ModeTypeFlags, connector, crtc};
use smithay::reexports::input::{DeviceCapability, Libinput};
use smithay::reexports::rustix::fs::OFlags;
use smithay::utils::{DeviceFd, IsAlive, Logical, Size, Transform};
use smithay::wayland::tablet_manager::{
    PadDescriptor, PadGroupDescriptor, TabletDescriptor, TabletSeatTrait,
};
use tracing::{error, info, warn};

type Allocator = GbmAllocator<DrmDeviceFd>;
type Exporter = GbmFramebufferExporter<DrmDeviceFd>;
type OutputManager = DrmOutputManager<Allocator, Exporter, (), DrmDeviceFd>;
type DrmOut = DrmOutput<Allocator, Exporter, (), DrmDeviceFd>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeInfo {
    pub width: i32,
    pub height: i32,
    pub refresh_mhz: i32,
    pub preferred: bool,
    pub interlaced: bool,
}

/// Fastest mode preference key: highest resolution, progressive over
/// interlaced, highest refresh, then driver-preferred as a tie-breaker.
fn mode_rank(mode: &ModeInfo) -> (i64, i32, i32, bool, i32, bool) {
    (
        mode.width as i64 * mode.height as i64,
        mode.width,
        mode.height,
        !mode.interlaced,
        mode.refresh_mhz,
        mode.preferred,
    )
}

/// Native mode: highest supported resolution and refresh rate.
fn native_mode_index(modes: &[ModeInfo]) -> usize {
    modes
        .iter()
        .enumerate()
        .max_by_key(|(_, mode)| mode_rank(mode))
        .map(|(idx, _)| idx)
        .unwrap_or(0)
}

/// Compute refresh rate in millihertz. The driver-provided `vrefresh` field is
/// an integer; derive the rate from the pixel clock and totals when possible
/// so fractional rates (59.94, 119.88, ...) and 144 Hz are distinguished.
fn mode_refresh_mhz(mode: &smithay::reexports::drm::control::Mode) -> i32 {
    let (_, _, htotal) = mode.hsync();
    let (_, _, vtotal) = mode.vsync();
    if htotal > 0 && vtotal > 0 {
        let hz = mode.clock() as f64 * 1_000_000.0 / (htotal as f64 * vtotal as f64);
        if hz.is_finite() && hz > 0.0 {
            return hz.round() as i32;
        }
    }
    (mode.vrefresh() as i32) * 1000
}

/// Choose a driver-listed mode for `connector` from the config's `outputs`
/// list (exact name wins, empty name is a wildcard). With no matching config
/// entry, AquaWM defaults to the monitor's native mode: highest supported
/// resolution and highest refresh rate. Omitted width/height keep that native
/// resolution; omitted refresh picks the highest refresh at that resolution.
/// Unknown configured modes fall back to native instead of synthesizing modes.
pub fn choose_mode_index(
    modes: &[ModeInfo],
    outputs: &[aquawm_core::config::OutputMode],
    connector: &str,
) -> usize {
    if modes.is_empty() {
        return 0;
    }
    let native_idx = native_mode_index(modes);
    let mut exact = None;
    let mut wildcard = None;
    for out in outputs {
        if out.name.is_empty() {
            if wildcard.is_none() {
                wildcard = Some(out);
            }
        } else if out.name == connector {
            exact = Some(out);
            break;
        }
    }
    let Some(cfg) = exact.or(wildcard) else {
        return native_idx;
    };
    let width = if cfg.width > 0 {
        cfg.width
    } else {
        modes[native_idx].width
    };
    let height = if cfg.height > 0 {
        cfg.height
    } else {
        modes[native_idx].height
    };
    let candidates: Vec<usize> = modes
        .iter()
        .enumerate()
        .filter(|(_, mode)| mode.width == width && mode.height == height)
        .map(|(idx, _)| idx)
        .collect();
    if candidates.is_empty() {
        return native_idx;
    }
    if cfg.refresh > 0.0 {
        let target = (cfg.refresh * 1000.0).round() as i32;
        if let Some((_, idx)) = candidates
            .iter()
            .filter_map(|&idx| {
                let mode = &modes[idx];
                let diff = (mode.refresh_mhz - target).abs();
                (diff <= 500).then_some((diff, idx))
            })
            .min_by_key(|&(diff, idx)| {
                let mode = &modes[idx];
                (diff, mode.interlaced, !mode.preferred)
            })
        {
            return idx;
        }
    }
    candidates
        .into_iter()
        .max_by_key(|&idx| {
            let mode = &modes[idx];
            (!mode.interlaced, mode.refresh_mhz, mode.preferred)
        })
        .unwrap_or(native_idx)
}

pub struct HardwareBackend {
    pub session: LibSeatSession,
    pub renderer: GlesRenderer,
    pub drm_output: DrmOut,
    pub manager: OutputManager,
    pub crtc: crtc::Handle,
    pub connector_name: String,
    pub drm_modes: Vec<smithay::reexports::drm::control::Mode>,
    pub mode_infos: Vec<ModeInfo>,
    pub applied_mode: ModeInfo,
    pub vrr: bool,
    pub paused: bool,
    pub fd: DrmDeviceFd,
}

fn connector_name(info: &connector::Info) -> String {
    format!("{:?}-{}", info.interface(), info.interface_id())
}

fn wl_mode_from_drm(mode: &smithay::reexports::drm::control::Mode) -> Mode {
    let (w, h) = mode.size();
    Mode {
        size: (w as i32, h as i32).into(),
        refresh: mode_refresh_mhz(mode),
    }
}

pub fn init_udev(
    event_loop: &mut EventLoop<CalloopData>,
    data: &mut CalloopData,
) -> Result<(), Box<dyn std::error::Error>> {
    let (mut session, notifier) = LibSeatSession::new()?;
    let seat = session.seat();

    let udev_backend = UdevBackend::new(&seat)?;
    let mut libinput_context =
        Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(session.clone().into());
    libinput_context
        .udev_assign_seat(&seat)
        .map_err(|e| format!("failed to assign libinput seat: {e:?}"))?;
    let libinput_backend = LibinputInputBackend::new(libinput_context.clone());

    let mut pad_context =
        Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(session.clone().into());
    pad_context
        .udev_assign_seat(&seat)
        .map_err(|e| format!("failed to assign pad libinput seat: {e:?}"))?;
    let pad_input = crate::pad_input::PadInput::new(pad_context.clone());
    event_loop
        .handle()
        .insert_source(pad_input, |event, _, data: &mut CalloopData| {
            use crate::pad_input::PadEvent;
            let Some(pad) = data.tablet_pad.clone() else {
                return;
            };
            match event {
                PadEvent::Button {
                    time,
                    button,
                    state,
                } => {
                    pad.button(time, button, state);
                }
                PadEvent::Ring {
                    time,
                    ring,
                    position,
                } => {
                    pad.ring(time, ring, position);
                }
                PadEvent::RingStop { time, ring } => pad.ring_stop(time, ring),
                PadEvent::Strip {
                    time,
                    strip,
                    position,
                } => {
                    pad.strip(time, strip, position);
                }
                PadEvent::StripStop { time, strip } => pad.strip_stop(time, strip),
                PadEvent::ModeSwitch { time, group, mode } => {
                    let serial = smithay::utils::SERIAL_COUNTER.next_serial();
                    pad.mode_switch(time, serial, group, mode);
                }
            }
        })?;

    event_loop.handle().insert_source(
        libinput_backend,
        |mut event, _, data: &mut CalloopData| {
            if let InputEvent::DeviceAdded { device } = &mut event {
                if device.has_capability(DeviceCapability::Keyboard)
                    && let Some(led_state) = data.seat.get_keyboard().map(|k| k.led_state())
                {
                    device.led_update(led_state.into());
                }
                if device.has_capability(DeviceCapability::TabletTool) {
                    let desc = TabletDescriptor::from(&*device);
                    let tablet_seat = data.seat.tablet_seat();
                    let handle =
                        tablet_seat.add_tablet::<crate::state::AquaWM>(&data.display_handle, &desc);
                    data.tablet_handle = Some(handle);
                }
                if device.has_capability(DeviceCapability::TabletPad) {
                    let buttons = device.tablet_pad_number_of_buttons().max(0) as u32;
                    let rings = device.tablet_pad_number_of_rings().max(0) as u32;
                    let strips = device.tablet_pad_number_of_strips().max(0) as u32;
                    let groups_n = device.tablet_pad_number_of_mode_groups().max(0) as u32;
                    let mut groups = Vec::new();
                    for gi in 0..groups_n.max(1) {
                        let mut gd = PadGroupDescriptor {
                            buttons: Vec::new(),
                            rings: Vec::new(),
                            strips: Vec::new(),
                            modes: 1,
                        };
                        if let Some(group) = device.tablet_pad_mode_group(gi) {
                            gd.modes = group.number_of_modes().max(1);
                            for b in 0..buttons {
                                if group.has_button(b) {
                                    gd.buttons.push(b);
                                }
                            }
                            for r in 0..rings {
                                if group.has_ring(r) {
                                    gd.rings.push(r);
                                }
                            }
                            for s in 0..strips {
                                if group.has_strip(s) {
                                    gd.strips.push(s);
                                }
                            }
                        }
                        groups.push(gd);
                    }
                    let desc = PadDescriptor {
                        syspath: Some(std::path::PathBuf::from(device.sysname())),
                        buttons,
                        groups,
                    };
                    let tablet_seat = data.seat.tablet_seat();
                    let handle =
                        tablet_seat.add_pad::<crate::state::AquaWM>(&data.display_handle, &desc);
                    data.tablet_pad = Some(handle);
                    data.tablet_pad_descriptor = Some(desc);
                    let focus = data.seat.get_keyboard().and_then(|k| k.current_focus());
                    if let (Some(pad), Some(tablet)) = (&data.tablet_pad, &data.tablet_handle) {
                        pad.set_focus(focus, tablet);
                    }
                }
            }
            data.process_input_event(event);
            data.request_redraw();
        },
    )?;

    let mut libinput_for_notifier = libinput_context.clone();
    let mut pad_libinput_for_notifier = pad_context;
    event_loop.handle().insert_source(
        notifier,
        move |event, _, data: &mut CalloopData| match event {
            SessionEvent::PauseSession => {
                libinput_for_notifier.suspend();
                pad_libinput_for_notifier.suspend();
                if let Some(hw) = data.hardware.as_mut() {
                    hw.paused = true;
                    hw.manager.pause();
                }
            }
            SessionEvent::ActivateSession => {
                let _ = libinput_for_notifier.resume();
                let _ = pad_libinput_for_notifier.resume();
                let reactivate = if let Some(hw) = data.hardware.as_mut() {
                    hw.paused = false;
                    let result = hw.manager.activate(true);
                    hw.drm_output.reset_buffers();
                    Some(result)
                } else {
                    None
                };
                if let Some(Err(e)) = reactivate {
                    warn!("DRM session reactivation failed: {e}");
                }
                apply_gamma(data);
                render_hardware(data);
            }
        },
    )?;

    let mut devices: Vec<(u64, std::path::PathBuf)> = udev_backend
        .device_list()
        .map(|(id, path)| (id, path.to_path_buf()))
        .collect();
    devices.sort_by_key(|(_, path)| path.clone());

    event_loop.handle().insert_source(
        udev_backend,
        |event, _, data: &mut CalloopData| match event {
            UdevEvent::Added { path, .. } => {
                let _ = data;
                info!(
                    "DRM device hotplug {} ignored (single-output MVP; restart to apply)",
                    path.display()
                );
            }
            UdevEvent::Removed { .. } => {
                warn!("DRM device removed; keeping last frame");
            }
            UdevEvent::Changed { .. } => {}
        },
    )?;

    let mut added = false;
    for (_, path) in devices {
        match create_and_store_hardware(event_loop, data, &mut session, &path) {
            Ok(()) => {
                added = true;
                break;
            }
            Err(e) => warn!("DRM device {} failed: {e}", path.display()),
        }
    }
    if !added {
        return Err("no usable DRM/GPU device found".into());
    }
    sync_output_mode(data);
    render_hardware(data);
    Ok(())
}

fn create_and_store_hardware(
    event_loop: &mut EventLoop<CalloopData>,
    data: &mut CalloopData,
    session: &mut LibSeatSession,
    path: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let fd_owned = session.open(
        path,
        OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
    )?;
    let fd = DrmDeviceFd::new(DeviceFd::from(fd_owned));
    let (drm, notifier) = DrmDevice::new(fd.clone(), true)?;
    let gamma_fd = fd.clone();

    // Pick the first connected connector with modes and the first CRTC.
    let resources = drm.resource_handles()?;
    let connector_handles = resources.connectors().to_vec();
    let mut chosen: Option<(connector::Handle, connector::Info)> = None;
    for handle in connector_handles {
        let info = drm.get_connector(handle, true)?;
        if info.state() == connector::State::Connected && !info.modes().is_empty() {
            chosen = Some((handle, info));
            break;
        }
    }
    let Some((connector_handle, connector_info)) = chosen else {
        return Err("no connected connector with modes".into());
    };
    let crtc = *resources.crtcs().first().ok_or("no CRTC available")?;
    let gamma_size = fd
        .get_crtc(crtc)
        .map(|info| info.gamma_length())
        .unwrap_or(0);
    if gamma_size > 0 {
        data.gamma_size = gamma_size;
    }
    let name = connector_name(&connector_info);
    let mode_list = connector_info.modes().to_vec();
    let mode_infos: Vec<ModeInfo> = mode_list
        .iter()
        .map(|m| {
            let (w, h) = m.size();
            ModeInfo {
                width: w as i32,
                height: h as i32,
                refresh_mhz: mode_refresh_mhz(m),
                preferred: m.mode_type().contains(ModeTypeFlags::PREFERRED),
                interlaced: m.flags().contains(ModeFlags::INTERLACE),
            }
        })
        .collect();
    let mode_id = choose_mode_index(&mode_infos, &data.config.outputs, &name);
    let drm_mode = mode_list[mode_id];
    let wl_mode = wl_mode_from_drm(&drm_mode);
    let planes = drm.planes(&crtc).ok();

    let gbm = GbmDevice::new(fd)?;
    let egl_display = aquawm_egl::new_egl_display(gbm.clone())?;
    let egl_device = EGLDevice::device_for_display(&egl_display)?;
    if egl_device.is_software() {
        return Err("software EGL device".into());
    }
    let render_node = egl_device.try_get_render_node().ok().flatten();
    let dmabuf_device = render_node.as_ref().map(|node| node.dev_id());
    let context = EGLContext::new(&egl_display)?;
    let mut renderer = aquawm_egl::new_gles_renderer(context)?;
    let render_format_set = renderer.egl_context().dmabuf_render_formats().clone();
    data.enable_dmabuf(renderer.dmabuf_formats(), render_format_set, dmabuf_device);
    let render_formats: Vec<_> = renderer
        .egl_context()
        .dmabuf_render_formats()
        .iter()
        .copied()
        .collect();
    let allocator = GbmAllocator::new(
        gbm.clone(),
        GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
    );
    let exporter = GbmFramebufferExporter::new(gbm.clone(), render_node);
    let mut manager = DrmOutputManager::new(
        drm,
        allocator,
        exporter,
        Some(gbm),
        [Fourcc::Abgr8888, Fourcc::Argb8888],
        render_formats,
    );

    let (phys_w, phys_h) = connector_info.size().unwrap_or((0, 0));
    let output = Output::new(
        name.clone(),
        PhysicalProperties {
            size: (phys_w as i32, phys_h as i32).into(),
            subpixel: Subpixel::Unknown,
            make: "DRM".into(),
            model: "Display".into(),
        },
    );
    let _global = output.create_global::<AquaWM>(&data.display_handle);
    output.set_preferred(wl_mode);
    let initial_scale = data.config.output_scale(&name) as f64;
    output.change_current_state(
        Some(wl_mode),
        Some(Transform::Normal),
        Some(Scale::Fractional(initial_scale)),
        Some((0, 0).into()),
    );

    let drm_output = manager.initialize_output::<GlesRenderer, OutputElement>(
        crtc,
        drm_mode,
        &[connector_handle],
        &output,
        planes,
        &mut renderer,
        &DrmOutputRenderElements::default(),
    )?;

    let old_output = std::mem::replace(&mut data.output, output.clone());
    data.space.unmap_output(&old_output);
    data.space.map_output(&output, (0, 0));
    data.sync_output_scale();
    data.arrange();

    let applied_mode = mode_infos[mode_id];
    data.hardware = Some(HardwareBackend {
        session: session.clone(),
        renderer,
        drm_output,
        manager,
        crtc,
        connector_name: name,
        drm_modes: mode_list,
        mode_infos,
        applied_mode,
        vrr: false,
        paused: false,
        fd: gamma_fd,
    });

    let handle = event_loop.handle();
    handle.insert_source(
        notifier,
        move |event, _metadata: &mut Option<DrmEventMetadata>, data: &mut CalloopData| match event {
            DrmEvent::VBlank(vblank_crtc) => {
                let matches = data
                    .hardware
                    .as_ref()
                    .map(|hw| hw.crtc == vblank_crtc && !hw.paused)
                    .unwrap_or(false);
                if matches {
                    if let Some(hw) = data.hardware.as_mut() {
                        let _ = hw.drm_output.frame_submitted();
                    }
                    render_hardware(data);
                }
            }
            DrmEvent::Error(err) => error!("DRM event error: {err}"),
        },
    )?;
    Ok(())
}

/// Apply configured fixed output modes from `config.outputs` to the DRM
/// output. Called at startup and after a configuration snapshot is applied.
pub fn sync_output_mode(data: &mut CalloopData) {
    let Some(hw) = data.hardware.as_mut() else {
        return;
    };
    if hw.paused || hw.mode_infos.is_empty() {
        return;
    }
    let idx = choose_mode_index(&hw.mode_infos, &data.config.outputs, &hw.connector_name);
    let desired = hw.mode_infos[idx];
    if desired == hw.applied_mode {
        return;
    }
    let Some(mode) = hw.drm_modes.get(idx).copied() else {
        return;
    };
    let result = hw.drm_output.use_mode(
        mode,
        &mut hw.renderer,
        &DrmOutputRenderElements::<GlesRenderer, OutputElement>::default(),
    );
    match result {
        Ok(()) => {
            hw.applied_mode = desired;
            let wl_mode = wl_mode_from_drm(&mode);
            info!(
                "output {}: applied mode {}x{}@{} mHz",
                hw.connector_name, desired.width, desired.height, desired.refresh_mhz
            );
            let scale = data.config.output_scale(&hw.connector_name) as f64;
            data.output.change_current_state(
                Some(wl_mode),
                Some(Transform::Normal),
                Some(Scale::Fractional(scale)),
                None,
            );
            data.shaders.rounded = None;
            data.shaders.blur_down = None;
            data.shaders.blur_up = None;
            data.shaders.border = None;
            data.shaders.shadow = None;
            smithay::desktop::layer_map_for_output(&data.output).arrange();
            data.arrange();
            if data.gamma_lut.is_some() {
                data.gamma_dirty = true;
            }
        }
        Err(e) => {
            warn!(
                "output {}: mode {}x{}@{} mHz rejected: {e}",
                hw.connector_name, desired.width, desired.height, desired.refresh_mhz
            );
        }
    }
}

/// Apply the pending gamma LUT to the DRM CRTC if it changed.
pub(crate) fn apply_gamma(data: &mut CalloopData) {
    let Some(lut) = data.gamma_lut.clone() else {
        // Reset to a linear ramp when the control was destroyed.
        if data.gamma_dirty {
            data.gamma_dirty = false;
            if let Some(hw) = data.hardware.as_mut()
                && !hw.paused
                && let Ok(info) = hw.fd.get_crtc(hw.crtc)
            {
                let len = info.gamma_length() as usize;
                if len > 0 {
                    let linear: Vec<u16> = (0..len)
                        .map(|i| ((i as u64 * 65535) / (len as u64 - 1).max(1)) as u16)
                        .collect();
                    let _ = hw.fd.set_gamma(hw.crtc, &linear, &linear, &linear);
                }
            }
        }
        return;
    };
    if !data.gamma_dirty {
        return;
    }
    data.gamma_dirty = false;
    let Some(hw) = data.hardware.as_mut() else {
        return;
    };
    if hw.paused {
        return;
    }
    let len = match hw.fd.get_crtc(hw.crtc) {
        Ok(info) => info.gamma_length() as usize,
        Err(e) => {
            warn!("gamma: cannot query CRTC: {e}");
            return;
        }
    };
    if len == 0 || lut.red.len() != len || lut.green.len() != len || lut.blue.len() != len {
        warn!("gamma: table size mismatch (hardware {len})");
        return;
    }
    if let Err(e) = hw.fd.set_gamma(hw.crtc, &lut.red, &lut.green, &lut.blue) {
        warn!("gamma: set_gamma failed: {e}");
    }
}

pub(crate) fn render_hardware(data: &mut CalloopData) {
    let Some(mut hw) = data.hardware.take() else {
        return;
    };
    if hw.paused {
        data.hardware = Some(hw);
        return;
    }
    let needs_animation_tick = render_hardware_inner(&mut hw, data);
    data.hardware = Some(hw);
    if needs_animation_tick && data.has_running_animations() {
        data.request_redraw_after(std::time::Duration::from_millis(16));
    }
}

fn render_hardware_inner(hw: &mut HardwareBackend, state: &mut AquaWM) -> bool {
    state.tick_animations();
    state.ensure_wallpaper();
    let Some(mode) = state.output.current_mode() else {
        return false;
    };
    let logical_size: Size<i32, Logical> = state
        .space
        .output_geometry(&state.output)
        .map(|geo| geo.size)
        .unwrap_or_else(|| (mode.size.w, mode.size.h).into());
    state.ensure_warnbar(logical_size.w);

    // VRR: 0 off, 1 always, 2 fullscreen-only. Only commit on intent changes.
    let vrr_want = match state.config.vrr {
        1 => true,
        2 => state
            .views
            .iter()
            .any(|v| v.fullscreen && v.workspace == state.active_workspace && v.window.alive()),
        _ => false,
    };
    if vrr_want != hw.vrr {
        let result = hw
            .drm_output
            .with_compositor(|compositor| compositor.use_vrr(vrr_want));
        match result {
            Ok(()) => {
                hw.vrr = vrr_want;
                state.vrr_active = vrr_want;
            }
            Err(e) => warn!("DRM VRR toggle failed: {e}"),
        }
    }

    let mut needs_animation_tick = false;
    let rendered = {
        let elements = render::build_output_elements(&mut hw.renderer, state, logical_size);
        match hw.drm_output.render_frame(
            &mut hw.renderer,
            &elements,
            [0.055, 0.065, 0.09, 1.0],
            FrameFlags::DEFAULT,
        ) {
            Ok(result) => {
                let is_empty = result.is_empty;
                drop(result);
                if !is_empty {
                    if let Err(e) = hw.drm_output.queue_frame(()) {
                        warn!("DRM queue_frame failed: {e}");
                    }
                } else {
                    // Smithay does not schedule a VBlank for an empty frame;
                    // if an animation is still running, tick it ourselves.
                    needs_animation_tick = true;
                }
                true
            }
            Err(e) => {
                warn!("DRM render_frame failed: {e}");
                false
            }
        }
    };
    if rendered {
        let elapsed = state.start_time.elapsed();
        let output = state.output.clone();
        state.space.elements().for_each(|window| {
            window.send_frame(&output, elapsed, Some(std::time::Duration::ZERO), |_, _| {
                Some(output.clone())
            })
        });
        {
            let map = smithay::desktop::layer_map_for_output(&output);
            for layer in map.layers() {
                layer.send_frame(&output, elapsed, Some(std::time::Duration::ZERO), |_, _| {
                    Some(output.clone())
                });
            }
        }
        state.space.refresh();
        state.popups.cleanup();
        state.present_presentation_feedback();
        let _ = state.display_handle.flush_clients();
    }
    needs_animation_tick
}

#[cfg(test)]
mod tests {
    use super::*;
    use aquawm_core::config::OutputMode;

    #[test]
    fn mode_choice_prefers_native_and_honors_config() {
        let modes = [
            ModeInfo {
                width: 1920,
                height: 1080,
                refresh_mhz: 60_000,
                preferred: true,
                interlaced: false,
            },
            ModeInfo {
                width: 2560,
                height: 1440,
                refresh_mhz: 60_000,
                preferred: false,
                interlaced: false,
            },
            ModeInfo {
                width: 2560,
                height: 1440,
                refresh_mhz: 144_000,
                preferred: false,
                interlaced: false,
            },
        ];
        // No config -> native (highest resolution, highest refresh).
        assert_eq!(choose_mode_index(&modes, &[], "DP-1"), 2);
        // Exact connector match with resolution + refresh.
        let cfg = [OutputMode {
            name: "DP-1".into(),
            width: 1920,
            height: 1080,
            refresh: 60.0,
            scale: 0.0,
        }];
        assert_eq!(choose_mode_index(&modes, &cfg, "DP-1"), 0);
        // Omitted refresh picks the highest refresh at that resolution.
        let cfg = [OutputMode {
            name: "DP-1".into(),
            width: 2560,
            height: 1440,
            refresh: 0.0,
            scale: 0.0,
        }];
        assert_eq!(choose_mode_index(&modes, &cfg, "DP-1"), 2);
        // Zero width/height/refresh keeps native mode.
        let cfg = [OutputMode {
            name: "DP-1".into(),
            width: 0,
            height: 0,
            refresh: 0.0,
            scale: 0.0,
        }];
        assert_eq!(choose_mode_index(&modes, &cfg, "DP-1"), 2);
        // Wildcard applies when no exact connector entry exists.
        let cfg = [OutputMode {
            name: "".into(),
            width: 2560,
            height: 1440,
            refresh: 143.9,
            scale: 0.0,
        }];
        assert_eq!(choose_mode_index(&modes, &cfg, "HDMI-A-1"), 2);
        // Exact match wins over wildcard regardless of order.
        let cfg = [
            OutputMode {
                name: "".into(),
                width: 2560,
                height: 1440,
                refresh: 144.0,
                scale: 0.0,
            },
            OutputMode {
                name: "DP-1".into(),
                width: 1920,
                height: 1080,
                refresh: 60.0,
                scale: 0.0,
            },
        ];
        assert_eq!(choose_mode_index(&modes, &cfg, "DP-1"), 0);
        // Unknown/tiny mode falls back to native instead of synthesizing.
        let cfg = [OutputMode {
            name: "DP-1".into(),
            width: 800,
            height: 600,
            refresh: 60.0,
            scale: 0.0,
        }];
        assert_eq!(choose_mode_index(&modes, &cfg, "DP-1"), 2);
    }

    #[test]
    fn native_mode_prefers_progressive_and_highest_refresh() {
        let modes = [
            ModeInfo {
                width: 1920,
                height: 1080,
                refresh_mhz: 60_000,
                preferred: true,
                interlaced: false,
            },
            ModeInfo {
                width: 1920,
                height: 1080,
                refresh_mhz: 144_000,
                preferred: false,
                interlaced: false,
            },
            ModeInfo {
                width: 1920,
                height: 1080,
                refresh_mhz: 240_000,
                preferred: false,
                interlaced: true,
            },
        ];
        assert_eq!(choose_mode_index(&modes, &[], "DP-1"), 1);
    }
}
