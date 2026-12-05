//! Signed, self-contained exports of a document.
//!
//! An export is one JSON file:
//!
//! ```text
//! {
//!   "format": "human-text-editor/export",
//!   "version": 1,
//!   "signature": { "algorithm": "ed25519", "public_key": …, "fingerprint": …, "value": … },
//!   "payload": { title, doc, records, segments, media, … }
//! }
//! ```
//!
//! The signature covers the exact bytes of `payload` as they appear in the
//! file, so any change to them (a character, a timestamp, a verdict, a
//! media byte, even whitespace) makes it fail. The private half of the key
//! never leaves the exporting machine; the public half travels in the file.
//!
//! What a valid signature proves is that the payload is unchanged since the
//! holder of that key signed it. Anyone can make a key, so whoever reads an
//! export compares the fingerprint against the one the author gave them.

use crate::doc::Doc;
use crate::provenance::Record;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hte_media::{MediaKind, Segment};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

pub const FORMAT: &str = "human-text-editor/export";
pub const VERSION: u32 = 1;
/// The file extension exports are saved with.
pub const EXTENSION: &str = "hte.json";
/// Prefixed to the payload before signing, so that a signature made for an
/// export can never be passed off as a signature over anything else.
const DOMAIN: &[u8] = b"human-text-editor export v1\0";

/// What an export holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Payload {
    pub title: String,
    pub exported_unix_ms: u64,
    pub app_version: String,
    pub doc: Doc,
    /// Every input record, ordered by id: also those of text deleted later.
    pub records: Vec<Record>,
    /// Audio/video segment descriptions. Empty when media was left out.
    pub segments: Vec<Segment>,
    pub media_included: bool,
    /// The segment files, when media is included.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media: Vec<MediaFile>,
    /// What recorded the document. Exports made before the iOS app existed
    /// do not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
}

/// The kind of machine an export was recorded on. It decides how the input
/// records are to be read: which layers exist, and what a missing one means.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// `macos`, `linux` or `ios`.
    pub platform: String,
    /// The device as it names itself, e.g. `iPhone17,1`. Empty when unknown.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device: String,
    /// The operating system's version, e.g. `27.0`. Empty when unknown.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub os_version: String,
}

impl Source {
    /// This machine.
    pub fn here() -> Source {
        Source {
            platform: std::env::consts::OS.into(),
            ..Source::default()
        }
    }

    pub fn is_ios(&self) -> bool {
        self.platform == "ios"
    }

    /// For people: `iPhone17,1 · iOS 27.0`, `macOS`, `Linux`.
    pub fn label(&self) -> String {
        let system = match self.platform.as_str() {
            "ios" => "iOS",
            "macos" => "macOS",
            "linux" => "Linux",
            other => other,
        };
        let system = if self.os_version.is_empty() {
            system.to_string()
        } else {
            format!("{system} {}", self.os_version)
        };
        if self.device.is_empty() {
            system
        } else {
            format!("{} · {system}", self.device)
        }
    }
}

/// One media file, at its path relative to the media directory.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MediaFile {
    pub path: String,
    /// Base64 of the file's bytes.
    pub data: String,
}

#[derive(Serialize, Deserialize)]
struct SignatureBlock {
    algorithm: String,
    /// Base64 of the 32-byte Ed25519 public key.
    public_key: String,
    /// For people to compare; recomputed from `public_key` when reading.
    fingerprint: String,
    /// Base64 of the 64-byte signature.
    value: String,
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    format: String,
    version: u32,
    signature: SignatureBlock,
    payload: Box<RawValue>,
}

/// An export that has been read and whose signature checked out.
#[derive(Debug)]
pub struct Verified {
    pub payload: Payload,
    pub fingerprint: String,
}

/// The fingerprint people compare: the first 80 bits of the SHA-256 of the
/// public key, as five groups of four hex digits.
pub fn fingerprint(key: &VerifyingKey) -> String {
    let digest = Sha256::digest(key.as_bytes());
    digest[..10]
        .chunks(2)
        .map(|pair| format!("{:02X}{:02X}", pair[0], pair[1]))
        .collect::<Vec<_>>()
        .join("-")
}

// ---- signing key ----------------------------------------------------------

/// This installation's signing key, created on first use.
pub struct Identity {
    key: SigningKey,
}

impl Identity {
    /// Load the key kept at `path`, or create one there. The file holds the
    /// 32-byte secret, hex-encoded, readable by its owner only.
    pub fn load_or_create(path: &Path) -> io::Result<Identity> {
        match fs::read_to_string(path) {
            Ok(text) => {
                let bytes = decode_hex(text.trim())
                    .filter(|b| b.len() == 32)
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("{} is not a signing key", path.display()),
                        )
                    })?;
                let mut secret = [0u8; 32];
                secret.copy_from_slice(&bytes);
                Ok(Identity {
                    key: SigningKey::from_bytes(&secret),
                })
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let mut secret = [0u8; 32];
                getrandom::getrandom(&mut secret).map_err(|e| io::Error::other(e.to_string()))?;
                if let Some(dir) = path.parent() {
                    fs::create_dir_all(dir)?;
                }
                let mut options = fs::OpenOptions::new();
                // Never replace a key that appeared in the meantime.
                options.write(true).create_new(true);
                #[cfg(unix)]
                std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
                match options.open(path) {
                    Ok(mut file) => {
                        file.write_all(encode_hex(&secret).as_bytes())?;
                        file.write_all(b"\n")?;
                        file.sync_all()?;
                        Ok(Identity {
                            key: SigningKey::from_bytes(&secret),
                        })
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        Self::load_or_create(path)
                    }
                    Err(error) => Err(error),
                }
            }
            Err(error) => Err(error),
        }
    }

    pub fn fingerprint(&self) -> String {
        fingerprint(&self.key.verifying_key())
    }
}

// ---- writing --------------------------------------------------------------

/// The media to embed: the segments whose files could all be read, the
/// files themselves, and the ids of segments left out because they could not.
pub struct CollectedMedia {
    pub segments: Vec<Segment>,
    pub files: Vec<MediaFile>,
    pub skipped: Vec<u64>,
}

/// Read the files behind `segments` from `media_root`, for embedding.
pub fn collect_media(media_root: &Path, segments: &[Segment]) -> CollectedMedia {
    let mut collected = CollectedMedia {
        segments: Vec::new(),
        files: Vec::new(),
        skipped: Vec::new(),
    };
    'segments: for segment in segments {
        let mut paths = Vec::new();
        match segment.kind {
            MediaKind::Audio | MediaKind::Motion => paths.push(segment.path.clone()),
            MediaKind::Video => {
                for frame in segment.video.iter().flat_map(|v| &v.frames) {
                    paths.push(segment.path.join(&frame.file));
                }
            }
        }
        let mut files = Vec::new();
        for rel in paths {
            let Ok(bytes) = fs::read(media_root.join(&rel)) else {
                collected.skipped.push(segment.id);
                continue 'segments;
            };
            files.push(MediaFile {
                path: portable_path(&rel),
                data: BASE64.encode(bytes),
            });
        }
        collected.segments.push(segment.clone());
        collected.files.extend(files);
    }
    collected
}

/// Serialize, sign and return the bytes of an export file.
pub fn to_bytes(payload: &Payload, identity: &Identity) -> io::Result<Vec<u8>> {
    let payload_json = serde_json::to_string_pretty(payload).map_err(io::Error::other)?;
    let signature = identity.key.sign(&signed_message(payload_json.as_bytes()));
    let public = identity.key.verifying_key();
    let envelope = Envelope {
        format: FORMAT.into(),
        version: VERSION,
        signature: SignatureBlock {
            algorithm: "ed25519".into(),
            public_key: BASE64.encode(public.as_bytes()),
            fingerprint: fingerprint(&public),
            value: BASE64.encode(signature.to_bytes()),
        },
        payload: RawValue::from_string(payload_json).map_err(io::Error::other)?,
    };
    let mut bytes = serde_json::to_vec_pretty(&envelope).map_err(io::Error::other)?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Write an export file atomically.
pub fn write(path: &Path, payload: &Payload, identity: &Identity) -> io::Result<()> {
    let bytes = to_bytes(payload, identity)?;
    let tmp = path.with_extension("tmp");
    let mut file = fs::File::create(&tmp)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    fs::rename(&tmp, path)
}

// ---- reading --------------------------------------------------------------

/// Why an export could not be opened.
#[derive(Debug, PartialEq, Eq)]
pub enum ReadError {
    /// Not an export file at all, or one this version cannot read.
    Unreadable(String),
    /// The signature does not match the content: the file was changed after
    /// it was signed.
    Modified,
    /// The signature is valid but the content is not something the viewer
    /// will open (e.g. a media path that leaves the media directory).
    Invalid(String),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::Unreadable(why) => write!(f, "This is not a readable export: {why}"),
            ReadError::Modified => write!(
                f,
                "This file was changed after it was signed, so it will not be opened."
            ),
            ReadError::Invalid(why) => write!(f, "The export is not valid: {why}"),
        }
    }
}

/// Read an export file and check its signature. Nothing in the payload is
/// looked at before the signature has been checked.
pub fn from_bytes(bytes: &[u8]) -> Result<Verified, ReadError> {
    let unreadable = |why: String| ReadError::Unreadable(why);
    let envelope: Envelope =
        serde_json::from_slice(bytes).map_err(|e| unreadable(e.to_string()))?;
    if envelope.format != FORMAT {
        return Err(unreadable(format!("unknown format {:?}", envelope.format)));
    }
    if envelope.version != VERSION {
        return Err(unreadable(format!(
            "version {} (this app reads version {VERSION})",
            envelope.version
        )));
    }
    let block = &envelope.signature;
    if block.algorithm != "ed25519" {
        return Err(unreadable(format!(
            "unknown signature algorithm {:?}",
            block.algorithm
        )));
    }
    let public: [u8; 32] = BASE64
        .decode(&block.public_key)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| unreadable("malformed public key".into()))?;
    let public =
        VerifyingKey::from_bytes(&public).map_err(|_| unreadable("invalid public key".into()))?;
    let signature: [u8; 64] = BASE64
        .decode(&block.value)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| unreadable("malformed signature".into()))?;
    let signature = Signature::from_bytes(&signature);

    let raw = envelope.payload.get();
    public
        .verify(&signed_message(raw.as_bytes()), &signature)
        .map_err(|_| ReadError::Modified)?;

    let payload: Payload =
        serde_json::from_str(raw).map_err(|e| ReadError::Invalid(e.to_string()))?;
    validate(&payload)?;
    Ok(Verified {
        payload,
        // Recomputed: the fingerprint written in the file is not trusted.
        fingerprint: fingerprint(&public),
    })
}

pub fn read(path: &Path) -> Result<Verified, ReadError> {
    let bytes = fs::read(path).map_err(|e| ReadError::Unreadable(e.to_string()))?;
    from_bytes(&bytes)
}

/// A signature only says who signed, not that they meant well: refuse
/// anything that would make the viewer touch files outside its own folder.
fn validate(payload: &Payload) -> Result<(), ReadError> {
    let invalid = |why: String| Err(ReadError::Invalid(why));
    for segment in &payload.segments {
        if !is_plain_relative(&segment.path) {
            return invalid(format!("segment path {}", segment.path.display()));
        }
        for frame in segment.video.iter().flat_map(|v| &v.frames) {
            if !is_plain_relative(Path::new(&frame.file)) {
                return invalid(format!("frame path {}", frame.file));
            }
        }
    }
    for file in &payload.media {
        if !is_plain_relative(Path::new(&file.path)) {
            return invalid(format!("media path {}", file.path));
        }
        if BASE64.decode(&file.data).is_err() {
            return invalid(format!("media file {} is not base64", file.path));
        }
    }
    if payload.doc.blocks.is_empty() {
        return invalid("the document has no blocks".into());
    }
    Ok(())
}

/// Write the embedded media files under `dir`, at their relative paths.
pub fn extract_media(payload: &Payload, dir: &Path) -> io::Result<()> {
    for file in &payload.media {
        let rel = Path::new(&file.path);
        if !is_plain_relative(rel) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("media path {}", file.path),
            ));
        }
        let bytes = BASE64.decode(&file.data).map_err(io::Error::other)?;
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, bytes)?;
    }
    Ok(())
}

// ---- helpers --------------------------------------------------------------

fn signed_message(payload: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(DOMAIN.len() + payload.len());
    message.extend_from_slice(DOMAIN);
    message.extend_from_slice(payload);
    message
}

/// Relative, and made of plain names only: no root, no `..`, no `.`.
fn is_plain_relative(path: &Path) -> bool {
    !path.as_os_str().is_empty() && path.components().all(|c| matches!(c, Component::Normal(_)))
}

/// A relative path with `/` separators, whatever the platform.
fn portable_path(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Where the viewer unpacks an export's media; removed when dropped.
pub struct ExtractedMedia {
    dir: PathBuf,
}

impl ExtractedMedia {
    pub fn new(payload: &Payload) -> io::Result<ExtractedMedia> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "human-text-editor-view-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir)?;
        let extracted = ExtractedMedia { dir };
        extract_media(payload, &extracted.dir)?;
        Ok(extracted)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

impl Drop for ExtractedMedia {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::{Pos, Style};
    use crate::provenance::{InputKind, Ledger};
    use hte_media::{AudioInfo, FrameInfo, MotionInfo, VideoInfo};

    #[test]
    fn a_source_is_labelled_with_what_it_says_and_no_more() {
        let source = |platform: &str, device: &str, os_version: &str| Source {
            platform: platform.into(),
            device: device.into(),
            os_version: os_version.into(),
        };
        assert_eq!(
            source("ios", "iPhone17,1", "27.0").label(),
            "iPhone17,1 · iOS 27.0"
        );
        assert_eq!(source("ios", "", "").label(), "iOS");
        assert_eq!(source("macos", "", "").label(), "macOS");
        assert_eq!(source("linux", "", "6.1").label(), "Linux 6.1");
        assert_eq!(source("freebsd", "", "").label(), "freebsd");
        assert!(source("ios", "", "").is_ios());
        assert!(!Source::here().is_ios());
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hte-export-test-{name}-{}-{}",
            std::process::id(),
            hte_sysevents::clock::uptime_ns()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn identity(dir: &Path) -> Identity {
        Identity::load_or_create(&dir.join("signing.key")).unwrap()
    }

    fn payload() -> Payload {
        let mut ledger = Ledger::new(Vec::new(), 0);
        let id = ledger.push_keyless(InputKind::Paste, "paste", 123);
        ledger.get_mut(id).unwrap().text = "hello".into();
        let mut doc = Doc::new();
        doc.insert(Pos::new(0, 0), "hello", Style::BOLD, id);
        Payload {
            title: "Essay".into(),
            exported_unix_ms: 1_700_000_000_000,
            app_version: "test".into(),
            doc,
            records: ledger.records_by_id(),
            segments: Vec::new(),
            media_included: false,
            media: Vec::new(),
            source: Some(Source::here()),
        }
    }

    fn segment(id: u64, kind: MediaKind, path: &str) -> Segment {
        Segment {
            id,
            kind,
            start_uptime_ns: 0,
            start_unix_ms: 0,
            duration_ms: 1000,
            keystroke_offsets_ms: vec![500],
            path: PathBuf::from(path),
            audio: (kind == MediaKind::Audio).then(|| AudioInfo {
                sample_rate: 48_000,
                channels: 1,
                peaks: vec![0.5],
            }),
            video: (kind == MediaKind::Video).then(|| VideoInfo {
                width: 2,
                height: 2,
                frames: vec![FrameInfo {
                    offset_ms: 0,
                    file: "0000.jpg".into(),
                }],
            }),
            motion: (kind == MediaKind::Motion).then_some(MotionInfo {
                sample_rate: 100,
                samples: 1,
            }),
        }
    }

    #[test]
    fn signed_export_round_trips() {
        let dir = temp_dir("roundtrip");
        let me = identity(&dir);
        let original = payload();
        let path = dir.join("essay.hte.json");
        write(&path, &original, &me).unwrap();

        let verified = read(&path).unwrap();
        assert_eq!(verified.payload, original);
        assert_eq!(verified.fingerprint, me.fingerprint());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn signing_key_is_kept_and_reused() {
        let dir = temp_dir("key");
        let first = identity(&dir).fingerprint();
        assert_eq!(identity(&dir).fingerprint(), first);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.join("signing.key"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let other = temp_dir("key-other");
        assert_ne!(identity(&other).fingerprint(), first);
        fs::remove_dir_all(&dir).unwrap();
        fs::remove_dir_all(&other).unwrap();
    }

    #[test]
    fn any_change_to_the_payload_is_detected() {
        let dir = temp_dir("tamper");
        let bytes = to_bytes(&payload(), &identity(&dir)).unwrap();
        let text = String::from_utf8(bytes).unwrap();

        // Change the text, a verdict-bearing field, and only whitespace.
        for (from, to) in [
            ("\"hello\"", "\"HELLO\""),
            ("\"Paste\"", "\"Key\""),
            ("\"title\": \"Essay\"", "\"title\":  \"Essay\""),
        ] {
            assert!(text.contains(from), "fixture lacks {from}");
            let edited = text.replacen(from, to, 1);
            assert_eq!(
                from_bytes(edited.as_bytes()).unwrap_err(),
                ReadError::Modified,
                "editing {from} went unnoticed"
            );
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn re_signing_with_another_key_changes_the_fingerprint() {
        let dir = temp_dir("resign");
        let author = identity(&dir.join("author"));
        let forger = identity(&dir.join("forger"));
        let mut forged = payload();
        forged.title = "Forged".into();
        let verified = from_bytes(&to_bytes(&forged, &forger).unwrap()).unwrap();
        assert_ne!(verified.fingerprint, author.fingerprint());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_fingerprint_written_in_the_file_is_not_trusted() {
        let dir = temp_dir("fp");
        let me = identity(&dir);
        let text = String::from_utf8(to_bytes(&payload(), &me).unwrap()).unwrap();
        let edited = text.replace(&me.fingerprint(), "AAAA-AAAA-AAAA-AAAA-AAAA");
        assert_eq!(
            from_bytes(edited.as_bytes()).unwrap().fingerprint,
            me.fingerprint()
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn not_an_export_is_unreadable() {
        for bytes in [
            &b"{}"[..],
            b"not json",
            br#"{"format":"other","version":1}"#,
        ] {
            assert!(matches!(from_bytes(bytes), Err(ReadError::Unreadable(_))));
        }
    }

    #[test]
    fn signed_paths_that_escape_the_media_folder_are_refused() {
        let dir = temp_dir("escape");
        let me = identity(&dir);
        for path in ["../outside.wav", "/etc/passwd", "audio/../../x.wav"] {
            let mut evil = payload();
            evil.media_included = true;
            evil.segments = vec![segment(1, MediaKind::Audio, path)];
            assert!(
                matches!(
                    from_bytes(&to_bytes(&evil, &me).unwrap()),
                    Err(ReadError::Invalid(_))
                ),
                "{path} was accepted"
            );
            let mut evil = payload();
            evil.media = vec![MediaFile {
                path: path.into(),
                data: String::new(),
            }];
            assert!(matches!(
                from_bytes(&to_bytes(&evil, &me).unwrap()),
                Err(ReadError::Invalid(_))
            ));
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn media_is_embedded_and_extracted() {
        let dir = temp_dir("media");
        let media_root = dir.join("media");
        fs::create_dir_all(media_root.join("audio")).unwrap();
        fs::create_dir_all(media_root.join("video/000002")).unwrap();
        fs::write(media_root.join("audio/000001.wav"), b"RIFF-audio").unwrap();
        fs::write(media_root.join("video/000002/0000.jpg"), b"\xFF\xD8jpeg").unwrap();
        fs::create_dir_all(media_root.join("motion")).unwrap();
        fs::write(media_root.join("motion/000001.json"), b"{}").unwrap();

        let segments = vec![
            segment(1, MediaKind::Audio, "audio/000001.wav"),
            segment(2, MediaKind::Video, "video/000002"),
            // Its file was never written: left out, not fatal.
            segment(3, MediaKind::Audio, "audio/000003.wav"),
            segment(1, MediaKind::Motion, "motion/000001.json"),
        ];
        let collected = collect_media(&media_root, &segments);
        assert_eq!(collected.skipped, vec![3]);
        let mut with_media = payload();
        with_media.segments = collected.segments;
        with_media.media = collected.files;
        with_media.media_included = true;
        assert_eq!(with_media.segments.len(), 3);
        assert_eq!(with_media.media.len(), 3);
        assert_eq!(with_media.media[1].path, "video/000002/0000.jpg");
        assert_eq!(with_media.media[2].path, "motion/000001.json");

        let verified = from_bytes(&to_bytes(&with_media, &identity(&dir)).unwrap()).unwrap();
        let extracted = ExtractedMedia::new(&verified.payload).unwrap();
        assert_eq!(
            fs::read(extracted.dir().join("audio/000001.wav")).unwrap(),
            b"RIFF-audio"
        );
        assert_eq!(
            fs::read(extracted.dir().join("video/000002/0000.jpg")).unwrap(),
            b"\xFF\xD8jpeg"
        );
        let extracted_dir = extracted.dir().to_path_buf();
        drop(extracted);
        assert!(!extracted_dir.exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
