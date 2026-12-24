// SPDX-License-Identifier: MIT
//! Lecture d'une socket UDP avec une attente bornée.
//!
//! Pas de `set_read_timeout` : sous Windows, un délai de lecture
//! (`SO_RCVTIMEO`) qui expire peut rendre l'erreur 997 (opération en cours) et
//! laisse la socket dans un état indéterminé, ce qui coupait la partie au
//! hasard. La socket est non bloquante, et on attend par courtes pauses.

use std::io::{self, ErrorKind};
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

/// Pause entre deux lectures : le retard ajouté au plus à un datagramme.
const PAUSE: Duration = Duration::from_millis(1);

/// Prochain datagramme (taille, expéditeur), ou `None` si rien n'arrive avant
/// `wait`. Une attente nulle lit ce qui est déjà là.
///
/// La socket doit être non bloquante (`set_nonblocking(true)`).
pub fn receive_within(
    socket: &UdpSocket,
    buffer: &mut [u8],
    wait: Duration,
) -> io::Result<Option<(usize, SocketAddr)>> {
    let until = Instant::now() + wait;
    loop {
        match socket.recv_from(buffer) {
            Ok(received) => return Ok(Some(received)),
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Ok(None);
                }
                std::thread::sleep(left.min(PAUSE));
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn socket() -> UdpSocket {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        socket
    }

    #[test]
    fn waits_then_gives_up() {
        let started = Instant::now();
        let wait = Duration::from_millis(20);
        assert!(
            receive_within(&socket(), &mut [0; 8], wait)
                .unwrap()
                .is_none()
        );
        assert!(started.elapsed() >= wait);
    }

    #[test]
    fn many_expired_waits_leave_the_socket_usable() {
        let (a, b) = (socket(), socket());
        let mut buffer = [0; 8];
        for round in 0..200u8 {
            let wait = Duration::from_millis(1);
            assert!(receive_within(&a, &mut buffer, wait).unwrap().is_none());
            b.send_to(&[round], a.local_addr().unwrap()).unwrap();
            let received = receive_within(&a, &mut buffer, Duration::from_secs(5)).unwrap();
            assert_eq!(received, Some((1, b.local_addr().unwrap())));
            assert_eq!(buffer[0], round);
        }
    }
}
