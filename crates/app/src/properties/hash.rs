// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! The SHA-256 checksum the user asks for: the file is read on one thread and hashed on
//! another, so disk and CPU work overlap.
//! The checksum the user asks for (SHA-256 by default; MD5 and SHA-1 to check a
//! published hash against): the file is read on one thread and hashed on another, so
//! disk and CPU work overlap. Nothing is hashed until the user clicks Calculate.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use sha1::Sha1;
use sha2::{Digest, Sha256};

/// Which checksum to calculate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum HashAlgo {
    #[default]
    Sha256,
    Md5,
    Sha1,
}

impl HashAlgo {
    pub(crate) const ALL: [Self; 3] = [Self::Sha256, Self::Md5, Self::Sha1];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Sha256 => "SHA-256",
            Self::Md5 => "MD5",
            Self::Sha1 => "SHA-1",
        }
    }
}

/// A running hash of whichever algorithm was asked for.
enum Hasher {
    Sha256(Sha256),
    Md5(md5::Context),
    Sha1(Sha1),
}

impl Hasher {
    fn new(algo: HashAlgo) -> Self {
        match algo {
            HashAlgo::Sha256 => Self::Sha256(Sha256::new()),
            HashAlgo::Md5 => Self::Md5(md5::Context::new()),
            HashAlgo::Sha1 => Self::Sha1(Sha1::new()),
        }
    }

    fn update(&mut self, data: &[u8]) {
        match self {
            Self::Sha256(h) => h.update(data),
            Self::Md5(h) => h.consume(data),
            Self::Sha1(h) => h.update(data),
        }
    }

    fn hex(self) -> String {
        match self {
            Self::Sha256(h) => arke_core::format::hex(&h.finalize()),
            Self::Md5(h) => format!("{:x}", h.finalize()),
            Self::Sha1(h) => arke_core::format::hex(&h.finalize()),
        }
    }
}

/// Whether `pasted` (any case, spaces ignored, as hashes are often grouped) is the
/// checksum `hex`. An empty paste verifies nothing.
pub(crate) fn hash_matches(hex: &str, pasted: &str) -> bool {
    let cleaned: String = pasted
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase();
    !cleaned.is_empty() && cleaned == hex.to_lowercase()
}

/// How much of a file a checksum reads at a time.
const HASH_BUFFER: usize = 1024 * 1024;
/// Buffers passed between the thread that reads a file and the one that hashes it.
const HASH_BUFFERS: usize = 3;

/// `algo` checksum of a file, in lowercase hex; `Ok(None)` when cancelled. `progress`
/// gets the percent read whenever it changes. Background thread, on demand only.
pub(super) fn hash_file(
    fs: &dyn arke_core::Fs,
    path: &Path,
    algo: HashAlgo,
    total: u64,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u8),
) -> std::io::Result<Option<String>> {
    hash_reader(fs.open_sequential(path)?, algo, total, cancel, progress)
}

/// Fills `buf` from `reader`; shorter only at the end of the data.
fn read_full(reader: &mut impl std::io::Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(filled)
}

/// Checksum of everything `reader` yields. One thread reads into a few big buffers while this one
/// hashes the previous, so disk and CPU work overlap. `total` only scales `progress`.
fn hash_reader<R: std::io::Read + Send>(
    mut reader: R,
    algo: HashAlgo,
    total: u64,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u8),
) -> std::io::Result<Option<String>> {
    use std::sync::mpsc;
    type Filled = std::io::Result<(Vec<u8>, usize)>;
    std::thread::scope(|scope| {
        let (full_tx, full_rx) = mpsc::sync_channel::<Filled>(HASH_BUFFERS);
        let (free_tx, free_rx) = mpsc::channel::<Vec<u8>>();
        for _ in 0..HASH_BUFFERS {
            let _ = free_tx.send(vec![0u8; HASH_BUFFER]);
        }
        scope.spawn(move || {
            // Ends when the other side drops its channel ends (done, failed or cancelled).
            while let Ok(mut buf) = free_rx.recv() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                match read_full(&mut reader, &mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if full_tx.send(Ok((buf, n))).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        let _ = full_tx.send(Err(err));
                        break;
                    }
                }
            }
        });
        let mut hasher = Hasher::new(algo);
        let (mut read, mut shown) = (0u64, 0u8);
        // The reader hanging up (end of the file) ends the loop.
        while let Ok(filled) = full_rx.recv() {
            if cancel.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let (buf, n) = filled?;
            hasher.update(&buf[..n]);
            let _ = free_tx.send(buf);
            read += n as u64;
            let percent =
                u8::try_from((read * 100).checked_div(total).unwrap_or(0).min(99)).unwrap_or(99);
            if percent != shown {
                shown = percent;
                progress(percent);
            }
        }
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        Ok(Some(hasher.hex()))
    })
}

#[cfg(test)]
mod hash_tests {
    use super::*;
    use std::io::{Cursor, Read};

    fn expected(data: &[u8]) -> String {
        arke_core::format::hex(&Sha256::digest(data))
    }

    fn hash(data: &[u8]) -> String {
        hash_algo(data, HashAlgo::Sha256)
    }

    fn hash_algo(data: &[u8], algo: HashAlgo) -> String {
        let cancel = AtomicBool::new(false);
        hash_reader(
            Cursor::new(data.to_vec()),
            algo,
            data.len() as u64,
            &cancel,
            &mut |_| {},
        )
        .expect("hashes")
        .expect("not cancelled")
    }

    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 % 251) as u8).collect()
    }

    #[test]
    fn known_vectors() {
        assert_eq!(
            hash(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hash(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn sizes_around_the_buffer_match_a_plain_hash() {
        for len in [
            0,
            1,
            HASH_BUFFER - 1,
            HASH_BUFFER,
            HASH_BUFFER + 1,
            2 * HASH_BUFFER,
            // More buffers than the pipeline holds, so they are recycled several times.
            (HASH_BUFFERS * 3) * HASH_BUFFER + 17,
        ] {
            let data = pattern(len);
            assert_eq!(hash(&data), expected(&data), "{len} bytes");
        }
    }

    /// A reader that returns a few bytes per call.
    struct Trickle(Cursor<Vec<u8>>);

    impl Read for Trickle {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(4099);
            self.0.read(&mut buf[..n])
        }
    }

    #[test]
    fn short_reads_still_fill_the_buffers() {
        let data = pattern(HASH_BUFFER + 12345);
        let cancel = AtomicBool::new(false);
        let got = hash_reader(
            Trickle(Cursor::new(data.clone())),
            HashAlgo::Sha256,
            0,
            &cancel,
            &mut |_| {},
        )
        .expect("hashes")
        .expect("not cancelled");
        assert_eq!(got, expected(&data));
    }

    #[test]
    fn progress_climbs_and_stays_below_100() {
        let data = pattern(5 * HASH_BUFFER);
        let cancel = AtomicBool::new(false);
        let mut seen = Vec::new();
        hash_reader(
            Cursor::new(data.clone()),
            HashAlgo::Sha256,
            data.len() as u64,
            &cancel,
            &mut |p| seen.push(p),
        )
        .expect("hashes");
        assert!(!seen.is_empty());
        assert!(seen.windows(2).all(|w| w[0] < w[1]), "{seen:?}");
        assert!(seen.iter().all(|&p| p <= 99), "{seen:?}");
    }

    #[test]
    fn cancelled_before_start_gives_none() {
        let cancel = AtomicBool::new(true);
        let data = pattern(3 * HASH_BUFFER);
        let got = hash_reader(Cursor::new(data), HashAlgo::Sha256, 0, &cancel, &mut |_| {})
            .expect("no error");
        assert_eq!(got, None);
    }

    #[test]
    fn cancelled_midway_gives_none() {
        let data = pattern(20 * HASH_BUFFER);
        let cancel = AtomicBool::new(false);
        let got = hash_reader(
            Cursor::new(data.clone()),
            HashAlgo::Sha256,
            data.len() as u64,
            &cancel,
            &mut |_| cancel.store(true, Ordering::Relaxed),
        )
        .expect("no error");
        assert_eq!(got, None);
    }

    /// Serves some bytes, then fails.
    struct Breaks(usize);

    impl Read for Breaks {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.0 == 0 {
                return Err(std::io::Error::other("disk gone"));
            }
            let n = buf.len().min(self.0);
            buf[..n].fill(7);
            self.0 -= n;
            Ok(n)
        }
    }

    #[test]
    fn a_read_error_is_returned() {
        let cancel = AtomicBool::new(false);
        let err = hash_reader(
            Breaks(HASH_BUFFER + 5),
            HashAlgo::Sha256,
            0,
            &cancel,
            &mut |_| {},
        )
        .expect_err("fails");
        assert_eq!(err.to_string(), "disk gone");
    }

    #[test]
    fn md5_and_sha1_known_vectors() {
        assert_eq!(
            hash_algo(b"abc", HashAlgo::Md5),
            "900150983cd24fb0d6963f7d28e17f72"
        );
        assert_eq!(
            hash_algo(b"", HashAlgo::Md5),
            "d41d8cd98f00b204e9800998ecf8427e"
        );
        assert_eq!(
            hash_algo(b"abc", HashAlgo::Sha1),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hash_algo(b"", HashAlgo::Sha1),
            "da39a3ee5e6b4b0d3255bfef95601890afd80709"
        );
        // Bigger than the pipeline, like the SHA-256 sizes test.
        let data = pattern(4 * HASH_BUFFER + 7);
        assert_eq!(
            hash_algo(&data, HashAlgo::Md5),
            format!("{:x}", md5::compute(&data))
        );
    }

    #[test]
    fn pasted_hash_verification() {
        let hex = hash_algo(b"abc", HashAlgo::Sha256);
        assert!(super::hash_matches(&hex, &hex.to_uppercase()));
        assert!(super::hash_matches(&hex, &format!("  {}  ", &hex)));
        assert!(!super::hash_matches(&hex, ""));
        assert!(!super::hash_matches(&hex, "ba7816bf"));
        assert!(!super::hash_matches(
            &hex,
            &hash_algo(b"abd", HashAlgo::Sha256)
        ));
    }
}
