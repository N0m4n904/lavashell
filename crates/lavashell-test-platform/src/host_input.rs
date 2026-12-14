// SPDX-License-Identifier: GPL-3.0-only
use crate::Error;
use crate::linux_key_code::convert_to_linux_key_code;
use lavashell_actor::{Receiver, Sender, lock_ignoring_poison, mailbox};
use lavashell_core::keyboard::{Key, KeyStroke};
use lavashell_core::surface::SurfaceId;
use lavashell_ids::IdCounter;
use lavashell_platform::{DeviceEvent, InputSerial, KeyAction, KeyboardDevice, PlatformEvent};
use std::sync::{Arc, Mutex};

const KEYBOARD: KeyboardDevice = KeyboardDevice(1);

#[derive(Clone)]
pub struct HostInput {
    events: Sender<PlatformEvent>,
    reported: Arc<Receiver<PlatformEvent>>,
    press_serials: Arc<Mutex<IdCounter>>,
}

impl Default for HostInput {
    fn default() -> Self {
        let (events, reported) = mailbox();
        Self {
            events,
            reported: Arc::new(reported),
            press_serials: Arc::default(),
        }
    }
}

impl HostInput {
    pub fn report(&self, event: impl Into<PlatformEvent>) {
        let _open_while_the_input_has_a_sender = self.events.deliver(event.into());
    }

    pub fn press(&self, surface: SurfaceId, keys: &[Key]) -> Result<(), Error> {
        let coded: Vec<_> = (keys.iter())
            .map(|&key| {
                Ok((
                    convert_to_linux_key_code(key).ok_or(Error::Press { key })?,
                    key,
                ))
            })
            .collect::<Result<_, Error>>()?;
        self.report(DeviceEvent::KeyboardFocus {
            keyboard: KEYBOARD,
            surface: Some(surface),
        });
        for (code, key) in coded {
            let serial = (lock_ignoring_poison(&self.press_serials).next_id())
                .map_err(Error::NumberKeyPress)?;
            for action in [KeyAction::Pressed(InputSerial(serial)), KeyAction::Released] {
                self.report(DeviceEvent::Key {
                    keyboard: KEYBOARD,
                    code,
                    stroke: KeyStroke {
                        key: Some(key),
                        text: None,
                    },
                    action,
                });
            }
        }
        Ok(())
    }

    pub(crate) fn take(&self) -> Vec<PlatformEvent> {
        (self.reported.take_arrived().into_iter().flatten()).collect()
    }
}
