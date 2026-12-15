//! Tablet pad protocol objects (`zwp_tablet_pad_v2` and helpers).

use crate::backend::input::ButtonState;
use crate::utils::{Logical, Point, Serial, SERIAL_COUNTER};
use wayland_protocols::wp::tablet::zv2::server::{
    zwp_tablet_pad_group_v2::{self, ZwpTabletPadGroupV2},
    zwp_tablet_pad_ring_v2::{self, ZwpTabletPadRingV2},
    zwp_tablet_pad_strip_v2::{self, ZwpTabletPadStripV2},
    zwp_tablet_pad_v2::{self, ButtonState as PadButtonState, ZwpTabletPadV2},
    zwp_tablet_seat_v2::ZwpTabletSeatV2,
    zwp_tablet_v2::ZwpTabletV2,
};
use wayland_server::{
    backend::ClientId, protocol::wl_surface::WlSurface, Client, DataInit, Dispatch, DisplayHandle,
    Resource, Weak,
};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use super::tablet::TabletHandle;
use super::{TabletManagerState, TabletSeatHandler};

#[derive(Debug, Clone, Hash, Eq, PartialEq)]
pub struct PadGroupDescriptor {
    pub buttons: Vec<u32>,
    pub rings: Vec<u32>,
    pub strips: Vec<u32>,
    pub modes: u32,
}

#[derive(Debug, Clone, Hash, Eq, PartialEq)]
pub struct PadDescriptor {
    pub syspath: Option<PathBuf>,
    pub buttons: u32,
    pub groups: Vec<PadGroupDescriptor>,
}

#[derive(Debug)]
struct PadInstance {
    pad: ZwpTabletPadV2,
    groups: Vec<ZwpTabletPadGroupV2>,
    rings: Vec<ZwpTabletPadRingV2>,
    strips: Vec<ZwpTabletPadStripV2>,
}

#[derive(Debug, Default)]
struct Pad {
    instances: Vec<Weak<ZwpTabletPadV2>>,
    live: Vec<PadInstance>,
    focus: Option<WlSurface>,
    focus_client: Option<ClientId>,
}

#[derive(Debug, Default, Clone)]
pub struct PadHandle {
    inner: Arc<Mutex<Pad>>,
}

#[derive(Debug)]
pub struct PadUserData {
    pub(crate) handle: PadHandle,
}

impl PadHandle {
    pub(super) fn new_instance<D>(
        &mut self,
        client: &Client,
        dh: &DisplayHandle,
        seat: &ZwpTabletSeatV2,
        desc: &PadDescriptor,
    ) where
        D: Dispatch<ZwpTabletPadV2, PadUserData>
            + Dispatch<ZwpTabletPadGroupV2, PadUserData>
            + Dispatch<ZwpTabletPadRingV2, PadUserData>
            + Dispatch<ZwpTabletPadStripV2, PadUserData>
            + 'static,
    {
        let pad = match client.create_resource::<ZwpTabletPadV2, _, D>(
            dh,
            seat.version(),
            PadUserData { handle: self.clone() },
        ) {
            Ok(pad) => pad,
            Err(_) => return,
        };
        seat.pad_added(&pad);
        if let Some(path) = desc.syspath.as_ref().and_then(|p| p.to_str()) {
            pad.path(path.to_string());
        }
        pad.buttons(desc.buttons);
        let mut groups = Vec::new();
        let mut rings = Vec::new();
        let mut strips = Vec::new();
        for group_desc in &desc.groups {
            let group = match client.create_resource::<ZwpTabletPadGroupV2, _, D>(
                dh,
                seat.version(),
                PadUserData { handle: self.clone() },
            ) {
                Ok(g) => g,
                Err(_) => continue,
            };
            pad.group(&group);
            let mut button_bytes = Vec::with_capacity(group_desc.buttons.len() * 4);
            for b in &group_desc.buttons {
                button_bytes.extend_from_slice(&b.to_ne_bytes());
            }
            group.buttons(button_bytes);
            for _ in &group_desc.rings {
                if let Ok(ring) = client.create_resource::<ZwpTabletPadRingV2, _, D>(
                    dh,
                    seat.version(),
                    PadUserData { handle: self.clone() },
                ) {
                    group.ring(&ring);
                    rings.push(ring);
                }
            }
            for _ in &group_desc.strips {
                if let Ok(strip) = client.create_resource::<ZwpTabletPadStripV2, _, D>(
                    dh,
                    seat.version(),
                    PadUserData { handle: self.clone() },
                ) {
                    group.strip(&strip);
                    strips.push(strip);
                }
            }
            group.modes(group_desc.modes.max(1));
            group.done();
            groups.push(group);
        }
        pad.done();
        let mut inner = self.inner.lock().unwrap();
        inner.instances.push(pad.downgrade());
        inner.live.push(PadInstance { pad, groups, rings, strips });
    }

    pub fn button(&self, time: u32, button: u32, state: ButtonState) {
        let inner = self.inner.lock().unwrap();
        let state = match state {
            ButtonState::Pressed => PadButtonState::Pressed,
            ButtonState::Released => PadButtonState::Released,
        };
        for inst in &inner.live {
            if inst.pad.is_alive() {
                inst.pad.button(time, button, state);
            }
        }
    }

    pub fn ring(&self, time: u32, ring: u32, position: f64) {
        let inner = self.inner.lock().unwrap();
        for inst in &inner.live {
            if let Some(r) = inst.rings.get(ring as usize) {
                r.source(zwp_tablet_pad_ring_v2::Source::Finger);
                r.angle(position);
                r.frame(time);
            }
        }
    }

    pub fn ring_stop(&self, time: u32, ring: u32) {
        let inner = self.inner.lock().unwrap();
        for inst in &inner.live {
            if let Some(r) = inst.rings.get(ring as usize) {
                r.stop();
                r.frame(time);
            }
        }
    }

    pub fn strip(&self, time: u32, strip: u32, position: f64) {
        let inner = self.inner.lock().unwrap();
        for inst in &inner.live {
            if let Some(s) = inst.strips.get(strip as usize) {
                s.source(zwp_tablet_pad_strip_v2::Source::Finger);
                s.position((position.clamp(0.0, 1.0) * 65535.0) as u32);
                s.frame(time);
            }
        }
    }

    pub fn strip_stop(&self, time: u32, strip: u32) {
        let inner = self.inner.lock().unwrap();
        for inst in &inner.live {
            if let Some(s) = inst.strips.get(strip as usize) {
                s.stop();
                s.frame(time);
            }
        }
    }

    pub fn mode_switch(&self, time: u32, serial: Serial, group: u32, mode: u32) {
        let inner = self.inner.lock().unwrap();
        for inst in &inner.live {
            if let Some(g) = inst.groups.get(group as usize) {
                g.mode_switch(time, serial.into(), mode);
            }
        }
    }

    pub fn set_focus(&self, surface: Option<WlSurface>, tablet: &TabletHandle) {
        let mut inner = self.inner.lock().unwrap();
        let new_client = surface.as_ref().map(|s| s.client().map(|c| c.id())).flatten();
        if inner.focus == surface {
            return;
        }
        if let Some(old) = inner.focus.clone() {
            let serial: u32 = SERIAL_COUNTER.next_serial().into();
            for inst in &inner.live {
                if old.client().map(|c| c.id()) == inner.focus_client {
                    inst.pad.leave(serial, &old);
                }
            }
        }
        inner.focus = surface.clone();
        inner.focus_client = new_client.clone();
        if let (Some(surface), Some(client_id)) = (surface, new_client) {
            let serial: u32 = SERIAL_COUNTER.next_serial().into();
            if let Some(tablet_res) = tablet.resource_for_client(&client_id) {
                for inst in &inner.live {
                    if inst.pad.client().map(|c| c.id()).as_ref() == Some(&client_id) {
                        inst.pad.enter(serial, &tablet_res, &surface);
                    }
                }
            }
        }
    }
}

impl<D> Dispatch<ZwpTabletPadV2, PadUserData, D> for TabletManagerState
where
    D: Dispatch<ZwpTabletPadV2, PadUserData>,
    D: TabletSeatHandler,
{
    fn request(
        _state: &mut D,
        _client: &Client,
        _pad: &ZwpTabletPadV2,
        request: zwp_tablet_pad_v2::Request,
        _data: &PadUserData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            zwp_tablet_pad_v2::Request::SetFeedback { .. } => {}
            zwp_tablet_pad_v2::Request::Destroy => {}
            _ => {}
        }
    }
    fn destroyed(_state: &mut D, _client: ClientId, resource: &ZwpTabletPadV2, data: &PadUserData) {
        data.handle.inner.lock().unwrap().instances.retain(|i| i.id() != resource.id());
    }
}

impl<D> Dispatch<ZwpTabletPadGroupV2, PadUserData, D> for TabletManagerState
where
    D: Dispatch<ZwpTabletPadGroupV2, PadUserData>,
    D: TabletSeatHandler,
{
    fn request(_: &mut D, _: &Client, _: &ZwpTabletPadGroupV2, _: zwp_tablet_pad_group_v2::Request, _: &PadUserData, _: &DisplayHandle, _: &mut DataInit<'_, D>) {}
}

impl<D> Dispatch<ZwpTabletPadRingV2, PadUserData, D> for TabletManagerState
where
    D: Dispatch<ZwpTabletPadRingV2, PadUserData>,
    D: TabletSeatHandler,
{
    fn request(_: &mut D, _: &Client, _: &ZwpTabletPadRingV2, _: zwp_tablet_pad_ring_v2::Request, _: &PadUserData, _: &DisplayHandle, _: &mut DataInit<'_, D>) {}
}

impl<D> Dispatch<ZwpTabletPadStripV2, PadUserData, D> for TabletManagerState
where
    D: Dispatch<ZwpTabletPadStripV2, PadUserData>,
    D: TabletSeatHandler,
{
    fn request(_: &mut D, _: &Client, _: &ZwpTabletPadStripV2, _: zwp_tablet_pad_strip_v2::Request, _: &PadUserData, _: &DisplayHandle, _: &mut DataInit<'_, D>) {}
}

#[allow(dead_code)]
fn _unused(_: Option<ZwpTabletV2>, _: Point<f64, Logical>) {}
