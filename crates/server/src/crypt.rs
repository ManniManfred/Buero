// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Verschlüsselte Sicherungen: AES-256-GCM in Blöcken, Schlüssel aus einem
//! Passwort (Argon2id).
//!
//! Aufbau: Kennung, Salz des Passworts, Zufallswert der Datei, dann Blöcke zu
//! 64 KiB mit je 16 Byte Prüfwert. Jede Datei hat ihren eigenen Schlüssel
//! (HMAC aus Passwort-Schlüssel und Zufallswert). Die Blocknummer und ein
//! Kennzeichen für den letzten Block stecken in der Nonce: Vertauschte, fehlende
//! oder abgeschnittene Blöcke fallen beim Lesen auf.

use std::io::{self, Read};

use anyhow::{anyhow, bail, Result};
use hmac::{Hmac, Mac};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use serde::{Deserialize, Serialize};

const MAGIC: &[u8; 8] = b"BUEROE01";
pub const HEADER: usize = 8 + 16 + 16;
pub const BLOCK: usize = 64 * 1024;
const TAG: usize = 16;
const SEALED: usize = BLOCK + TAG;

/// Aus einem Passwort abgeleiteter Schlüssel mit seinem Salz (beides hex)
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Key {
    salt: String,
    key: String,
}

impl Key {
    pub fn new(password: &str) -> Result<Key> {
        Key::derive(password, &rand::random())
    }

    fn derive(password: &str, salt: &[u8; 16]) -> Result<Key> {
        // Feste Werte: Sie gehören zum Format und dürfen sich nicht mit der Bibliothek ändern
        let params = argon2::Params::new(64 * 1024, 3, 1, Some(32)).map_err(|e| anyhow!("{e}"))?;
        let mut key = [0u8; 32];
        argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
            .hash_password_into(password.as_bytes(), salt, &mut key)
            .map_err(|e| anyhow!("{e}"))?;
        Ok(Key { salt: hex::encode(salt), key: hex::encode(key) })
    }

    /// Schlüssel zum Passwort für Daten, die mit `header` beginnen
    pub fn for_data(password: &str, header: &[u8]) -> Result<Key> {
        Key::derive(password, &parse(header)?.0)
    }

    /// Neue Datei: Kopf und Schlüssel dafür
    pub fn begin(&self) -> Result<(Vec<u8>, FileKey)> {
        let id: [u8; 16] = rand::random();
        let mut header = MAGIC.to_vec();
        header.extend(hex::decode(&self.salt)?);
        header.extend(id);
        Ok((header, self.file_key(&id)?))
    }

    fn file_key(&self, id: &[u8; 16]) -> Result<FileKey> {
        let mut m = Hmac::<sha2::Sha256>::new_from_slice(&hex::decode(&self.key)?).map_err(|e| anyhow!("{e}"))?;
        m.update(id);
        let k = UnboundKey::new(&AES_256_GCM, &m.finalize().into_bytes()).map_err(|_| anyhow!("Ungültiger Schlüssel"))?;
        Ok(FileKey(LessSafeKey::new(k)))
    }

    pub fn seal(&self, data: &[u8]) -> Result<Vec<u8>> {
        let (mut out, key) = self.begin()?;
        let n = blocks(data.len() as u64);
        for i in 0..n {
            let from = i as usize * BLOCK;
            out.extend(key.seal(i, i + 1 == n, &data[from..data.len().min(from + BLOCK)])?);
        }
        Ok(out)
    }
}

fn parse(header: &[u8]) -> Result<([u8; 16], [u8; 16])> {
    if header.len() < HEADER || &header[..8] != MAGIC {
        bail!("Unbekannte Verschlüsselung");
    }
    Ok((header[8..24].try_into()?, header[24..40].try_into()?))
}

/// Passender Schlüssel zum Kopf einer Datei
pub fn find<'a>(keys: &'a [Key], header: &[u8]) -> Result<Option<&'a Key>> {
    let salt = hex::encode(parse(header)?.0);
    Ok(keys.iter().find(|k| k.salt == salt))
}

pub fn open(keys: &[Key], data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    Opener::new(data, keys)?.read_to_end(&mut out)?;
    Ok(out)
}

/// Anzahl der Blöcke (auch leere Daten haben einen)
pub fn blocks(size: u64) -> u64 {
    size.div_ceil(BLOCK as u64).max(1)
}

/// Größe der verschlüsselten Blöcke ohne Kopf
pub fn sealed_size(size: u64) -> u64 {
    size + blocks(size) * TAG as u64
}

pub struct FileKey(LessSafeKey);

fn nonce(block: u64, last: bool) -> Nonce {
    let mut n = [0u8; 12];
    n[..8].copy_from_slice(&block.to_be_bytes());
    n[11] = last as u8;
    Nonce::assume_unique_for_key(n)
}

impl FileKey {
    pub fn seal(&self, block: u64, last: bool, data: &[u8]) -> io::Result<Vec<u8>> {
        let mut buf = Vec::with_capacity(data.len() + TAG);
        buf.extend_from_slice(data);
        self.0
            .seal_in_place_append_tag(nonce(block, last), Aad::empty(), &mut buf)
            .map_err(|_| io::Error::other("Verschlüsseln fehlgeschlagen"))?;
        Ok(buf)
    }

    /// Stück der verschlüsselten Blöcke ab `pos`; `plain` liest den Klartext der Länge `size`
    pub fn read_at(&self, pos: u64, out: &mut [u8], size: u64, plain: impl Fn(u64, usize) -> io::Result<Vec<u8>>) -> io::Result<()> {
        if out.is_empty() {
            return Ok(());
        }
        let first = pos / SEALED as u64;
        let last = (pos + out.len() as u64 - 1) / SEALED as u64;
        let from = first * BLOCK as u64;
        let data = plain(from, (((last + 1) * BLOCK as u64).min(size) - from) as usize)?;
        let mut done = 0;
        for i in first..=last {
            let start = (i - first) as usize * BLOCK;
            let block = self.seal(i, i + 1 == blocks(size), &data[start..data.len().min(start + BLOCK)])?;
            let skip = if i == first { (pos % SEALED as u64) as usize } else { 0 };
            let n = (block.len() - skip).min(out.len() - done);
            out[done..done + n].copy_from_slice(&block[skip..skip + n]);
            done += n;
        }
        Ok(())
    }
}

/// Entschlüsselt beim Lesen
pub struct Opener<R> {
    inner: R,
    key: FileKey,
    /// Nächster, noch verschlüsselter Block (leer: Ende)
    next: Vec<u8>,
    block: u64,
    plain: Vec<u8>,
    pos: usize,
}

impl<R: Read> Opener<R> {
    pub fn new(mut inner: R, keys: &[Key]) -> Result<Opener<R>> {
        let mut header = [0; HEADER];
        inner.read_exact(&mut header)?;
        let Some(key) = find(keys, &header)? else { bail!("Für diese Sicherung fehlt das Passwort") };
        let key = key.file_key(&parse(&header)?.1)?;
        let next = fill(&mut inner)?;
        if next.is_empty() {
            bail!("Die verschlüsselte Datei ist unvollständig");
        }
        Ok(Opener { inner, key, next, block: 0, plain: Vec::new(), pos: 0 })
    }
}

fn fill(r: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(SEALED);
    r.by_ref().take(SEALED as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

impl<R: Read> Read for Opener<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.pos == self.plain.len() {
            if self.next.is_empty() {
                return Ok(0);
            }
            let after = fill(&mut self.inner)?;
            let mut buf = std::mem::replace(&mut self.next, after);
            let n = self
                .key
                .0
                .open_in_place(nonce(self.block, self.next.is_empty()), Aad::empty(), &mut buf)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Falsches Passwort oder beschädigte Datei"))?
                .len();
            buf.truncate(n);
            self.plain = buf;
            self.pos = 0;
            self.block += 1;
        }
        let n = out.len().min(self.plain.len() - self.pos);
        out[..n].copy_from_slice(&self.plain[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_and_open() {
        let key = Key::new("geheim").unwrap();
        let keys = [Key::new("anderes").unwrap(), key.clone()];
        for size in [0, 1, BLOCK - 1, BLOCK, BLOCK + 1, BLOCK * 3 + 7] {
            let data: Vec<u8> = (0..size).map(|i| (i % 253) as u8).collect();
            let sealed = key.seal(&data).unwrap();
            assert_eq!(sealed.len() as u64, HEADER as u64 + sealed_size(size as u64));
            assert_eq!(open(&keys, &sealed).unwrap(), data);
            assert!(open(&keys[..1], &sealed).is_err());
            // Verändert oder abgeschnitten, auch genau an einer Blockgrenze
            let mut bad = sealed.clone();
            *bad.last_mut().unwrap() ^= 1;
            assert!(open(&keys, &bad).is_err());
            assert!(open(&keys, &sealed[..sealed.len() - 1]).is_err());
            assert!(size <= BLOCK || open(&keys, &sealed[..HEADER + SEALED]).is_err());

            // Beliebige Ausschnitte wie beim stückweisen Hochladen
            let (_, fk) = key.begin().unwrap();
            let total = sealed_size(size as u64) as usize;
            let read = |pos: usize, len: usize| {
                let mut out = vec![0; len];
                fk.read_at(pos as u64, &mut out, size as u64, |p, n| Ok(data[p as usize..p as usize + n].to_vec())).unwrap();
                out
            };
            let whole = read(0, total);
            for (pos, len) in [(0, total.min(10)), (total / 2, total - total / 2), (total - 1, 1), (total.min(SEALED) - 1, 1)] {
                assert_eq!(read(pos, len), whole[pos..pos + len]);
            }
        }
        let sealed = key.seal(b"x").unwrap();
        assert_eq!(Key::for_data("geheim", &sealed).unwrap(), key);
        assert_ne!(Key::for_data("falsch", &sealed).unwrap(), key);
        assert!(open(&keys, b"kein Archiv").is_err());
    }
}
