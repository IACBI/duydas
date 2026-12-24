//! A poller with one socket.

use std::io;
use std::net::TcpStream;
use std::time::Duration;

use crate::poll::{Events, Interest, Poller};

const KEY: usize = 0;

pub(super) struct Bell(Poller);

impl Bell {
    pub(super) fn new() -> io::Result<Self> {
        Poller::new().map(Self)
    }

    pub(super) fn ring(&self) -> io::Result<()> {
        self.0.wake()
    }
}

pub(super) struct Waiter {
    /// Closing it takes it out of the poller.
    socket: TcpStream,
    interest: Interest,
    events: Events,
}

impl Waiter {
    pub(super) fn new(socket: TcpStream, bell: &Bell) -> io::Result<Self> {
        bell.0.add(&socket, KEY, Interest::READ)?;
        Ok(Self {
            socket,
            interest: Interest::READ,
            events: Events::with_capacity(4),
        })
    }

    pub(super) fn socket(&self) -> &TcpStream {
        &self.socket
    }

    pub(super) fn wait(
        &mut self,
        bell: &Bell,
        writable: bool,
        timeout: Option<Duration>,
    ) -> io::Result<()> {
        let interest = if writable {
            Interest::BOTH
        } else {
            Interest::READ
        };
        if interest != self.interest {
            bell.0.modify(&self.socket, KEY, interest)?;
            self.interest = interest;
        }
        bell.0.wait(&mut self.events, timeout)
    }
}
