// SPDX-License-Identifier: MIT
//! Canal de messages JAM en tête d'une frame de partie (UDP) de la 1.74.
//!
//! Porté de `rust/src/game_messages.rs` d'ORPHEUS (licence MIT,
//! © 2026 Arlecchino, © 2026 leafall903 et les contributeurs d'ORPHEUS) :
//! seule la lecture côté client est reprise.
//!
//! ```text
//! présence (1 bit) ; si 1 : fiables (4 bits), non fiables (4 bits), alignement,
//! puis pour chaque message fiable : séquence u32, message ;
//! pour chaque non fiable : message.
//! message = indice de protocole (u8), décalage du message (u8), champs.
//! ```

use orpheus_wire::bits::{BitError, BitReader};
use orpheus_wire::jam_codec::{CodecError, Fields, Schemas};

/// Ordre des protocoles sur le lien de partie : (CRC, premier message).
pub const PROTOCOLS: [(u32, u32); 11] = [
    (0xc77f_6403, 20300), // ClientInInstance
    (0xa7fb_bd0c, 21600), // ClientOutInstance
    (0x8f89_e0df, 25000), // ClientInCombat
    (0x82a2_f991, 27500), // ClientInVoice
    (0x9f0a_9f88, 25800), // ClientInStats
    (0xa938_5a52, 30700), // ClientOutCheats
    (0x398e_145e, 42900),
    (0x741e_c7b2, 42800),
    (0x716a_d5d9, 22300), // ClientOutPvP
    (0x145c_e2da, 25700), // ClientOutStats
    (0xcf04_3764, 42700), // ClientOutSpectate
];

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub id: u32,
    pub fields: Fields,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReliableMessage {
    pub sequence: u32,
    pub message: Message,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Channel {
    pub reliable: Vec<ReliableMessage>,
    pub unreliable: Vec<Message>,
}

#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    #[error("{0}")]
    Bit(#[from] BitError),
    #[error("{0}")]
    Codec(#[from] CodecError),
    #[error("indice de protocole de partie inconnu : {0}")]
    UnknownProtocol(u8),
    #[error("séquence fiable au-delà de la fin du canal")]
    TruncatedSequence,
    #[error("en-tête de message au-delà de la fin du canal")]
    TruncatedMessageHeader,
}

/// Lit le canal et laisse `reader` sur le champ suivant de la frame.
pub fn read_channel(
    reader: &mut BitReader<'_>,
    schemas: &Schemas,
) -> Result<Channel, ChannelError> {
    if !reader.bit()? {
        return Ok(Channel::default());
    }
    let reliable_count = reader.bits(4)? as usize;
    let unreliable_count = reader.bits(4)? as usize;
    if reliable_count == 0 && unreliable_count == 0 {
        return Ok(Channel::default());
    }

    reader.align();
    let data = reader
        .aligned_bytes_up_to_limit()
        .ok_or(ChannelError::TruncatedMessageHeader)?;
    let mut channel = Channel::default();
    let mut position = 0;
    let mut end_bit = 0;
    for _ in 0..reliable_count {
        let sequence = data
            .get(position..position + 4)
            .ok_or(ChannelError::TruncatedSequence)?;
        let sequence = u32::from_le_bytes(sequence.try_into().expect("4 octets"));
        let (message, end) = read_message(schemas, data, position + 4)?;
        channel.reliable.push(ReliableMessage { sequence, message });
        end_bit = end;
        position = end.div_ceil(8);
    }
    for _ in 0..unreliable_count {
        let (message, end) = read_message(schemas, data, position)?;
        channel.unreliable.push(message);
        end_bit = end;
        position = end.div_ceil(8);
    }
    reader.advance(end_bit)?;
    Ok(channel)
}

fn read_message(
    schemas: &Schemas,
    data: &[u8],
    position: usize,
) -> Result<(Message, usize), ChannelError> {
    let header = data
        .get(position..position + 2)
        .ok_or(ChannelError::TruncatedMessageHeader)?;
    let index = header[0];
    let &(crc, first) = PROTOCOLS
        .get(usize::from(index))
        .ok_or(ChannelError::UnknownProtocol(index))?;
    let id = first + u32::from(header[1]);
    let (fields, end) = schemas.read_bit_end(crc, id, data, position + 2)?;
    Ok((Message { id, fields }, end))
}
