//! PlayStation Portable UMD disc images: recognising, reading and rebuilding them.
//!
//! A PSP UMD image is an ISO 9660 file system of 2048-byte sectors, just like a PlayStation 2 disc,
//! so it shares [`ps2::Disc`] for reading files. Two things set a PSP UMD apart:
//!
//! - Its primary volume descriptor names the system `PSP GAME` in bytes 8..40.
//! - Its serial and version live in `PSP_GAME/PARAM.SFO` (the Sony PSF key-value table), under
//!   `DISC_ID` and `DISC_VERSION`, rather than `SYSTEM.CNF`.
//!
//! `write_image` writes a changed copy: bytes replaced inside files that keep their size, and full
//! replacements for files whose size may grow. A replacement that fits in the file's original
//! sectors is written in place; one that outgrows them is appended to the end of the image and its
//! ISO 9660 directory record and the volume size are updated, leaving every other file's sector
//! untouched.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{Error, Result, at};
use crate::platform::{Glance, Image, Label, Platform};
use crate::platforms::ps2::{
    DIRECTORY, RECORD_HEAD, RECORD_SECTOR, RECORD_SIZE, ROOT_RECORD, SECTOR, VOLUME_MAGIC, VOLUME_SECTOR, VOLUME_SIZE,
    ascii, both_ways, extent, is_blank, read_at, sectors_for,
};

pub use crate::platforms::ps2::{Disc, REDUMP};

/// The system identifier a PSP UMD image writes in its primary volume descriptor (bytes 8..40).
const SYSTEM_ID: &str = "PSP GAME";
/// The magic at the start of a `PARAM.SFO` file.
const SFO_MAGIC: &[u8; 4] = b"\x00PSF";
/// UTF-8 string value types in `PARAM.SFO` (`0x0204` is NUL-terminated; `0x0004` is not).
const SFO_UTF8: u16 = 0x0204;
const SFO_UTF8_RAW: u16 = 0x0004;
const CHUNK: usize = 1 << 24;

fn image_error<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Image(message.into()))
}

/// Whether the file at `path` starts like a PSP UMD ISO 9660 image.
pub fn is_disc(path: &Path) -> bool {
    let Ok(mut image) = File::open(path) else {
        return false;
    };
    let Ok(volume) = read_at(&mut image, VOLUME_SECTOR * SECTOR, SECTOR) else {
        return false;
    };
    volume.len() >= 40 && volume.starts_with(VOLUME_MAGIC) && ascii(&volume[8..40]).trim_matches(is_blank) == SYSTEM_ID
}

/// Parse the string entries of a Sony `PARAM.SFO` table.
pub fn parse_sfo_strings(data: &[u8]) -> Option<BTreeMap<String, String>> {
    if data.len() < 20 || &data[..4] != SFO_MAGIC {
        return None;
    }
    let u32_at = |at: usize| u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]) as usize;
    let u16_at = |at: usize| u16::from_le_bytes([data[at], data[at + 1]]);
    let key_table = u32_at(8);
    let data_table = u32_at(12);
    let count = u32_at(16);
    if key_table > data.len() || data_table > data.len() || 20usize.checked_add(count.checked_mul(16)?)? > data.len() {
        return None;
    }
    let mut entries = BTreeMap::new();
    for index in 0..count {
        let entry = 20 + index * 16;
        let key_offset = usize::from(u16_at(entry));
        let format = u16_at(entry + 2);
        let length = u32_at(entry + 4);
        let value_offset = u32_at(entry + 12);
        if format != SFO_UTF8 && format != SFO_UTF8_RAW {
            continue;
        }
        let key_start = key_table.checked_add(key_offset)?;
        let key_tail = data.get(key_start..)?;
        let key_end = key_tail.iter().position(|&byte| byte == 0)?;
        let key = std::str::from_utf8(&key_tail[..key_end]).ok()?.to_string();
        let value_start = data_table.checked_add(value_offset)?;
        let value_end = value_start.checked_add(length)?;
        let raw = data.get(value_start..value_end)?;
        let trimmed = match raw.iter().position(|&byte| byte == 0) {
            Some(nul) => &raw[..nul],
            None => raw,
        };
        let value = std::str::from_utf8(trimmed).ok()?.trim_matches(is_blank).to_string();
        entries.insert(key, value);
    }
    Some(entries)
}

/// Format a PSP `DISC_ID` like `ULJM05553` as the hyphenated serial `ULJM-05553`.
pub fn format_serial(disc_id: &str) -> String {
    let trimmed = disc_id.trim_matches(is_blank);
    if trimmed.len() == 9 && !trimmed.contains('-') && trimmed.bytes().all(|b| b.is_ascii_alphanumeric()) {
        format!("{}-{}", &trimmed[..4], &trimmed[4..])
    } else {
        trimmed.to_string()
    }
}

/// The serial and version from a `PARAM.SFO` file.
pub fn label_from_sfo(data: &[u8]) -> Option<Label> {
    let entries = parse_sfo_strings(data)?;
    let disc_id = entries.get("DISC_ID").filter(|value| !value.is_empty())?;
    let name = format_serial(disc_id);
    let version = entries.get("DISC_VERSION").cloned().unwrap_or_default();
    Some(Label { name, version })
}

/// Look up one entry by name in an ISO 9660 directory extent.
fn find_entry(image: &mut File, sector: u32, size: u32, wanted: &[u8], want_dir: bool) -> Option<(u32, u32)> {
    let data = read_at(image, u64::from(sector) * SECTOR, u64::from(size).min(16 * SECTOR)).ok()?;
    let mut position = 0;
    while position < data.len() {
        let length = usize::from(data[position]);
        if length == 0 {
            position = (position / SECTOR as usize + 1) * SECTOR as usize;
            continue;
        }
        let record = &data[position..data.len().min(position + length)];
        position += length;
        if record.len() < RECORD_HEAD {
            return None;
        }
        let is_dir = record[25] & DIRECTORY != 0;
        if is_dir != want_dir {
            continue;
        }
        let name = &record[RECORD_HEAD..record.len().min(RECORD_HEAD + usize::from(record[32]))];
        if name.split(|byte| *byte == b';').next() == Some(wanted) {
            return Some(extent(record));
        }
    }
    None
}

/// Read the serial and version from `PSP_GAME/PARAM.SFO` in four small reads, without listing every
/// folder on the disc.
fn peek_label(path: &Path) -> Option<Label> {
    let mut image = File::open(path).ok()?;
    let volume = read_at(&mut image, VOLUME_SECTOR * SECTOR, SECTOR).ok()?;
    if volume.len() < SECTOR as usize
        || !volume.starts_with(VOLUME_MAGIC)
        || ascii(&volume[8..40]).trim_matches(is_blank) != SYSTEM_ID
    {
        return None;
    }
    let (root_sector, root_size) = extent(&volume[ROOT_RECORD..]);
    let (psp_sector, psp_size) = find_entry(&mut image, root_sector, root_size, b"PSP_GAME", true)?;
    let (sfo_sector, sfo_size) = find_entry(&mut image, psp_sector, psp_size, b"PARAM.SFO", false)?;
    // A PARAM.SFO is a few hundred bytes; cap at 64 KiB so a corrupt record cannot allocate gigabytes.
    let sfo = read_at(&mut image, u64::from(sfo_sector) * SECTOR, u64::from(sfo_size).min(64 * 1024)).ok()?;
    label_from_sfo(&sfo)
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Create a unique sibling temporary file beside `output` so writing never truncates `output`
/// (including if `output` is a hard link to the source image).
fn create_sibling_temp(output: &Path) -> Result<(PathBuf, File)> {
    let parent = output.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let stem = output.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    let pid = std::process::id();
    for _ in 0..1024 {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{stem}.ventris-tmp-{pid}-{seq}"));
        match OpenOptions::new().read(true).write(true).create_new(true).open(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(at(&candidate)(err)),
        }
    }
    image_error(format!("could not create a temporary file beside {}", output.display()))
}

/// Write a copy of a PSP ISO to `output` with in-place byte patches and/or whole-file replacements.
///
/// `patches` are `(file name, offset in file, bytes)` written over bytes of files that are not in
/// `replacements`. `replacements` are `(file name, new bytes)`: a replacement that fits within the
/// file's original sectors is written in place (zero-padding the tail of its last used sector) and
/// updates its directory record's size; a replacement that outgrows its original sectors is
/// appended to the end of the image and updates both its directory record `(sector, size)` and the
/// primary volume descriptor's total sector count.
///
/// With no patches and no replacements, the output is a byte-for-byte copy of the source.
pub fn write_image(
    disc: &Disc,
    output: &Path,
    patches: &[(&str, u64, Vec<u8>)],
    replacements: &[(&str, Vec<u8>)],
) -> Result<()> {
    let image_size = fs::metadata(&disc.path).map_err(at(&disc.path))?.len();
    if !image_size.is_multiple_of(SECTOR) {
        return image_error(format!("{} is not a whole number of 2048-byte sectors", disc.path.display()));
    }
    let mut replaced_names = BTreeSet::new();
    for (name, data) in replacements {
        if !replaced_names.insert(*name) {
            return image_error(format!("{name} is replaced more than once"));
        }
        if !disc.files.contains_key(*name) {
            return image_error(format!("{} has no file named {name}", disc.path.display()));
        }
        if u32::try_from(data.len()).is_err() {
            return image_error(format!("{name} would be {} bytes, more than a file on a disc can be", data.len()));
        }
    }
    let mut places = Vec::new();
    for (name, offset, data) in patches {
        if replaced_names.contains(*name) {
            return image_error(format!("{name} cannot be both patched and replaced"));
        }
        let end = offset.saturating_add(data.len() as u64);
        if end > disc.size(name)? {
            return image_error(format!("{name} has no bytes {offset:#x} to {end:#x}"));
        }
        places.push((disc.offset(name)? + offset, data));
    }
    if let (Ok(source), Ok(target)) = (fs::canonicalize(&disc.path), fs::canonicalize(output))
        && source == target
    {
        return image_error(format!("{} is the image being read: a copy cannot be written over it", output.display()));
    }

    let mut source = File::open(&disc.path).map_err(at(&disc.path))?;
    let (temp_path, mut out) = create_sibling_temp(output)?;
    let written = (|| -> Result<()> {
        let mut buffer = vec![0; CHUNK];
        loop {
            let count = source.read(&mut buffer).map_err(at(&disc.path))?;
            if count == 0 {
                break;
            }
            out.write_all(&buffer[..count]).map_err(at(&temp_path))?;
        }
        let mut next_sector = image_size / SECTOR;
        for (name, data) in replacements {
            let (old_sector, old_size) = disc.files[*name];
            let old_sectors = sectors_for(u64::from(old_size));
            let new_size = data.len() as u64;
            let new_sectors = sectors_for(new_size);
            let record_pos = disc.records[*name];
            if new_sectors <= old_sectors {
                out.seek(SeekFrom::Start(u64::from(old_sector) * SECTOR)).map_err(at(&temp_path))?;
                out.write_all(data).map_err(at(&temp_path))?;
                let pad = (new_size.wrapping_neg() % SECTOR) as usize;
                if pad > 0 {
                    out.write_all(&vec![0; pad]).map_err(at(&temp_path))?;
                }
                if new_size != u64::from(old_size) {
                    out.seek(SeekFrom::Start(record_pos + RECORD_SIZE)).map_err(at(&temp_path))?;
                    out.write_all(&both_ways(new_size as u32)).map_err(at(&temp_path))?;
                }
            } else {
                let Ok(new_sector) = u32::try_from(next_sector) else {
                    return image_error(format!("the image would exceed 4 GiB sectors appending {name}"));
                };
                out.seek(SeekFrom::Start(next_sector * SECTOR)).map_err(at(&temp_path))?;
                out.write_all(data).map_err(at(&temp_path))?;
                let pad = (new_size.wrapping_neg() % SECTOR) as usize;
                if pad > 0 {
                    out.write_all(&vec![0; pad]).map_err(at(&temp_path))?;
                }
                next_sector += new_sectors;
                out.seek(SeekFrom::Start(record_pos + RECORD_SECTOR)).map_err(at(&temp_path))?;
                out.write_all(&both_ways(new_sector)).map_err(at(&temp_path))?;
                out.seek(SeekFrom::Start(record_pos + RECORD_SIZE)).map_err(at(&temp_path))?;
                out.write_all(&both_ways(new_size as u32)).map_err(at(&temp_path))?;
            }
        }
        if next_sector != image_size / SECTOR {
            let Ok(recorded_sectors) = u32::try_from(next_sector) else {
                return image_error(format!("the image would be {next_sector} sectors, more than a disc can be"));
            };
            out.seek(SeekFrom::Start(VOLUME_SECTOR * SECTOR + VOLUME_SIZE)).map_err(at(&temp_path))?;
            out.write_all(&both_ways(recorded_sectors)).map_err(at(&temp_path))?;
        }
        for (place, data) in places {
            out.seek(SeekFrom::Start(place)).map_err(at(&temp_path))?;
            out.write_all(data).map_err(at(&temp_path))?;
        }
        out.flush().map_err(at(&temp_path))?;
        Ok(())
    })();
    drop(out);
    drop(source);
    if let Err(err) = written {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&temp_path, output) {
        let _ = fs::remove_file(&temp_path);
        return Err(at(output)(err));
    }
    Ok(())
}

/// PlayStation Portable UMD disc images.
pub struct Psp;

pub static PLATFORM: Psp = Psp;

impl Platform for Psp {
    fn name(&self) -> &'static str {
        "PlayStation Portable"
    }

    fn recognises(&self, path: &Path) -> Result<bool> {
        Ok(is_disc(path))
    }

    fn glance(&self, path: &Path) -> Result<Option<Glance>> {
        let ending = path.extension().map(|ending| ending.to_string_lossy().to_ascii_lowercase());
        if !matches!(ending.as_deref(), Some("iso" | "img")) {
            return Ok(None);
        }
        let size = fs::metadata(path).map_err(at(path))?.len();
        if !size.is_multiple_of(SECTOR) {
            return Ok(None);
        }
        let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(Some(Glance { size, name }))
    }

    fn open(&self, path: &Path) -> Result<(Image, String)> {
        let disc = Disc::open(path)?;
        let sha1 = disc.sha1()?;
        Ok((Image::Disc(disc), sha1))
    }

    fn label(&self, image: &Image) -> Option<Label> {
        let disc = image.disc().ok()?;
        let sfo = disc.read_from("PSP_GAME/PARAM.SFO", 0).ok()?;
        label_from_sfo(&sfo)
    }

    fn label_kind(&self) -> &'static str {
        "serial"
    }

    fn peek(&self, path: &Path) -> Option<Label> {
        peek_label(path)
    }

    fn disc(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::platforms::ps2;

    use super::*;

    fn record(name: &[u8], sector: u32, size: u32, directory: bool) -> Vec<u8> {
        let mut body = [sector.to_le_bytes(), sector.to_be_bytes(), size.to_le_bytes(), size.to_be_bytes()].concat();
        body.extend([0; 7]);
        body.extend([if directory { DIRECTORY } else { 0 }, 0, 0, 1, 0, 0, 1, name.len() as u8]);
        body.extend(name);
        body.resize(body.len().next_multiple_of(2), 0);
        [&[body.len() as u8 + 2, 0], body.as_slice()].concat()
    }

    fn sector(data: &[u8]) -> Vec<u8> {
        let mut padded = data.to_vec();
        padded.resize(data.len().next_multiple_of(SECTOR as usize), 0);
        padded
    }

    /// Build a minimal `PARAM.SFO` with UTF-8 string entries.
    fn make_sfo(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut keys = Vec::new();
        let mut values = Vec::new();
        let mut table = Vec::new();
        for (key, value) in entries {
            let key_offset = keys.len() as u16;
            keys.extend_from_slice(key.as_bytes());
            keys.push(0);
            let value_offset = values.len() as u32;
            let raw = [value.as_bytes(), &[0]].concat();
            let max_len = raw.len().next_multiple_of(4);
            values.extend_from_slice(&raw);
            values.resize(values.len() + max_len - raw.len(), 0);
            table.extend_from_slice(&key_offset.to_le_bytes());
            table.extend_from_slice(&SFO_UTF8.to_le_bytes());
            table.extend_from_slice(&(raw.len() as u32).to_le_bytes());
            table.extend_from_slice(&(max_len as u32).to_le_bytes());
            table.extend_from_slice(&value_offset.to_le_bytes());
        }
        let key_table = (20 + table.len()) as u32;
        keys.resize(keys.len().next_multiple_of(4), 0);
        let data_table = key_table + keys.len() as u32;
        let mut out = Vec::new();
        out.extend_from_slice(SFO_MAGIC);
        out.extend_from_slice(&0x0000_0101u32.to_le_bytes());
        out.extend_from_slice(&key_table.to_le_bytes());
        out.extend_from_slice(&data_table.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        out.extend_from_slice(&table);
        out.extend_from_slice(&keys);
        out.extend_from_slice(&values);
        out
    }

    /// A minimal synthetic PSP UMD ISO with `PSP_GAME/PARAM.SFO`, `PSP_GAME/USRDIR/A.BIN` and `B.BIN`.
    fn make_umd(folder: &Path, name: &str, disc_id: &str, version: &str) -> PathBuf {
        let whole = SECTOR as u32;
        let sfo = make_sfo(&[("DISC_ID", disc_id), ("DISC_VERSION", version), ("TITLE", "TEST GAME")]);
        let a_data = vec![0xAA; 100];
        let b_data = vec![0xBB; 3000];
        let root = [record(&[0], 18, whole, true), record(&[1], 18, whole, true), record(b"PSP_GAME", 19, whole, true)]
            .concat();
        let psp_game = [
            record(&[0], 19, whole, true),
            record(&[1], 18, whole, true),
            record(b"PARAM.SFO", 21, sfo.len() as u32, false),
            record(b"USRDIR", 20, whole, true),
        ]
        .concat();
        let usrdir = [
            record(&[0], 20, whole, true),
            record(&[1], 19, whole, true),
            record(b"A.BIN", 22, a_data.len() as u32, false),
            record(b"B.BIN", 23, b_data.len() as u32, false),
        ]
        .concat();
        let mut volume = vec![0; SECTOR as usize];
        volume[..7].copy_from_slice(b"\x01CD001\x01");
        volume[8..40].copy_from_slice(format!("{:<32}", SYSTEM_ID).as_bytes());
        volume[40..72].copy_from_slice(format!("{:<32}", "TESTPSP").as_bytes());
        volume[80..88].copy_from_slice(&both_ways(25));
        volume[156..190].copy_from_slice(&record(&[0], 18, whole, true));
        let path = folder.join(name);
        let sectors = [
            vec![0; 16 * SECTOR as usize],
            volume,
            vec![0; SECTOR as usize],
            sector(&root),
            sector(&psp_game),
            sector(&usrdir),
            sector(&sfo),
            sector(&a_data),
            sector(&b_data),
        ];
        fs::write(&path, sectors.concat()).unwrap();
        path
    }

    #[test]
    fn recognises_psp_and_not_ps2() {
        let folder = tempfile::tempdir().unwrap();
        let umd = make_umd(folder.path(), "game.iso", "ULJM05553", "1.01");
        let ps2_iso = ps2::tests::disc_with(folder.path(), "ps2.iso", b"BOOT2 = cdrom0:\\SLPS_123.45;1\r\n");
        assert!(PLATFORM.recognises(&umd).unwrap());
        assert!(!ps2::PLATFORM.recognises(&umd).unwrap());
        assert!(!PLATFORM.recognises(&ps2_iso).unwrap());
        assert!(ps2::PLATFORM.recognises(&ps2_iso).unwrap());
        assert_eq!(crate::platforms::recognise(&umd).unwrap().unwrap().name(), "PlayStation Portable");
        assert_eq!(crate::platforms::recognise(&ps2_iso).unwrap().unwrap().name(), "PlayStation 2");
    }

    #[test]
    fn reads_serial_and_version_from_param_sfo_and_peek() {
        let folder = tempfile::tempdir().unwrap();
        let umd = make_umd(folder.path(), "game.iso", "ULJM05553", "1.01");
        let (image, sha1) = PLATFORM.open(&umd).unwrap();
        assert_eq!(sha1, image.disc().unwrap().sha1().unwrap());
        let expected = Label { name: "ULJM-05553".into(), version: "1.01".into() };
        assert_eq!(PLATFORM.label(&image), Some(expected.clone()));
        assert_eq!(PLATFORM.peek(&umd), Some(expected));
        assert_eq!(PLATFORM.peek(&folder.path().join("missing.iso")), None);
    }

    #[test]
    fn write_image_preserves_unchanged_and_relocates_grown_files() {
        let folder = tempfile::tempdir().unwrap();
        let umd = make_umd(folder.path(), "game.iso", "ULJM05553", "1.01");
        let disc = Disc::open(&umd).unwrap();

        // Unchanged copy is byte-for-byte identical.
        let same = folder.path().join("same.iso");
        write_image(&disc, &same, &[], &[]).unwrap();
        assert!(fs::read(&same).unwrap() == fs::read(&umd).unwrap());

        // In-place patch on B.BIN + grown replacement on A.BIN (which is NOT the last file!).
        let grown = folder.path().join("grown.iso");
        let big_a: Vec<u8> = (0..5000).map(|i| (i & 0xFF) as u8).collect();
        write_image(
            &disc,
            &grown,
            &[("PSP_GAME/USRDIR/B.BIN", 10, b"HELLO".to_vec())],
            &[("PSP_GAME/USRDIR/A.BIN", big_a.clone())],
        )
        .unwrap();
        let built = Disc::open(&grown).unwrap();
        // A.BIN grew from 1 sector (100 bytes) to 3 sectors (5000 bytes), appended at sector 25.
        assert_eq!(built.files["PSP_GAME/USRDIR/A.BIN"], (25, 5000));
        assert_eq!(built.read_from("PSP_GAME/USRDIR/A.BIN", 0).unwrap(), big_a);
        // B.BIN stayed at sector 23 with the in-place patch applied.
        assert_eq!(built.files["PSP_GAME/USRDIR/B.BIN"], (23, 3000));
        assert_eq!(built.read("PSP_GAME/USRDIR/B.BIN", 10, 5).unwrap(), b"HELLO");
        // Total image size grew by 3 sectors (25 -> 28) and PVD volume size matches.
        let raw = fs::read(&grown).unwrap();
        assert_eq!(raw.len(), 28 * SECTOR as usize);
        assert_eq!(&raw[16 * SECTOR as usize + 80..][..8], &both_ways(28));

        // Replacement that fits in existing sectors stays in place without growing the image.
        let in_place = folder.path().join("inplace.iso");
        let small_a = vec![0x42; 512];
        write_image(&disc, &in_place, &[], &[("PSP_GAME/USRDIR/A.BIN", small_a.clone())]).unwrap();
        let built2 = Disc::open(&in_place).unwrap();
        assert_eq!(built2.files["PSP_GAME/USRDIR/A.BIN"], (22, 512));
        assert_eq!(built2.read_from("PSP_GAME/USRDIR/A.BIN", 0).unwrap(), small_a);
        assert_eq!(fs::metadata(&in_place).unwrap().len(), fs::metadata(&umd).unwrap().len());

        // Writing to a hard link of the source replaces the link without truncating the source.
        let link = folder.path().join("link.iso");
        fs::hard_link(&umd, &link).unwrap();
        let orig_bytes = fs::read(&umd).unwrap();
        write_image(&disc, &link, &[("PSP_GAME/USRDIR/B.BIN", 10, b"WORLD".to_vec())], &[]).unwrap();
        assert!(fs::read(&umd).unwrap() == orig_bytes);
        let built3 = Disc::open(&link).unwrap();
        assert_eq!(built3.read("PSP_GAME/USRDIR/B.BIN", 10, 5).unwrap(), b"WORLD");
    }
}
