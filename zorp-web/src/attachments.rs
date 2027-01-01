//! Files a person attaches to a message.
//!
//! They come with the turn that sends them (`POST /api/sessions/:id/turn`),
//! so there is no upload to lose track of and nothing is written for a
//! message that never goes. Each one is saved under
//! `<workspace>/scratch/attachments`, where the turn's own file tools can
//! read it, and an image is also given to the model to look at.
//!
//! The bytes are a stranger's. They are written and never run, the client
//! names a file and never a place, and what counts as an image is read from
//! the bytes. An attachment changes nothing about what the turn may do. See
//! docs/decisions/0177-attachments-are-workspace-files.md.

use axum::http::StatusCode;
use base64::Engine;
use serde::Deserialize;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use zorp_agent::ContentPart;

pub const MAX_FILES: usize = 10;
pub const MAX_FILE_BYTES: usize = 20 * 1024 * 1024;
/// All the files of one message together. The request is held in memory
/// while it is read, so ten files of the largest size are not taken at once.
pub const MAX_TOTAL_BYTES: usize = 50 * 1024 * 1024;
/// The turn route's body limit: the total above as base64, and room for the
/// message.
pub const MAX_BODY_BYTES: usize = 70 * 1024 * 1024;
pub const TOO_LARGE: &str =
    "the attachments are too large: up to 20 MB for one file and 50 MB for one message";

const DIR: &str = "attachments";
/// Leaves room under the 255 bytes a file name may have for a `-12`.
const MAX_NAME_BYTES: usize = 180;

#[derive(Deserialize)]
pub struct Upload {
    /// What the file was called. A label: it never picks a directory.
    name: String,
    /// The file, base64.
    data: String,
}

pub type Refusal = (StatusCode, String);

/// The files of one message, saved. Dropping it without calling
/// [`Saved::keep`] takes them off the disk again, so a message that is
/// refused leaves nothing behind.
#[derive(Default)]
pub struct Saved {
    parts: Vec<ContentPart>,
    written: Vec<PathBuf>,
}

impl Saved {
    /// The parts to put after the message's text.
    pub fn keep(mut self) -> Vec<ContentPart> {
        self.written.clear();
        std::mem::take(&mut self.parts)
    }
}

impl Drop for Saved {
    fn drop(&mut self) {
        for path in &self.written {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Check every file, then save them all under `workspace`. Blocking.
pub fn save(workspace: &Path, uploads: Vec<Upload>) -> Result<Saved, Refusal> {
    let mut saved = Saved::default();
    if uploads.is_empty() {
        return Ok(saved);
    }
    if uploads.len() > MAX_FILES {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("a message can carry up to {MAX_FILES} files"),
        ));
    }
    let mut files = Vec::with_capacity(uploads.len());
    let mut total = 0;
    for upload in uploads {
        let name = safe_name(&upload.name);
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(upload.data)
            .map_err(|_| {
                (
                    StatusCode::BAD_REQUEST,
                    format!("{name} did not arrive as base64"),
                )
            })?;
        total += bytes.len();
        if bytes.len() > MAX_FILE_BYTES || total > MAX_TOTAL_BYTES {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, TOO_LARGE.into()));
        }
        files.push((name, bytes));
    }

    let dir = attachments_dir(workspace).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("could not save the attachments: {e}"),
        )
    })?;
    for (name, bytes) in files {
        let name = write_new(&dir, &name, &bytes, &mut saved.written).map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("could not save {name}: {e}"),
            )
        })?;
        saved.parts.push(ContentPart::File {
            path: format!("{}/{DIR}/{name}", crate::workspace::SCRATCH),
        });
        saved
            .parts
            .extend(zorp_agent::image_input::image_part(bytes));
    }
    Ok(saved)
}

/// `<workspace>/scratch/attachments`, made if it is missing.
///
/// A model can write in the workspace, so either directory could be a link
/// it left there. Following one would put a person's file wherever the link
/// says, so a directory that resolves outside the workspace is refused.
fn attachments_dir(workspace: &Path) -> std::io::Result<PathBuf> {
    let root = workspace.canonicalize()?;
    let mut dir = root.clone();
    for part in [crate::workspace::SCRATCH, DIR] {
        dir.push(part);
        std::fs::create_dir_all(&dir)?;
        dir = dir.canonicalize()?;
        if !dir.starts_with(&root) {
            return Err(std::io::Error::other(format!(
                "{part} is a link that leaves the workspace"
            )));
        }
    }
    Ok(dir)
}

/// Write `bytes` to a new file called `name`, or `name-2` and so on when it
/// is taken. `create_new` never follows a link and never replaces a file.
fn write_new(
    dir: &Path,
    name: &str,
    bytes: &[u8],
    written: &mut Vec<PathBuf>,
) -> std::io::Result<String> {
    for n in 1u32.. {
        let candidate = match n {
            1 => name.to_string(),
            n => {
                let (stem, ext) = split_ext(name);
                format!("{stem}-{n}{ext}")
            }
        };
        let path = dir.join(&candidate);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                written.push(path);
                file.write_all(bytes)?;
                return Ok(candidate);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    unreachable!("the loop ends only by returning")
}

/// `("report", ".pdf")`. The dot stays with the extension.
fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(at) if at > 0 => name.split_at(at),
        _ => (name, ""),
    }
}

/// One plain file name out of whatever the client sent.
///
/// The last component only, with the characters no file system or terminal
/// treats as ordinary taken out, never hidden, never `.` or `..`, and never a
/// device name on Windows.
fn safe_name(claimed: &str) -> String {
    let last = claimed.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = zorp_agent::title::scrub(last)
        .chars()
        .map(|c| if r#":*?"<>|"#.contains(c) { '_' } else { c })
        .collect();
    let clean = clean
        .trim_start_matches(['.', ' '])
        .trim_end_matches(['.', ' ']);
    if clean.is_empty() {
        return "file".into();
    }
    let (stem, ext) = split_ext(clean);
    // An "extension" this long is a sentence with a dot in it.
    let (stem, ext) = if ext.len() > 20 {
        (clean, "")
    } else {
        (stem, ext)
    };
    let mut end = stem.len().min(MAX_NAME_BYTES);
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    let stem = stem[..end].trim_end();
    let device = stem.split('.').next().unwrap_or_default().to_uppercase();
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (device.len() == 4
            && (device.starts_with("COM") || device.starts_with("LPT"))
            && device.ends_with(|c: char| c.is_ascii_digit()));
    format!("{}{stem}{ext}", if reserved { "_" } else { "" })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upload(name: &str, bytes: &[u8]) -> Upload {
        Upload {
            name: name.into(),
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(dir.join("scratch/attachments"))
            .map(|d| {
                d.map(|e| e.unwrap().file_name().into_string().unwrap())
                    .collect()
            })
            .unwrap_or_default();
        out.sort();
        out
    }

    #[test]
    fn a_name_is_one_plain_component() {
        for (claimed, expected) in [
            ("report.pdf", "report.pdf"),
            (
                "Screenshot 2026-12-29 at 9.41.png",
                "Screenshot 2026-12-29 at 9.41.png",
            ),
            ("../../etc/passwd", "passwd"),
            ("..\\..\\windows\\win.ini", "win.ini"),
            ("/abs/path/a.txt", "a.txt"),
            ("..", "file"),
            ("", "file"),
            ("dir/", "file"),
            (".env", "env"),
            ("a\nb\0c\u{202e}d.txt", "abcd.txt"),
            ("a:b*c?.txt", "a_b_c_.txt"),
            ("con.txt", "_con.txt"),
            ("COM1", "_COM1"),
            ("trailing. . ", "trailing"),
        ] {
            assert_eq!(safe_name(claimed), expected, "{claimed:?}");
        }
        let long = safe_name(&format!("{}.pdf", "é".repeat(400)));
        assert!(long.len() <= 200 && long.ends_with(".pdf"), "{long}");
    }

    #[test]
    fn a_taken_name_gets_a_number_and_nothing_is_replaced() {
        let ws = tempfile::tempdir().unwrap();
        save(ws.path(), vec![upload("a.txt", b"one")])
            .unwrap()
            .keep();
        let parts = save(
            ws.path(),
            vec![upload("a.txt", b"two"), upload("a.txt", b"three")],
        )
        .unwrap()
        .keep();
        assert_eq!(names(ws.path()), ["a-2.txt", "a-3.txt", "a.txt"]);
        let read = |n: &str| std::fs::read(ws.path().join("scratch/attachments").join(n)).unwrap();
        assert_eq!(read("a.txt"), b"one");
        assert_eq!(read("a-3.txt"), b"three");
        assert_eq!(
            parts[1],
            ContentPart::File {
                path: "scratch/attachments/a-3.txt".into()
            }
        );
    }

    #[test]
    fn only_bytes_that_are_an_image_become_one() {
        let ws = tempfile::tempdir().unwrap();
        let parts = save(
            ws.path(),
            vec![upload("notes.png", b"%PDF-1.7"), upload("x.bin", b"GIF89a")],
        )
        .unwrap()
        .keep();
        assert_eq!(parts.len(), 3, "{parts:?}");
        assert!(
            matches!(&parts[2], ContentPart::Image { mime_type, .. } if mime_type == "image/gif")
        );
    }

    #[test]
    fn over_a_limit_nothing_is_saved() {
        let ws = tempfile::tempdir().unwrap();
        let refused = |uploads| save(ws.path(), uploads).err().unwrap();

        let many = (0..=MAX_FILES).map(|_| upload("a", b"x")).collect();
        assert_eq!(refused(many).0, StatusCode::BAD_REQUEST);

        let big = vec![0u8; MAX_FILE_BYTES + 1];
        let (status, said) = refused(vec![upload("a", b"x"), upload("b", &big)]);
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(said.contains("20 MB"), "{said}");

        let full = &big[1..];
        let three = vec![upload("a", full), upload("b", full), upload("c", full)];
        assert_eq!(refused(three).0, StatusCode::PAYLOAD_TOO_LARGE);

        let bad = Upload {
            name: "a.txt".into(),
            data: "not base64!".into(),
        };
        assert_eq!(refused(vec![bad]).0, StatusCode::BAD_REQUEST);
        assert!(names(ws.path()).is_empty());
    }

    #[test]
    fn files_for_a_message_that_is_not_sent_are_taken_away() {
        let ws = tempfile::tempdir().unwrap();
        drop(save(ws.path(), vec![upload("a.txt", b"x")]).unwrap());
        assert!(names(ws.path()).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_workspace_is_not_followed() {
        for link in ["scratch", "scratch/attachments"] {
            let ws = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            let at = ws.path().join(link);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(outside.path(), &at).unwrap();
            assert!(save(ws.path(), vec![upload("a.txt", b"x")]).is_err());
            assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
        }
    }
}
