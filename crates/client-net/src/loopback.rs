// SPDX-License-Identifier: MIT
//! Transport en mémoire, pour les tests des couches protocole et jeu.

use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

use crate::{Channel, Received, Transport};

/// Taille de datagramme par défaut, proche d'un MTU Internet prudent.
pub const DEFAULT_MAX_DATAGRAM: usize = 1200;

/// Erreur du transport en mémoire.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum LoopbackError {
    #[error("datagramme de {size} octets, maximum {max}")]
    DatagramTooLarge { size: usize, max: usize },
    #[error("l'autre extrémité est fermée")]
    Disconnected,
}

/// Une extrémité d'une paire en mémoire.
pub struct Loopback {
    tx: Sender<Received>,
    rx: Receiver<Received>,
    max_datagram: usize,
}

/// Crée deux extrémités reliées l'une à l'autre.
pub fn pair() -> (Loopback, Loopback) {
    let (a_tx, b_rx) = mpsc::channel();
    let (b_tx, a_rx) = mpsc::channel();
    let end = |tx, rx| Loopback {
        tx,
        rx,
        max_datagram: DEFAULT_MAX_DATAGRAM,
    };
    (end(a_tx, a_rx), end(b_tx, b_rx))
}

impl Transport for Loopback {
    type Error = LoopbackError;

    fn send(&mut self, channel: Channel, payload: &[u8]) -> Result<(), Self::Error> {
        if channel == Channel::Unreliable && payload.len() > self.max_datagram {
            return Err(LoopbackError::DatagramTooLarge {
                size: payload.len(),
                max: self.max_datagram,
            });
        }
        self.tx
            .send(Received {
                channel,
                payload: payload.to_vec(),
            })
            .map_err(|_| LoopbackError::Disconnected)
    }

    fn poll(&mut self) -> Result<Option<Received>, Self::Error> {
        match self.rx.try_recv() {
            Ok(message) => Ok(Some(message)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(LoopbackError::Disconnected),
        }
    }

    fn max_datagram_size(&self) -> usize {
        self.max_datagram
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_cross_in_both_directions() {
        let (mut client, mut server) = pair();
        client.send(Channel::Reliable, b"login").unwrap();
        server.send(Channel::Unreliable, b"snapshot").unwrap();

        assert_eq!(
            server.poll().unwrap(),
            Some(Received {
                channel: Channel::Reliable,
                payload: b"login".to_vec()
            })
        );
        assert_eq!(client.poll().unwrap().unwrap().payload, b"snapshot");
        assert_eq!(client.poll().unwrap(), None);
    }

    #[test]
    fn oversized_datagrams_are_refused_but_reliable_messages_are_not() {
        let (mut client, _server) = pair();
        let big = vec![0u8; DEFAULT_MAX_DATAGRAM + 1];
        assert!(matches!(
            client.send(Channel::Unreliable, &big),
            Err(LoopbackError::DatagramTooLarge { .. })
        ));
        assert_eq!(client.send(Channel::Reliable, &big), Ok(()));
    }

    #[test]
    fn closed_peer_is_reported() {
        let (mut client, server) = pair();
        drop(server);
        assert_eq!(client.poll(), Err(LoopbackError::Disconnected));
    }
}
