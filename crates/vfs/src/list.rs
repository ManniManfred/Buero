// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Windows: Verzeichnis auflisten, ohne die Einträge zu öffnen. Anders als
//! `std::fs::read_dir` liefert das auch Datei-ID, Änderungszeit des Eintrags
//! und (über die Art des Platzhalters) den Sync-Status.

use std::fs::{File, OpenOptions};
use std::mem::{offset_of, size_of};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use windows::Wdk::Storage::FileSystem::RtlSetThreadPlaceholderCompatibilityMode;
use windows::Win32::Foundation::{ERROR_NO_MORE_FILES, HANDLE};
use windows::Win32::Storage::FileSystem::{
    FileIdExtdDirectoryInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_EXTD_DIR_INFO, FILE_LIST_DIRECTORY,
};

/// `PHCM_EXPOSE_PLACEHOLDERS` aus `ntifs.h` (fehlt in der Bibliothek)
const PHCM_EXPOSE_PLACEHOLDERS: i8 = 2;
/// Bit in der Art eines Analysepunkts: steht für einen anderen Ort (Symlink, Junction)
const NAME_SURROGATE: u32 = 0x2000_0000;

/// Stand eines Eintrags. Ist er gleich geblieben, wurde der Eintrag weder
/// ersetzt noch beschrieben, und auch der Sync-Status ist derselbe (er steckt
/// in Attributen und Art des Platzhalters).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    file_id: [u8; 16],
    written: i64,
    changed: i64,
    size: i64,
    attributes: u32,
    tag: u32,
}

impl Stamp {
    pub fn is_dir(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0
    }

    pub fn attributes(&self) -> u32 {
        self.attributes
    }
}

pub struct Item {
    pub name: String,
    pub stamp: Stamp,
}

impl Item {
    pub fn is_symlink(&self) -> bool {
        self.stamp.tag & NAME_SURROGATE != 0
    }
}

/// Windows verbirgt Platzhalter sonst vor Programmen; gilt nur für diesen
/// Thread und nur, solange der Wert lebt.
struct Expose(i8);

impl Expose {
    fn new() -> std::io::Result<Self> {
        // SAFETY: setzt nur eine Einstellung des aktuellen Threads
        let previous = unsafe { RtlSetThreadPlaceholderCompatibilityMode(PHCM_EXPOSE_PLACEHOLDERS) };
        if previous < 0 {
            return Err(std::io::Error::other("Platzhalter-Status nicht verfügbar"));
        }
        Ok(Expose(previous))
    }
}

impl Drop for Expose {
    fn drop(&mut self) {
        // SAFETY: wie oben, stellt den vorigen Wert wieder her
        unsafe { RtlSetThreadPlaceholderCompatibilityMode(self.0) };
    }
}

/// Einträge eines Ordners. Namen, die kein gültiges Unicode sind, fehlen.
pub fn list_dir(path: &Path) -> std::io::Result<Vec<Item>> {
    let dir: File =
        OpenOptions::new().access_mode(FILE_LIST_DIRECTORY.0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0).open(path)?;
    let _expose = Expose::new()?;
    // u64: die Einträge müssen auf 8 Byte ausgerichtet sein
    let mut buf = vec![0u64; 8 * 1024];
    let len = buf.len() * size_of::<u64>();
    let mut out = Vec::new();
    loop {
        // SAFETY: Handle und Puffer sind gültig, `len` ist die Größe des Puffers
        let res = unsafe {
            GetFileInformationByHandleEx(
                HANDLE(dir.as_raw_handle()),
                FileIdExtdDirectoryInfo,
                buf.as_mut_ptr().cast(),
                len as u32,
            )
        };
        match res {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_NO_MORE_FILES.to_hresult() => return Ok(out),
            Err(e) => return Err(e.into()),
        }
        let mut pos = 0;
        loop {
            // SAFETY: Windows hat ab `pos` einen vollständigen Eintrag geschrieben;
            // der Name (`FileNameLength` Bytes) liegt ebenfalls im Puffer
            let (next, name, stamp) = unsafe {
                let p = buf.as_ptr().cast::<u8>().add(pos);
                let i = &*p.cast::<FILE_ID_EXTD_DIR_INFO>();
                let name = std::slice::from_raw_parts(
                    p.add(offset_of!(FILE_ID_EXTD_DIR_INFO, FileName)).cast::<u16>(),
                    i.FileNameLength as usize / 2,
                );
                let reparse = i.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0;
                let stamp = Stamp {
                    file_id: i.FileId.Identifier,
                    written: i.LastWriteTime,
                    changed: i.ChangeTime,
                    size: i.EndOfFile,
                    attributes: i.FileAttributes,
                    tag: if reparse { i.ReparsePointTag } else { 0 },
                };
                (i.NextEntryOffset as usize, String::from_utf16(name), stamp)
            };
            if let Ok(name) = name {
                if name != "." && name != ".." {
                    out.push(Item { name, stamp });
                }
            }
            if next == 0 {
                break;
            }
            pos += next;
        }
    }
}
