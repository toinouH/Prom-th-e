// SPDX-License-Identifier: MIT
//! Poignée de main du lobby (build 104319), côté client.
//!
//! Écrite d'après le côté serveur d'ORPHEUS (`rust/src/jam_handshake.rs`,
//! MIT). Les preuves sont des HMAC-SHA256 à clé nulle : le client n'a besoin
//! d'aucun secret. Le serveur renvoie un bloc d'état qu'il a signé avec sa
//! propre clé ; le client le déchiffre et le garde tel quel.
//!
//! ```text
//! client → « HELLO PRO CLIENT\0 »
//! serveur → « HELLO PRO SERVER\0 »
//! client → 8 octets nuls + nonce client (32)
//! serveur → défi : 32 octets + difficulté (1) + nonce serveur (32)
//! client → 8 octets nuls + HMAC(0, nonce client, nonce serveur)
//! serveur → HMAC(0, nonce serveur, nonce client) + bloc d'état chiffré (292)
//! ```
//!
//! Ensuite, chaque sens a son flux PANAMA : le serveur chiffre avec la preuve
//! du client, le client avec celle du serveur.

use std::io::{self, Read, Write};

use hmac::{Hmac, KeyInit, Mac};
use orpheus_wire::jam_cipher::Jam;
use sha2::Sha256;

pub const HELLO_CLIENT: &[u8; 17] = b"HELLO PRO CLIENT\0";
pub const HELLO_SERVER: &[u8; 17] = b"HELLO PRO SERVER\0";
/// Taille du bloc d'état signé par le serveur.
pub const STATE_BLOB_SIZE: usize = 292;
const ZERO_KEY: [u8; 32] = [0; 32];

type HmacSha256 = Hmac<Sha256>;

/// Canal chiffré établi.
pub struct Channel {
    /// Client vers serveur.
    pub outgoing: Jam,
    /// Serveur vers client, déjà avancé au-delà du bloc d'état.
    pub incoming: Jam,
    /// Bloc d'état déchiffré (adresse du lobby, identifiants de canal).
    pub state: [u8; STATE_BLOB_SIZE],
}

impl Channel {
    /// Numéro de séquence attribué par le serveur à cette connexion.
    pub fn sequence(&self) -> u32 {
        u32::from_le_bytes(self.state[256..260].try_into().expect("4 octets"))
    }
}

fn proof(first: &[u8], second: &[u8]) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(&ZERO_KEY).expect("HMAC accepte toute clé");
    mac.update(first);
    mac.update(second);
    mac.finalize().into_bytes().into()
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Mène la poignée de main avec un nonce tiré au hasard.
pub fn client_handshake(stream: &mut (impl Read + Write)) -> io::Result<Channel> {
    let mut nonce = [0; 32];
    getrandom::fill(&mut nonce).map_err(|error| io::Error::other(error.to_string()))?;
    client_handshake_with_nonce(stream, nonce)
}

/// Comme [`client_handshake`], avec un nonce imposé (tests).
pub fn client_handshake_with_nonce(
    stream: &mut (impl Read + Write),
    client_nonce: [u8; 32],
) -> io::Result<Channel> {
    stream.write_all(HELLO_CLIENT)?;
    let mut hello = [0; HELLO_SERVER.len()];
    stream.read_exact(&mut hello)?;
    if &hello != HELLO_SERVER {
        return Err(invalid("le serveur ne répond pas comme un lobby ORPHEUS"));
    }

    let mut message = [0; 40];
    message[8..].copy_from_slice(&client_nonce);
    stream.write_all(&message)?;

    let mut challenge = [0; 65];
    stream.read_exact(&mut challenge)?;
    if challenge[32] != 0 {
        // Une difficulté non nulle demanderait une preuve de travail, que ni
        // ORPHEUS ni ce client n'implémentent.
        return Err(invalid(
            "défi du lobby avec preuve de travail : non pris en charge",
        ));
    }
    let server_nonce = &challenge[33..];

    let client_proof = proof(&client_nonce, server_nonce);
    message[8..].copy_from_slice(&client_proof);
    stream.write_all(&message)?;

    let mut response = [0; 32 + STATE_BLOB_SIZE];
    stream.read_exact(&mut response)?;
    let server_proof = proof(server_nonce, &client_nonce);
    if response[..32] != server_proof {
        return Err(invalid("preuve du serveur invalide"));
    }

    let mut incoming = Jam::new(&client_proof);
    let mut state = [0; STATE_BLOB_SIZE];
    state.copy_from_slice(&response[32..]);
    incoming.crypt_in_place(&mut state);
    Ok(Channel {
        outgoing: Jam::new(&server_proof),
        incoming,
        state,
    })
}
