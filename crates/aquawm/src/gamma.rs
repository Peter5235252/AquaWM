//! `zwlr_gamma_control_manager_v1` implementation.
//!
//! Parses gamma ramps from the client-provided fd into `u16` tables, stores
//! them on the compositor state, and flags the DRM backend to apply them on
//! the next dispatch iteration. On winit (no DRM) the table is accepted but
//! has no visible effect; on DRM it is written via `Device::set_gamma`.

use crate::state::{AquaWM, GammaLut};
use smithay::reexports::wayland_protocols_wlr::gamma_control::v1::server::{
    zwlr_gamma_control_manager_v1::{self, ZwlrGammaControlManagerV1},
    zwlr_gamma_control_v1::{self, ZwlrGammaControlV1},
};
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, backend::GlobalId,
    protocol::wl_output::WlOutput,
};
use std::io::Read;
use std::os::unix::io::OwnedFd;

pub struct GammaControlManagerState {
    #[allow(dead_code)]
    global: GlobalId,
}

impl GammaControlManagerState {
    pub fn new(dh: &DisplayHandle) -> Self {
        let global = dh.create_global::<AquaWM, ZwlrGammaControlManagerV1, _>(1, ());
        Self { global }
    }
}

impl GlobalDispatch<ZwlrGammaControlManagerV1, (), AquaWM> for GammaControlManagerState {
    fn bind(
        _state: &mut AquaWM,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrGammaControlManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, AquaWM>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<ZwlrGammaControlManagerV1, (), AquaWM> for GammaControlManagerState {
    fn request(
        state: &mut AquaWM,
        _client: &Client,
        _manager: &ZwlrGammaControlManagerV1,
        request: zwlr_gamma_control_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, AquaWM>,
    ) {
        match request {
            zwlr_gamma_control_manager_v1::Request::GetGammaControl {
                id,
                output: _output,
            } => {
                // Only one control per (single) output. Notify the previous
                // owner that its object is no longer valid.
                if let Some(previous) = state.gamma_control.take()
                    && previous.is_alive()
                {
                    previous.failed();
                }
                let control = data_init.init(id, ());
                state.gamma_control = Some(control.clone());
                control.gamma_size(state.gamma_size);
            }
            zwlr_gamma_control_manager_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<ZwlrGammaControlV1, (), AquaWM> for GammaControlManagerState {
    fn request(
        state: &mut AquaWM,
        _client: &Client,
        resource: &ZwlrGammaControlV1,
        request: zwlr_gamma_control_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, AquaWM>,
    ) {
        match request {
            zwlr_gamma_control_v1::Request::SetGamma { fd } => {
                let size = state.gamma_size as usize;
                match read_gamma(fd, size) {
                    Ok(lut) => {
                        state.gamma_lut = Some(lut);
                        state.gamma_dirty = true;
                    }
                    Err(e) => {
                        tracing::debug!(%e, "invalid gamma table");
                        resource.failed();
                    }
                }
            }
            zwlr_gamma_control_v1::Request::Destroy
                if state
                    .gamma_control
                    .as_ref()
                    .map(|c| c.id() == resource.id())
                    .unwrap_or(false) =>
            {
                state.gamma_control = None;
                state.gamma_lut = None;
                state.gamma_dirty = true;
            }
            _ => {}
        }
    }
}

fn read_gamma(fd: OwnedFd, size: usize) -> Result<GammaLut, String> {
    if size == 0 {
        return Err("output has no gamma table".into());
    }
    let mut file = std::fs::File::from(fd);
    let mut bytes = Vec::with_capacity(size * 6);
    file.read_to_end(&mut bytes)
        .map_err(|e| format!("failed to read gamma fd: {e}"))?;
    if bytes.len() != size * 3 * 2 {
        return Err(format!(
            "expected {} bytes, got {}",
            size * 3 * 2,
            bytes.len()
        ));
    }
    let parse = |chunk: &[u8]| -> Vec<u16> {
        chunk
            .chunks_exact(2)
            .map(|pair| u16::from_ne_bytes([pair[0], pair[1]]))
            .collect()
    };
    let table_len = size * 2;
    Ok(GammaLut {
        red: parse(&bytes[..table_len]),
        green: parse(&bytes[table_len..table_len * 2]),
        blue: parse(&bytes[table_len * 2..]),
    })
}

// Keep the WlOutput type referenced for protocol documentation clarity.
#[allow(dead_code)]
fn _output_type(_: Option<WlOutput>) {}

smithay::reexports::wayland_server::delegate_global_dispatch!(AquaWM: [
    ZwlrGammaControlManagerV1: ()
] => GammaControlManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(AquaWM: [
    ZwlrGammaControlManagerV1: ()
] => GammaControlManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(AquaWM: [
    ZwlrGammaControlV1: ()
] => GammaControlManagerState);
