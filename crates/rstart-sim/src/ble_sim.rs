//! The Bluetooth link between the module and the owner's Mac in the simulator.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use rstart_ble_ota::BleCentralTransport;
use rstart_core::{BleLinkEvent, BleRadio, HalError};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

/// The module's radio, for the module and for the scenario.
#[derive(Clone, Default)]
pub struct SimRadio(Rc<Radio>);

#[derive(Default)]
struct Radio {
    is_on: Cell<bool>,
    link_events: RefCell<VecDeque<BleLinkEvent>>,
    link: RefCell<Option<Link>>,
}

/// The module's end of a link.
struct Link {
    tx: UnboundedSender<Vec<u8>>,
    rx: UnboundedReceiver<Vec<u8>>,
    unread: Rc<Cell<usize>>,
}

impl SimRadio {
    /// A Mac connects with `att_mtu`. Fails the scenario when the radio is off.
    pub fn connect(&self, att_mtu: u16) -> SimMac {
        assert!(self.is_enabled(), "the radio is off");
        let (to_module, from_mac) = unbounded_channel();
        let (to_mac, from_module) = unbounded_channel();
        let unread = Rc::<Cell<usize>>::default();
        self.0.link.replace(Some(Link {
            tx: to_mac,
            rx: from_mac,
            unread: unread.clone(),
        }));
        self.note_link(BleLinkEvent::Connected { att_mtu });
        SimMac {
            tx: to_module,
            rx: from_module,
            unread,
            max_write: 0,
            max_notify: 0,
        }
    }

    /// The link drops: what the module has not read yet is lost, and the Mac finds its channel
    /// closed.
    pub fn drop_link(&self) {
        self.0.link.take();
        self.note_link(BleLinkEvent::Disconnected);
    }

    fn note_link(&self, event: BleLinkEvent) {
        self.0.link_events.borrow_mut().push_back(event);
    }
}

impl BleRadio for SimRadio {
    fn take_link_event(&mut self) -> Option<BleLinkEvent> {
        self.0.link_events.borrow_mut().pop_front()
    }

    async fn enable_advertising(&mut self) -> Result<(), HalError> {
        self.0.is_on.set(true);
        Ok(())
    }

    async fn disable(&mut self) -> Result<(), HalError> {
        self.0.is_on.set(false);
        self.0.link.take();
        Ok(())
    }

    fn is_enabled(&self) -> bool {
        self.0.is_on.get()
    }

    async fn recv_fragment(&mut self, buf: &mut [u8]) -> Result<Option<usize>, HalError> {
        let mut link = self.0.link.borrow_mut();
        let waiting = link.as_mut().and_then(|link| link.rx.try_recv().ok());
        let Some(fragment) = waiting else {
            return Ok(None);
        };
        let buf = buf.get_mut(..fragment.len()).ok_or(HalError::IoError)?;
        buf.copy_from_slice(&fragment);
        Ok(Some(fragment.len()))
    }

    async fn send_fragment(&mut self, data: &[u8]) -> Result<(), HalError> {
        let link = self.0.link.borrow();
        let link = link.as_ref().ok_or(HalError::IoError)?;
        link.tx.send(data.to_vec()).map_err(|_| HalError::IoError)?;
        link.unread.set(link.unread.get() + 1);
        Ok(())
    }

    fn tx_pending(&self) -> bool {
        let link = self.0.link.borrow();
        link.as_ref().is_some_and(|link| link.unread.get() > 0)
    }

    fn disconnect(&mut self) {
        self.drop_link();
    }
}

/// The Mac's end of the link.
pub struct SimMac {
    tx: UnboundedSender<Vec<u8>>,
    rx: UnboundedReceiver<Vec<u8>>,
    /// How many fragments it has not read yet, for the module's radio.
    unread: Rc<Cell<usize>>,
    /// The longest fragment that this Mac wrote.
    pub max_write: usize,
    /// The longest fragment that it was notified of.
    pub max_notify: usize,
}

impl BleCentralTransport for SimMac {
    async fn write_tx(&mut self, fragment: &[u8]) -> Result<(), String> {
        self.max_write = self.max_write.max(fragment.len());
        self.tx
            .send(fragment.to_vec())
            .map_err(|_| "BLE channel closed".into())
    }

    async fn recv_rx(&mut self) -> Result<Vec<u8>, String> {
        let fragment = self.rx.recv().await.ok_or("BLE channel closed")?;
        self.unread.set(self.unread.get() - 1);
        self.max_notify = self.max_notify.max(fragment.len());
        Ok(fragment)
    }
}
