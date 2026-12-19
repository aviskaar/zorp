//! Poll a registry and install what is newer.
//!
//! The registry is static files, so there is no server logic to trust:
//!   `<base>/v1/release-cert.json`  the release key's certificate (checked against the pinned roots)
//!   `<base>/v1/revocations.json`   signed revocation list (optional)
//!   `<base>/v1/index.json`         `{"models":[{"id","version","manifest_url"}]}`
//! The index is not signed because nothing it says is trusted: a manifest is verified by its own
//! signature, artifacts by the manifest's hashes, and an older version is refused by the store.
//! A bad index can only waste a download or withhold an update, which a CDN could do anyway.

use crate::{failed, CoreError};
use serde_json::Value;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use zorp_model_pkg::manifest::{Artifact, Manifest, MANIFEST_FILE, MODEL_FILE, TOKENIZER_FILE};
use zorp_model_pkg::store::{Store, Trust};
use zorp_model_pkg::trust::KeyCert;
use zorp_model_pkg::VerifyingKey;

const SMALL: u64 = 1 << 20; // index, certificate, revocations and manifests are all well under 1 MiB

fn get(url: &str, limit: u64) -> Result<Vec<u8>, CoreError> {
    let mut buf = Vec::new();
    let resp = ureq::get(url)
        .timeout(std::time::Duration::from_secs(30))
        .call()
        .map_err(failed)?;
    resp.into_reader()
        .take(limit + 1)
        .read_to_end(&mut buf)
        .map_err(failed)?;
    if buf.len() as u64 > limit {
        return Err(failed(format!("{url} is larger than {limit} bytes")));
    }
    Ok(buf)
}

/// None means the registry has no such file (a 404); any other failure is an error.
fn get_optional(url: &str) -> Result<Option<Vec<u8>>, CoreError> {
    match ureq::get(url)
        .timeout(std::time::Duration::from_secs(30))
        .call()
    {
        Err(ureq::Error::Status(404, _)) => Ok(None),
        _ => get(url, SMALL).map(Some),
    }
}

/// Where to try fetching an artifact from, in order. Production uses the manifest's own urls;
/// tests point it at a loopback server because a manifest may only name https urls.
pub(crate) type UrlsFor<'a> = &'a dyn Fn(&Artifact, &str) -> Vec<String>;

pub(crate) fn manifest_urls(a: &Artifact, _file: &str) -> Vec<String> {
    a.urls.clone()
}

fn download(urls: &[String], limit: u64, dest: &Path) -> Result<(), CoreError> {
    let mut last = failed("no download urls");
    for u in urls {
        let attempt = (|| {
            let resp = ureq::get(u)
                .timeout(std::time::Duration::from_secs(600))
                .call()
                .map_err(failed)?;
            let mut f = fs::File::create(dest).map_err(failed)?;
            let n =
                std::io::copy(&mut resp.into_reader().take(limit + 1), &mut f).map_err(failed)?;
            f.flush().map_err(failed)?;
            if n > limit {
                return Err(failed(format!("{u} is larger than the manifest says")));
            }
            Ok(())
        })();
        match attempt {
            Ok(()) => return Ok(()),
            Err(e) => last = e,
        }
    }
    Err(last)
}

pub(crate) fn poll(
    store: &Store,
    roots: &[VerifyingKey],
    base: &str,
    work: &Path,
    urls_for: UrlsFor,
    now: u64,
    allow_downloads: bool,
) -> Result<Vec<String>, CoreError> {
    let v1 = format!("{}/v1", base.trim_end_matches('/'));
    let cert: KeyCert =
        serde_json::from_slice(&get(&format!("{v1}/release-cert.json"), SMALL)?).map_err(failed)?;
    let t = Trust { roots, cert: &cert };
    let mut notes = vec![];

    // Revocations first, so a revoked version is never reinstalled below.
    if let Some(body) = get_optional(&format!("{v1}/revocations.json"))? {
        let list: Value = serde_json::from_slice(&body).map_err(failed)?;
        for (id, o) in store.apply_revocations(&list, &t, now)? {
            notes.push(format!("{id}: revocations applied ({o:?})"));
        }
    }

    let index: Value =
        serde_json::from_slice(&get(&format!("{v1}/index.json"), SMALL)?).map_err(failed)?;
    for entry in index["models"].as_array().cloned().unwrap_or_default() {
        let (Some(id), Some(ver), Some(murl)) = (
            entry["id"].as_str(),
            entry["version"].as_str(),
            entry["manifest_url"].as_str(),
        ) else {
            notes.push("index entry skipped: malformed".into());
            continue;
        };
        let newer = match (
            zorp_model_pkg::manifest::parse_version(ver),
            store
                .active(id)
                .and_then(|a| zorp_model_pkg::manifest::parse_version(&a)),
        ) {
            (Some(n), Some(a)) => n > a,
            (Some(_), None) => true,
            _ => false,
        };
        if !newer {
            continue;
        }
        // The list applied above is verified, so a version it names is never worth downloading.
        if store.is_revoked(id, ver) {
            notes.push(format!("{id}: {ver} skipped (revoked)"));
            continue;
        }
        if !allow_downloads {
            notes.push(format!(
                "{id}: {ver} available, waiting for an unmetered network"
            ));
            continue;
        }
        notes.push(
            match fetch_and_install(store, &t, id, murl, work, urls_for, now) {
                Ok(v) => format!("{id}: installed {v}"),
                Err(e) => format!("{id}: {ver} not installed ({e})"),
            },
        );
    }
    Ok(notes)
}

fn fetch_and_install(
    store: &Store,
    t: &Trust,
    id: &str,
    manifest_url: &str,
    work: &Path,
    urls_for: UrlsFor,
    now: u64,
) -> Result<String, CoreError> {
    let body = get(manifest_url, SMALL)?;
    let doc: Value = serde_json::from_slice(&body).map_err(failed)?;
    let m = Manifest::from_value(&doc)?;
    if m.id != id {
        return Err(failed("manifest id does not match the index"));
    }
    let stage = work.join(format!("stage-{}-{}", m.id, m.version));
    let _ = fs::remove_dir_all(&stage);
    fs::create_dir_all(&stage).map_err(failed)?;
    let result = (|| {
        fs::write(stage.join(MANIFEST_FILE), &body).map_err(failed)?;
        download(
            &urls_for(&m.model.artifact, MODEL_FILE),
            m.model.artifact.size_bytes,
            &stage.join(MODEL_FILE),
        )?;
        download(
            &urls_for(&m.tokenizer.artifact, TOKENIZER_FILE),
            m.tokenizer.artifact.size_bytes,
            &stage.join(TOKENIZER_FILE),
        )?;
        Ok(store.install(&stage, t, now)?)
    })();
    let _ = fs::remove_dir_all(&stage);
    result
}

/// Test hook: poll with artifact urls rewritten to a loopback server.
#[doc(hidden)]
pub fn poll_with_urls(
    core: &crate::ZorpCore,
    base: &str,
    work: &Path,
    urls_for: &dyn Fn(&Artifact, &str) -> Vec<String>,
    allow_downloads: bool,
) -> Result<Vec<String>, CoreError> {
    poll(
        &core.store,
        &core.roots,
        base,
        work,
        urls_for,
        crate::now(),
        allow_downloads,
    )
}
