// SPDX-License-Identifier: MIT
//! Canal de messages JAM en tête d'une frame de partie (UDP) de la 1.74.
//!
//! Porté de `rust/src/game_messages.rs` d'ORPHEUS (licence MIT,
//! © 2026 Arlecchino, © 2026 leafall903 et les contributeurs d'ORPHEUS) :
//! lecture des frames du serveur, écriture des frames du client.
//!
//! ```text
//! présence (1 bit) ; si 1 : fiables (4 bits), non fiables (4 bits), alignement,
//! puis pour chaque message fiable : séquence u32, message ;
//! pour chaque non fiable : message.
//! message = indice de protocole (u8), décalage du message (u8), champs.
//! ```

use orpheus_wire::bits::{BitError, BitReader, BitWriter};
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
    #[error("message {0} absent du lien de partie")]
    UnknownMessage(u32),
    #[error("au plus {MAX_PER_KIND} messages de chaque sorte par frame")]
    TooManyMessages,
}

/// Messages fiables, et non fiables, au plus par frame (compteurs sur 4 bits).
pub const MAX_PER_KIND: usize = 15;

/// Message encodé : indice de protocole, décalage, champs ; longueur en bits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedMessage {
    pub bytes: Vec<u8>,
    pub bit_len: usize,
}

/// Protocole d'un message : indice sur le lien, CRC, décalage depuis son premier message.
pub fn locate(id: u32) -> Result<(u8, u32, u8), ChannelError> {
    let (index, &(crc, first)) = PROTOCOLS
        .iter()
        .enumerate()
        .filter(|(_, protocol)| (protocol.1..protocol.1 + 256).contains(&id))
        .max_by_key(|(_, protocol)| protocol.1)
        .ok_or(ChannelError::UnknownMessage(id))?;
    Ok((index as u8, crc, (id - first) as u8))
}

/// Encode un message, sans l'enveloppe du canal ni sa séquence fiable.
pub fn encode(schemas: &Schemas, id: u32, fields: &Fields) -> Result<EncodedMessage, ChannelError> {
    let (index, crc, offset) = locate(id)?;
    let (body, body_bits) = schemas.encode_bits(crc, id, fields)?;
    let mut bytes = Vec::with_capacity(2 + body.len());
    bytes.extend([index, offset]);
    bytes.extend(body);
    Ok(EncodedMessage {
        bytes,
        bit_len: 16 + body_bits,
    })
}

/// Écrit le canal : messages fiables (avec leur séquence) puis non fiables.
pub fn write_channel(
    bits: &mut BitWriter,
    reliable: &[(u32, EncodedMessage)],
    unreliable: &[EncodedMessage],
) -> Result<(), ChannelError> {
    if reliable.is_empty() && unreliable.is_empty() {
        bits.bit(false);
        return Ok(());
    }
    if reliable.len() > MAX_PER_KIND || unreliable.len() > MAX_PER_KIND {
        return Err(ChannelError::TooManyMessages);
    }
    bits.bit(true);
    bits.bits(reliable.len() as u64, 4)?;
    bits.bits(unreliable.len() as u64, 4)?;
    bits.align();
    let total = reliable.len() + unreliable.len();
    let mut written = 0;
    // Chaque message commence sur un octet ; seul le dernier garde sa longueur exacte.
    let mut message = |bits: &mut BitWriter, encoded: &EncodedMessage| {
        written += 1;
        if written == total {
            bits.raw_bits(&encoded.bytes, encoded.bit_len)
        } else {
            bits.raw(&encoded.bytes);
            Ok(())
        }
    };
    for (sequence, encoded) in reliable {
        bits.raw(&sequence.to_le_bytes());
        message(bits, encoded)?;
    }
    for encoded in unreliable {
        message(bits, encoded)?;
    }
    Ok(())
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
