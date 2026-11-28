// SPDX-License-Identifier: MIT
//! Lecture binaire bornée : chaque lecture vérifie qu'il reste assez
//! d'octets, et les erreurs indiquent l'offset fautif.

use glam::{Quat, Vec2, Vec3, Vec4};

/// Erreur de lecture, avec l'offset où elle s'est produite.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("offset {offset} : {reason}")]
pub struct ReadError {
    pub offset: usize,
    pub reason: String,
}

pub type ReadResult<T> = Result<T, ReadError>;

/// Taille maximale d'une chaîne : les noms de DataTool sont courts.
const MAX_STRING: usize = 4096;

pub struct Reader<'a> {
    data: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, offset: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.data.len() - self.offset
    }

    pub fn error<T>(&self, reason: impl Into<String>) -> ReadResult<T> {
        Err(ReadError {
            offset: self.offset,
            reason: reason.into(),
        })
    }

    fn take<const N: usize>(&mut self) -> ReadResult<[u8; N]> {
        let Some(bytes) = self.data.get(self.offset..self.offset + N) else {
            return self.error(format!("fin de fichier ({N} octets attendus)"));
        };
        self.offset += N;
        Ok(bytes.try_into().expect("taille vérifiée"))
    }

    /// Vérifie qu'un bloc de `count` éléments de `size` octets tient dans
    /// le fichier, avant toute allocation : un en-tête corrompu ne doit pas
    /// provoquer d'allocation géante.
    pub fn ensure(&self, count: usize, size: usize, what: &str) -> ReadResult<()> {
        match count.checked_mul(size) {
            Some(bytes) if bytes <= self.remaining() => Ok(()),
            _ => self.error(format!(
                "{what} : {count} éléments ne tiennent pas dans le fichier"
            )),
        }
    }

    pub fn u8(&mut self) -> ReadResult<u8> {
        Ok(self.take::<1>()?[0])
    }

    pub fn u16(&mut self) -> ReadResult<u16> {
        Ok(u16::from_le_bytes(self.take()?))
    }

    pub fn i16(&mut self) -> ReadResult<i16> {
        Ok(i16::from_le_bytes(self.take()?))
    }

    pub fn u32(&mut self) -> ReadResult<u32> {
        Ok(u32::from_le_bytes(self.take()?))
    }

    pub fn i32(&mut self) -> ReadResult<i32> {
        Ok(i32::from_le_bytes(self.take()?))
    }

    pub fn u64(&mut self) -> ReadResult<u64> {
        Ok(u64::from_le_bytes(self.take()?))
    }

    pub fn f32(&mut self) -> ReadResult<f32> {
        Ok(f32::from_le_bytes(self.take()?))
    }

    /// Entier `i32` qui doit être un compte positif.
    pub fn count_i32(&mut self, what: &str) -> ReadResult<usize> {
        let value = self.i32()?;
        usize::try_from(value).or_else(|_| self.error(format!("{what} négatif : {value}")))
    }

    pub fn vec2(&mut self) -> ReadResult<Vec2> {
        Ok(Vec2::new(self.f32()?, self.f32()?))
    }

    pub fn vec3(&mut self) -> ReadResult<Vec3> {
        Ok(Vec3::new(self.f32()?, self.f32()?, self.f32()?))
    }

    pub fn vec4(&mut self) -> ReadResult<Vec4> {
        Ok(Vec4::new(
            self.f32()?,
            self.f32()?,
            self.f32()?,
            self.f32()?,
        ))
    }

    pub fn quat(&mut self) -> ReadResult<Quat> {
        Ok(Quat::from_xyzw(
            self.f32()?,
            self.f32()?,
            self.f32()?,
            self.f32()?,
        ))
    }

    /// Longueur LEB128 non signée puis texte UTF-8 (format .NET).
    pub fn string(&mut self) -> ReadResult<String> {
        let mut length: usize = 0;
        let mut shift = 0;
        loop {
            let byte = self.u8()?;
            length |= usize::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                break;
            }
            shift += 7;
            if shift > 28 {
                return self.error("longueur de chaîne invalide");
            }
        }
        if length > MAX_STRING {
            return self.error(format!("chaîne de {length} octets, trop longue"));
        }
        self.ensure(length, 1, "chaîne")?;
        let bytes = &self.data[self.offset..self.offset + length];
        let text = std::str::from_utf8(bytes)
            .or_else(|_| self.error("chaîne qui n'est pas de l'UTF-8"))?
            .to_owned();
        self.offset += length;
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_use_leb128_lengths() {
        let mut data = vec![3, b'a', b'b', b'c'];
        // 200 octets : longueur sur deux octets LEB128 (0xC8 0x01).
        data.extend([0xC8, 0x01]);
        data.extend(std::iter::repeat_n(b'x', 200));
        let mut reader = Reader::new(&data);
        assert_eq!(reader.string().unwrap(), "abc");
        assert_eq!(reader.string().unwrap().len(), 200);
        assert_eq!(reader.remaining(), 0);
    }

    #[test]
    fn truncated_data_reports_the_offset() {
        let mut reader = Reader::new(&[1, 2, 3]);
        assert_eq!(reader.u16().unwrap(), 0x0201);
        let error = reader.u32().unwrap_err();
        assert_eq!(error.offset, 2);
    }

    #[test]
    fn huge_counts_are_refused_before_allocating() {
        let reader = Reader::new(&[0; 16]);
        assert!(reader.ensure(usize::MAX, 12, "sommets").is_err());
        assert!(reader.ensure(1, 12, "sommets").is_ok());
        assert!(reader.ensure(2, 12, "sommets").is_err());
    }
}
