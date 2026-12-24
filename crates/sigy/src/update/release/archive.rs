//! Hardened, zero-unsafe extraction of a single `sigy` / `sigy.exe` binary from a
//! SHA-256-verified `.tar.gz` or `.zip` release archive (Issue #61, Decision 0137).
//!
//! Enforces strict compressed/uncompressed byte bounds, entry-count caps, path traversal
//! and link/special-file rejection, exact CRC-32 and gzip trailer validation, and single
//! target executable uniqueness.

use std::io::Read;

use flate2::read::{DeflateDecoder, GzDecoder};

pub(crate) const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_EXTRACTED_BINARY_BYTES: usize = 128 * 1024 * 1024;
pub(crate) const MAX_TAR_STREAM_BYTES: usize = MAX_EXTRACTED_BINARY_BYTES + 16 * 1024 * 1024;
pub(crate) const MAX_ARCHIVE_ENTRIES: usize = 16;

const TAR_BLOCK_SIZE: usize = 512;
const ZIP_EOCD_SIG: u32 = 0x0605_4b50;
const ZIP_CD_SIG: u32 = 0x0201_4b50;
const ZIP_LFH_SIG: u32 = 0x0403_4b50;
const ZIP_METHOD_STORE: u16 = 0;
const ZIP_METHOD_DEFLATE: u16 = 8;

/// Extract the verified `sigy` (Unix) or `sigy.exe` (Windows) binary from a release archive.
pub(crate) fn extract_release_binary(
    asset_name: &str,
    archive_bytes: &[u8],
    target_triple: &str,
) -> Result<Vec<u8>, String> {
    if archive_bytes.is_empty() || archive_bytes.len() > MAX_ARCHIVE_BYTES {
        return Err("release archive size is out of bounds".into());
    }
    let is_windows = target_triple.contains("windows");
    let expected_binary = if is_windows { "sigy.exe" } else { "sigy" };
    if is_windows {
        if !std::path::Path::new(asset_name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        {
            return Err("Windows release archive must use .zip format".into());
        }
        extract_zip(archive_bytes, expected_binary)
    } else {
        if !asset_name.ends_with(".tar.gz") {
            return Err("Unix release archive must use .tar.gz format".into());
        }
        extract_tar_gz(archive_bytes, expected_binary)
    }
}

/// Validate an archive member path against traversal, absolute prefixes, backslashes,
/// and control characters. Returns `true` if the path names the single expected binary
/// either at root (`sigy`) or one plain top-level directory deep (`sigy-1.0.0-.../sigy`).
fn classify_entry_path(raw_path: &str, expected_binary: &str) -> Result<bool, String> {
    if raw_path.is_empty()
        || raw_path.len() > 256
        || raw_path.starts_with('/')
        || raw_path.contains('\\')
        || raw_path.contains(':')
        || raw_path.chars().any(char::is_control)
    {
        return Err("release archive contains an unsafe member path".into());
    }
    let trimmed = raw_path.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("release archive contains an empty member path".into());
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts
        .iter()
        .any(|part| part.is_empty() || *part == "." || *part == "..")
    {
        return Err("release archive contains a path traversal component".into());
    }
    if parts.len() == 1 {
        return Ok(parts[0] == expected_binary);
    }
    if parts.len() == 2 {
        let top_valid = parts[0]
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
        return Ok(top_valid && parts[1] == expected_binary);
    }
    Ok(false)
}

fn extract_tar_gz(archive_bytes: &[u8], expected_binary: &str) -> Result<Vec<u8>, String> {
    let mut decoder = GzDecoder::new(archive_bytes);
    let mut total_read = 0_usize;
    let mut entries = 0_usize;
    let mut found_binary: Option<Vec<u8>> = None;
    let mut saw_zero_block = false;
    let mut header = [0_u8; TAR_BLOCK_SIZE];

    loop {
        let filled = read_tar_block(&mut decoder, &mut header, &mut total_read)?;
        if filled == 0 {
            break;
        }
        if filled != TAR_BLOCK_SIZE {
            return Err("release tar.gz archive is truncated inside a header block".into());
        }
        if header.iter().all(|&byte| byte == 0) {
            if saw_zero_block {
                drain_tar_tail(&mut decoder, &mut total_read)?;
                break;
            }
            saw_zero_block = true;
            continue;
        }
        if saw_zero_block {
            return Err("release tar.gz archive has unexpected data after zero block".into());
        }
        entries += 1;
        if entries > MAX_ARCHIVE_ENTRIES {
            return Err("release tar.gz archive exceeds maximum entry count".into());
        }
        verify_tar_checksum(&header)?;
        let typeflag = header[156];
        let path = parse_tar_path(&header)?;
        let size = parse_tar_octal(&header[124..136])?;
        let is_target = classify_entry_path(&path, expected_binary)?;

        match typeflag {
            b'5' => {
                if size != 0 {
                    return Err("release tar.gz directory entry has nonzero size".into());
                }
            }
            b'0' | 0 => {
                let padded = padded_tar_size(size)?;
                if is_target {
                    if found_binary.is_some() {
                        return Err(
                            "release tar.gz archive contains duplicate target binaries".into()
                        );
                    }
                    if size == 0 || size > MAX_EXTRACTED_BINARY_BYTES {
                        return Err("release binary size in tar.gz is out of bounds".into());
                    }
                    let mut binary = vec![0_u8; size];
                    read_exact_bounded(&mut decoder, &mut binary, &mut total_read)?;
                    skip_bounded(&mut decoder, padded - size, &mut total_read)?;
                    found_binary = Some(binary);
                } else {
                    skip_bounded(&mut decoder, padded, &mut total_read)?;
                }
            }
            _ => {
                return Err(
                    "release tar.gz archive contains a disallowed link or special entry".into(),
                );
            }
        }
    }

    found_binary.ok_or_else(|| format!("release tar.gz archive does not contain {expected_binary}"))
}

fn read_tar_block<R: Read>(
    reader: &mut R,
    buf: &mut [u8; TAR_BLOCK_SIZE],
    total_read: &mut usize,
) -> Result<usize, String> {
    let mut filled = 0_usize;
    while filled < TAR_BLOCK_SIZE {
        let count = reader
            .read(&mut buf[filled..])
            .map_err(|_| "release tar.gz decompression failed")?;
        if count == 0 {
            break;
        }
        *total_read = total_read
            .checked_add(count)
            .filter(|total| *total <= MAX_TAR_STREAM_BYTES)
            .ok_or_else(|| "release tar.gz decompressed size exceeds safety ceiling".to_owned())?;
        filled += count;
    }
    Ok(filled)
}

fn read_exact_bounded<R: Read>(
    reader: &mut R,
    mut buf: &mut [u8],
    total_read: &mut usize,
) -> Result<(), String> {
    while !buf.is_empty() {
        let count = reader
            .read(buf)
            .map_err(|_| "release tar.gz decompression failed")?;
        if count == 0 {
            return Err("release tar.gz archive is truncated inside a file entry".into());
        }
        *total_read = total_read
            .checked_add(count)
            .filter(|total| *total <= MAX_TAR_STREAM_BYTES)
            .ok_or_else(|| "release tar.gz decompressed size exceeds safety ceiling".to_owned())?;
        buf = &mut buf[count..];
    }
    Ok(())
}

fn skip_bounded<R: Read>(
    reader: &mut R,
    mut remaining: usize,
    total_read: &mut usize,
) -> Result<(), String> {
    let mut scratch = [0_u8; 4096];
    while remaining > 0 {
        let step = remaining.min(scratch.len());
        read_exact_bounded(reader, &mut scratch[..step], total_read)?;
        remaining -= step;
    }
    Ok(())
}

fn drain_tar_tail<R: Read>(reader: &mut R, total_read: &mut usize) -> Result<(), String> {
    let mut scratch = [0_u8; 1024];
    loop {
        let count = reader
            .read(&mut scratch)
            .map_err(|_| "release tar.gz trailer verification failed")?;
        if count == 0 {
            return Ok(());
        }
        *total_read = total_read
            .checked_add(count)
            .filter(|total| *total <= MAX_TAR_STREAM_BYTES)
            .ok_or_else(|| "release tar.gz decompressed size exceeds safety ceiling".to_owned())?;
        if scratch[..count].iter().any(|&byte| byte != 0) {
            return Err("release tar.gz archive contains nonzero trailing bytes".into());
        }
    }
}

fn verify_tar_checksum(header: &[u8; TAR_BLOCK_SIZE]) -> Result<(), String> {
    let expected = parse_tar_octal(&header[148..156])?;
    let computed: usize = header
        .iter()
        .enumerate()
        .map(|(index, &byte)| {
            if (148..156).contains(&index) {
                usize::from(b' ')
            } else {
                usize::from(byte)
            }
        })
        .sum();
    if computed != expected {
        return Err("release tar.gz header checksum mismatch".into());
    }
    Ok(())
}

fn parse_tar_path(header: &[u8; TAR_BLOCK_SIZE]) -> Result<String, String> {
    let name = cstring_utf8(&header[0..100])?;
    let prefix = if &header[257..263] == b"ustar\0" {
        cstring_utf8(&header[345..500])?
    } else {
        ""
    };
    if prefix.is_empty() {
        Ok(name.to_owned())
    } else {
        Ok(format!("{prefix}/{name}"))
    }
}

fn cstring_utf8(field: &[u8]) -> Result<&str, String> {
    let end = field
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(field.len());
    std::str::from_utf8(&field[..end]).map_err(|_| "release tar.gz path is not valid UTF-8".into())
}

fn parse_tar_octal(field: &[u8]) -> Result<usize, String> {
    let text = std::str::from_utf8(field)
        .map_err(|_| "release tar.gz numeric header is not ASCII")?
        .trim_matches(|ch: char| ch == '\0' || ch == ' ');
    if text.is_empty() {
        return Ok(0);
    }
    usize::from_str_radix(text, 8).map_err(|_| "release tar.gz octal field is invalid".into())
}

fn padded_tar_size(size: usize) -> Result<usize, String> {
    let rem = size % TAR_BLOCK_SIZE;
    if rem == 0 {
        Ok(size)
    } else {
        size.checked_add(TAR_BLOCK_SIZE - rem)
            .ok_or_else(|| "release tar.gz member size overflow".to_owned())
    }
}

struct ZipEntry<'a> {
    path: &'a str,
    method: u16,
    crc32: u32,
    compressed_size: usize,
    uncompressed_size: usize,
    local_header_offset: usize,
    is_directory: bool,
}

fn extract_zip(archive_bytes: &[u8], expected_binary: &str) -> Result<Vec<u8>, String> {
    let eocd_pos = find_zip_eocd(archive_bytes)?;
    let disk_number = read_u16_le(archive_bytes, eocd_pos + 4)?;
    let cd_disk = read_u16_le(archive_bytes, eocd_pos + 6)?;
    let disk_entries = read_u16_le(archive_bytes, eocd_pos + 8)?;
    let total_entries = read_u16_le(archive_bytes, eocd_pos + 10)?;
    let cd_size = read_u32_le(archive_bytes, eocd_pos + 12)?;
    let cd_offset = read_u32_le(archive_bytes, eocd_pos + 16)?;

    if disk_number != 0
        || cd_disk != 0
        || disk_entries != total_entries
        || total_entries == u16::MAX
        || cd_size == u32::MAX
        || cd_offset == u32::MAX
    {
        return Err("multi-disk or ZIP64 release archives are unsupported".into());
    }
    let entry_count = usize::from(total_entries);
    if entry_count == 0 || entry_count > MAX_ARCHIVE_ENTRIES {
        return Err("release zip archive entry count is out of bounds".into());
    }
    let cd_start = usize::try_from(cd_offset).map_err(|_| "zip central directory overflow")?;
    let cd_len = usize::try_from(cd_size).map_err(|_| "zip central directory overflow")?;
    let cd_end = cd_start
        .checked_add(cd_len)
        .filter(|&end| end <= eocd_pos)
        .ok_or_else(|| "release zip central directory bounds are invalid".to_owned())?;

    let mut cursor = cd_start;
    let mut target: Option<ZipEntry<'_>> = None;
    for _ in 0..entry_count {
        let (entry, next_cursor) = parse_zip_cd_entry(archive_bytes, cursor, cd_end)?;
        cursor = next_cursor;
        let is_target = classify_entry_path(entry.path, expected_binary)?;
        if is_target {
            if entry.is_directory {
                return Err("release zip target binary entry is a directory".into());
            }
            if target.is_some() {
                return Err("release zip archive contains duplicate target binaries".into());
            }
            target = Some(entry);
        }
    }
    if cursor != cd_end {
        return Err("release zip central directory contains trailing bytes".into());
    }
    let target =
        target.ok_or_else(|| format!("release zip archive does not contain {expected_binary}"))?;
    extract_zip_entry(archive_bytes, &target)
}

fn find_zip_eocd(bytes: &[u8]) -> Result<usize, String> {
    if bytes.len() < 22 {
        return Err("release zip archive is too small".into());
    }
    let min_pos = bytes.len().saturating_sub(22 + 65_535);
    for pos in (min_pos..=bytes.len() - 22).rev() {
        if read_u32_le(bytes, pos)? == ZIP_EOCD_SIG {
            let comment_len = usize::from(read_u16_le(bytes, pos + 20)?);
            if pos + 22 + comment_len == bytes.len() {
                return Ok(pos);
            }
        }
    }
    Err("release zip end-of-central-directory record not found".into())
}

fn parse_zip_cd_entry(
    bytes: &[u8],
    pos: usize,
    cd_end: usize,
) -> Result<(ZipEntry<'_>, usize), String> {
    if pos + 46 > cd_end || read_u32_le(bytes, pos)? != ZIP_CD_SIG {
        return Err("release zip central directory entry is malformed".into());
    }
    let flags = read_u16_le(bytes, pos + 8)?;
    if flags & 0x0001 != 0 {
        return Err("encrypted release zip entries are unsupported".into());
    }
    if flags & 0x0008 != 0 {
        return Err("release zip streaming data descriptors are unsupported".into());
    }
    let method = read_u16_le(bytes, pos + 10)?;
    let crc32 = read_u32_le(bytes, pos + 16)?;
    let comp_u32 = read_u32_le(bytes, pos + 20)?;
    let uncomp_u32 = read_u32_le(bytes, pos + 24)?;
    let name_len = usize::from(read_u16_le(bytes, pos + 28)?);
    let extra_len = usize::from(read_u16_le(bytes, pos + 30)?);
    let comment_len = usize::from(read_u16_le(bytes, pos + 32)?);
    let external_attrs = read_u32_le(bytes, pos + 38)?;
    let local_offset_u32 = read_u32_le(bytes, pos + 42)?;

    if comp_u32 == u32::MAX || uncomp_u32 == u32::MAX || local_offset_u32 == u32::MAX {
        return Err("ZIP64 release entries are unsupported".into());
    }
    let unix_mode = (external_attrs >> 16) & 0o170_000;
    if unix_mode != 0 && unix_mode != 0o100_000 && unix_mode != 0o040_000 {
        return Err("release zip archive contains a disallowed symlink or special file".into());
    }

    let name_start = pos + 46;
    let name_end = name_start
        .checked_add(name_len)
        .ok_or_else(|| "zip entry name overflow".to_owned())?;
    let next_cursor = name_end
        .checked_add(extra_len)
        .and_then(|value| value.checked_add(comment_len))
        .filter(|&end| end <= cd_end)
        .ok_or_else(|| "release zip central directory entry exceeds bounds".to_owned())?;
    let path = std::str::from_utf8(&bytes[name_start..name_end])
        .map_err(|_| "release zip entry path is not valid UTF-8")?;
    let is_directory = path.ends_with('/') || unix_mode == 0o040_000;

    let entry = ZipEntry {
        path,
        method,
        crc32,
        compressed_size: usize::try_from(comp_u32).map_err(|_| "zip size overflow")?,
        uncompressed_size: usize::try_from(uncomp_u32).map_err(|_| "zip size overflow")?,
        local_header_offset: usize::try_from(local_offset_u32)
            .map_err(|_| "zip offset overflow")?,
        is_directory,
    };
    Ok((entry, next_cursor))
}

fn extract_zip_entry(bytes: &[u8], entry: &ZipEntry<'_>) -> Result<Vec<u8>, String> {
    if entry.uncompressed_size == 0 || entry.uncompressed_size > MAX_EXTRACTED_BINARY_BYTES {
        return Err("release binary size in zip is out of bounds".into());
    }
    let pos = entry.local_header_offset;
    if pos + 30 > bytes.len() || read_u32_le(bytes, pos)? != ZIP_LFH_SIG {
        return Err("release zip local file header is invalid".into());
    }
    let local_flags = read_u16_le(bytes, pos + 6)?;
    let local_method = read_u16_le(bytes, pos + 8)?;
    let local_crc = read_u32_le(bytes, pos + 14)?;
    let local_comp = usize::try_from(read_u32_le(bytes, pos + 18)?).map_err(|_| "zip overflow")?;
    let local_uncomp =
        usize::try_from(read_u32_le(bytes, pos + 22)?).map_err(|_| "zip overflow")?;
    let name_len = usize::from(read_u16_le(bytes, pos + 26)?);
    let extra_len = usize::from(read_u16_le(bytes, pos + 28)?);

    if (local_flags & 0x0009) != 0
        || local_method != entry.method
        || local_crc != entry.crc32
        || local_comp != entry.compressed_size
        || local_uncomp != entry.uncompressed_size
    {
        return Err("release zip local header disagrees with central directory".into());
    }
    let name_start = pos + 30;
    let name_end = name_start
        .checked_add(name_len)
        .filter(|&end| end <= bytes.len())
        .ok_or_else(|| "release zip local filename exceeds archive".to_owned())?;
    if &bytes[name_start..name_end] != entry.path.as_bytes() {
        return Err("release zip local filename disagrees with central directory".into());
    }
    let data_start = name_end
        .checked_add(extra_len)
        .ok_or_else(|| "release zip data start overflow".to_owned())?;
    let data_end = data_start
        .checked_add(entry.compressed_size)
        .filter(|&end| end <= bytes.len())
        .ok_or_else(|| "release zip compressed payload exceeds archive".to_owned())?;
    let compressed = &bytes[data_start..data_end];

    let extracted = match entry.method {
        ZIP_METHOD_STORE => {
            if compressed.len() != entry.uncompressed_size {
                return Err("stored release zip size mismatch".into());
            }
            compressed.to_vec()
        }
        ZIP_METHOD_DEFLATE => {
            let mut decoder = DeflateDecoder::new(compressed);
            let mut out = Vec::with_capacity(entry.uncompressed_size.min(1024 * 1024));
            let limit = (entry.uncompressed_size as u64).saturating_add(1);
            decoder
                .by_ref()
                .take(limit)
                .read_to_end(&mut out)
                .map_err(|_| "release zip deflate decompression failed")?;
            if out.len() != entry.uncompressed_size {
                return Err("release zip decompressed size mismatch".into());
            }
            out
        }
        _ => return Err("release zip compression method is unsupported".into()),
    };

    if crc32_ieee(&extracted) != entry.crc32 {
        return Err("release zip CRC-32 verification failed".into());
    }
    Ok(extracted)
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Result<u16, String> {
    let slice = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| "release zip truncated".to_owned())?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| "release zip truncated".to_owned())?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use std::io::Write;

    use flate2::{
        Compression,
        write::{DeflateEncoder, GzEncoder},
    };

    use super::*;

    pub(crate) fn build_tar_gz(entries: &[(&str, u8, &[u8])]) -> Result<Vec<u8>, std::io::Error> {
        let mut tar = Vec::new();
        for &(path, typeflag, data) in entries {
            let mut header = [0_u8; TAR_BLOCK_SIZE];
            let name_bytes = path.as_bytes();
            header[..name_bytes.len()].copy_from_slice(name_bytes);
            header[100..108].copy_from_slice(b"0000755\0");
            header[108..116].copy_from_slice(b"0000000\0");
            header[116..124].copy_from_slice(b"0000000\0");
            let size_octal = format!("{:011o}\0", data.len());
            header[124..136].copy_from_slice(size_octal.as_bytes());
            header[136..148].copy_from_slice(b"00000000000\0");
            header[148..156].fill(b' ');
            header[156] = typeflag;
            header[257..263].copy_from_slice(b"ustar\0");
            header[263..265].copy_from_slice(b"00");
            let checksum: usize = header.iter().map(|&b| usize::from(b)).sum();
            let csum = format!("{checksum:06o}\0 ");
            header[148..156].copy_from_slice(csum.as_bytes());
            tar.extend_from_slice(&header);
            tar.extend_from_slice(data);
            let rem = data.len() % TAR_BLOCK_SIZE;
            if rem != 0 {
                tar.resize(tar.len() + (TAR_BLOCK_SIZE - rem), 0);
            }
        }
        tar.resize(tar.len() + TAR_BLOCK_SIZE * 2, 0);
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&tar)?;
        encoder.finish()
    }

    pub(crate) fn build_zip(
        entries: &[(&str, &[u8], u16, u32)],
    ) -> Result<Vec<u8>, std::io::Error> {
        let mut archive = Vec::new();
        let mut central = Vec::new();
        for &(name, data, method, external_attrs) in entries {
            let offset = u32::try_from(archive.len()).unwrap_or(0);
            let crc = crc32_ieee(data);
            let compressed = if method == ZIP_METHOD_DEFLATE {
                let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
                enc.write_all(data)?;
                enc.finish()?
            } else {
                data.to_vec()
            };
            let name_bytes = name.as_bytes();
            let name_len = u16::try_from(name_bytes.len()).unwrap_or(0);
            let comp_len = u32::try_from(compressed.len()).unwrap_or(0);
            let uncomp_len = u32::try_from(data.len()).unwrap_or(0);

            archive.extend_from_slice(&ZIP_LFH_SIG.to_le_bytes());
            archive.extend_from_slice(&20_u16.to_le_bytes());
            archive.extend_from_slice(&0_u16.to_le_bytes());
            archive.extend_from_slice(&method.to_le_bytes());
            archive.extend_from_slice(&0_u32.to_le_bytes());
            archive.extend_from_slice(&crc.to_le_bytes());
            archive.extend_from_slice(&comp_len.to_le_bytes());
            archive.extend_from_slice(&uncomp_len.to_le_bytes());
            archive.extend_from_slice(&name_len.to_le_bytes());
            archive.extend_from_slice(&0_u16.to_le_bytes());
            archive.extend_from_slice(name_bytes);
            archive.extend_from_slice(&compressed);

            central.extend_from_slice(&ZIP_CD_SIG.to_le_bytes());
            central.extend_from_slice(&0x031e_u16.to_le_bytes());
            central.extend_from_slice(&20_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&0_u32.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&comp_len.to_le_bytes());
            central.extend_from_slice(&uncomp_len.to_le_bytes());
            central.extend_from_slice(&name_len.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&external_attrs.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }
        let cd_offset = u32::try_from(archive.len()).unwrap_or(0);
        let cd_size = u32::try_from(central.len()).unwrap_or(0);
        let count = u16::try_from(entries.len()).unwrap_or(0);
        archive.extend_from_slice(&central);
        archive.extend_from_slice(&ZIP_EOCD_SIG.to_le_bytes());
        archive.extend_from_slice(&0_u16.to_le_bytes());
        archive.extend_from_slice(&0_u16.to_le_bytes());
        archive.extend_from_slice(&count.to_le_bytes());
        archive.extend_from_slice(&count.to_le_bytes());
        archive.extend_from_slice(&cd_size.to_le_bytes());
        archive.extend_from_slice(&cd_offset.to_le_bytes());
        archive.extend_from_slice(&0_u16.to_le_bytes());
        Ok(archive)
    }
}

#[cfg(test)]
mod tests {
    use super::{test_helpers::*, *};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn tar_gz_extraction_accepts_clean_archive_and_refuses_traversal_symlinks_and_duplicates()
    -> TestResult {
        let payload = b"\x7fELF-fake-sigy-binary-v1.2.0";
        let good = build_tar_gz(&[
            ("sigy-1.2.0-x86_64-unknown-linux-gnu/", b'5', &[]),
            (
                "sigy-1.2.0-x86_64-unknown-linux-gnu/LICENSE",
                b'0',
                b"Apache-2.0",
            ),
            ("sigy-1.2.0-x86_64-unknown-linux-gnu/sigy", b'0', payload),
        ])?;
        let extracted = extract_release_binary(
            "sigy-1.2.0-x86_64-unknown-linux-gnu.tar.gz",
            &good,
            "x86_64-unknown-linux-gnu",
        )?;
        assert_eq!(extracted, payload);

        // Path traversal, symlink, duplicate target, missing binary, wrong extension all refused.
        let traversal = build_tar_gz(&[("../sigy", b'0', payload)])?;
        assert!(
            extract_release_binary(
                "sigy-1.2.0-x86_64-unknown-linux-gnu.tar.gz",
                &traversal,
                "x86_64-unknown-linux-gnu",
            )
            .is_err()
        );
        let symlink = build_tar_gz(&[("sigy", b'2', &[])])?;
        assert!(
            extract_release_binary(
                "sigy-1.2.0-x86_64-unknown-linux-gnu.tar.gz",
                &symlink,
                "x86_64-unknown-linux-gnu",
            )
            .is_err()
        );
        let duplicate = build_tar_gz(&[("sigy", b'0', payload), ("top/sigy", b'0', payload)])?;
        assert!(
            extract_release_binary(
                "sigy-1.2.0-x86_64-unknown-linux-gnu.tar.gz",
                &duplicate,
                "x86_64-unknown-linux-gnu",
            )
            .is_err()
        );
        let missing = build_tar_gz(&[("README.md", b'0', b"hello")])?;
        assert!(
            extract_release_binary(
                "sigy-1.2.0-x86_64-unknown-linux-gnu.tar.gz",
                &missing,
                "x86_64-unknown-linux-gnu",
            )
            .is_err()
        );
        assert!(
            extract_release_binary(
                "sigy-1.2.0-x86_64-unknown-linux-gnu.zip",
                &good,
                "x86_64-unknown-linux-gnu",
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn zip_extraction_supports_store_and_deflate_and_refuses_bad_crc_symlinks_and_traversal()
    -> TestResult {
        let payload = b"MZ-fake-sigy-windows-binary-v1.2.0-repeated-repeated-repeated";
        let stored = build_zip(&[
            (
                "sigy-1.2.0-x86_64-pc-windows-msvc/NOTICE",
                b"notice",
                ZIP_METHOD_STORE,
                0,
            ),
            (
                "sigy-1.2.0-x86_64-pc-windows-msvc/sigy.exe",
                payload,
                ZIP_METHOD_STORE,
                0o100_755 << 16,
            ),
        ])?;
        assert_eq!(
            extract_release_binary(
                "sigy-1.2.0-x86_64-pc-windows-msvc.zip",
                &stored,
                "x86_64-pc-windows-msvc",
            )?,
            payload
        );

        let deflated = build_zip(&[("sigy.exe", payload, ZIP_METHOD_DEFLATE, 0o100_755 << 16)])?;
        assert_eq!(
            extract_release_binary(
                "sigy-1.2.0-x86_64-pc-windows-msvc.zip",
                &deflated,
                "x86_64-pc-windows-msvc",
            )?,
            payload
        );

        // Corrupt a byte inside the stored payload -> CRC-32 check fails.
        let mut bad_crc = stored.clone();
        let needle = b"MZ-fake";
        let pos = bad_crc
            .windows(needle.len())
            .position(|window| window == needle)
            .ok_or("payload offset not found")?;
        bad_crc[pos] ^= 0xff;
        assert!(
            extract_release_binary(
                "sigy-1.2.0-x86_64-pc-windows-msvc.zip",
                &bad_crc,
                "x86_64-pc-windows-msvc",
            )
            .is_err()
        );

        // Symlink attribute and traversal paths are refused.
        let zip_symlink = build_zip(&[("sigy.exe", payload, ZIP_METHOD_STORE, 0o120_777 << 16)])?;
        assert!(
            extract_release_binary(
                "sigy-1.2.0-x86_64-pc-windows-msvc.zip",
                &zip_symlink,
                "x86_64-pc-windows-msvc",
            )
            .is_err()
        );
        let zip_traversal = build_zip(&[("..\\sigy.exe", payload, ZIP_METHOD_STORE, 0)])?;
        assert!(
            extract_release_binary(
                "sigy-1.2.0-x86_64-pc-windows-msvc.zip",
                &zip_traversal,
                "x86_64-pc-windows-msvc",
            )
            .is_err()
        );
        Ok(())
    }
}
