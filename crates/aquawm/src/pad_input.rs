//! Secondary libinput event source for tablet-pad events (Smithay's libinput
//! backend discards `Event::TabletPad`).

use smithay::backend::input::ButtonState as SmithayButtonState;
use smithay::reexports::calloop::{
    EventSource, Interest, Mode, Poll, PostAction, Readiness, Token, TokenFactory,
};
use smithay::reexports::input::event::tablet_pad::{TabletPadEvent, TabletPadEventTrait};
use smithay::reexports::input::{self as libinput, Libinput};
use std::collections::HashMap;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};

pub enum PadEvent {
    Button {
        time: u32,
        button: u32,
        state: SmithayButtonState,
    },
    Ring {
        time: u32,
        ring: u32,
        position: f64,
    },
    RingStop {
        time: u32,
        ring: u32,
    },
    Strip {
        time: u32,
        strip: u32,
        position: f64,
    },
    StripStop {
        time: u32,
        strip: u32,
    },
    ModeSwitch {
        time: u32,
        group: u32,
        mode: u32,
    },
}

pub struct PadInput {
    libinput: Libinput,
    token: Option<Token>,
    modes: HashMap<u32, u32>,
}

impl PadInput {
    pub fn new(libinput: Libinput) -> Self {
        Self {
            libinput,
            token: None,
            modes: HashMap::new(),
        }
    }
}

impl AsFd for PadInput {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.libinput.as_fd()
    }
}

fn check_mode<T: TabletPadEventTrait, F: FnMut(PadEvent)>(
    ev: &T,
    modes: &mut HashMap<u32, u32>,
    emit: &mut F,
) {
    let group = ev.mode_group().index();
    let mode = ev.mode();
    if modes.insert(group, mode) != Some(mode) {
        emit(PadEvent::ModeSwitch {
            time: ev.time(),
            group,
            mode,
        });
    }
}

impl EventSource for PadInput {
    type Event = PadEvent;
    type Metadata = ();
    type Ret = ();
    type Error = io::Error;

    fn process_events<F>(
        &mut self,
        _readiness: Readiness,
        token: Token,
        mut callback: F,
    ) -> io::Result<PostAction>
    where
        F: FnMut(Self::Event, &mut Self::Metadata) -> Self::Ret,
    {
        if self.token != Some(token) {
            return Ok(PostAction::Continue);
        }
        self.libinput.dispatch()?;
        for event in &mut self.libinput {
            if let libinput::Event::TabletPad(pad_event) = event {
                match pad_event {
                    TabletPadEvent::Button(ev) => {
                        check_mode(&ev, &mut self.modes, &mut |e| callback(e, &mut ()));
                        let state = match ev.button_state() {
                            libinput::event::tablet_pad::ButtonState::Pressed => {
                                SmithayButtonState::Pressed
                            }
                            libinput::event::tablet_pad::ButtonState::Released => {
                                SmithayButtonState::Released
                            }
                        };
                        callback(
                            PadEvent::Button {
                                time: ev.time(),
                                button: ev.button_number(),
                                state,
                            },
                            &mut (),
                        );
                    }
                    TabletPadEvent::Ring(ev) => {
                        check_mode(&ev, &mut self.modes, &mut |e| callback(e, &mut ()));
                        let pos = ev.position();
                        if pos < 0.0 {
                            callback(
                                PadEvent::RingStop {
                                    time: ev.time(),
                                    ring: ev.number(),
                                },
                                &mut (),
                            );
                        } else {
                            callback(
                                PadEvent::Ring {
                                    time: ev.time(),
                                    ring: ev.number(),
                                    position: pos,
                                },
                                &mut (),
                            );
                        }
                    }
                    TabletPadEvent::Strip(ev) => {
                        check_mode(&ev, &mut self.modes, &mut |e| callback(e, &mut ()));
                        let pos = ev.position();
                        if pos < 0.0 {
                            callback(
                                PadEvent::StripStop {
                                    time: ev.time(),
                                    strip: ev.number(),
                                },
                                &mut (),
                            );
                        } else {
                            callback(
                                PadEvent::Strip {
                                    time: ev.time(),
                                    strip: ev.number(),
                                    position: pos,
                                },
                                &mut (),
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(PostAction::Continue)
    }

    fn register(
        &mut self,
        poll: &mut Poll,
        token_factory: &mut TokenFactory,
    ) -> smithay::reexports::calloop::Result<()> {
        let token = token_factory.token();
        aquawm_egl::poll_register(poll, self, Interest::READ, Mode::Level, token)?;
        self.token = Some(token);
        Ok(())
    }

    fn reregister(
        &mut self,
        poll: &mut Poll,
        token_factory: &mut TokenFactory,
    ) -> smithay::reexports::calloop::Result<()> {
        let token = token_factory.token();
        poll.reregister(&*self, Interest::READ, Mode::Level, token)?;
        self.token = Some(token);
        Ok(())
    }

    fn unregister(&mut self, poll: &mut Poll) -> smithay::reexports::calloop::Result<()> {
        poll.unregister(&*self)?;
        self.token = None;
        Ok(())
    }
}
