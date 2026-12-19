//! Signing and checking from a terminal. Keys are base64url seed files.
//!
//!   zorp-pkg keygen <seed-file>                       new key, prints its public key
//!   zorp-pkg cert --root <seed> --key-id ID --release-pub PUB --not-after UNIX
//!   zorp-pkg sign --key <seed> --key-id ID [--revocations] <file.json>   signs in place
//!   zorp-pkg verify --root-pub PUB [--root-pub PUB2] --cert <cert.json> <package-dir>
//!   zorp-pkg install --root-pub PUB [--root-pub PUB2] --cert <cert.json> --store <dir> <package-dir>
//!
//! `--root-pub` may be repeated: a certificate signed by any of the given roots is accepted.
//!
//! The production root key belongs on a hardware token. This reads a seed file, so use it only
//! with throwaway keys until a token backend exists.

use std::process::exit;
use zorp_model_pkg::manifest::{verify_files, Manifest, MANIFEST_FILE};
use zorp_model_pkg::store::{Store, Trust};
use zorp_model_pkg::trust::{self, KeyCert};

fn die(m: impl std::fmt::Display) -> ! {
    eprintln!("error: {m}");
    exit(1)
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn need(args: &[String], name: &str) -> String {
    flag(args, name).unwrap_or_else(|| die(format!("missing {name}")))
}

fn last(args: &[String]) -> String {
    args.last().cloned().unwrap_or_else(|| die("missing path"))
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn read(p: &str) -> String {
    std::fs::read_to_string(p).unwrap_or_else(|e| die(format!("{p}: {e}")))
}

fn ok<T>(r: zorp_model_pkg::Result<T>) -> T {
    r.unwrap_or_else(|e| die(e))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().cloned() else {
        die("usage: zorp-pkg keygen|cert|sign|verify|install")
    };
    match cmd.as_str() {
        "keygen" => {
            let (sk, seed) = trust::new_key();
            let path = last(&args);
            std::fs::write(&path, format!("{seed}\n")).unwrap_or_else(|e| die(e));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            }
            println!("{}", trust::public_b64(&sk.verifying_key()));
        }
        "cert" => {
            let root = ok(trust::seed_to_key(&read(&need(&args, "--root"))));
            let rel = ok(trust::parse_public(&need(&args, "--release-pub")));
            let na = need(&args, "--not-after")
                .parse()
                .unwrap_or_else(|_| die("--not-after must be unix seconds"));
            let c = ok(trust::issue_cert(&root, &need(&args, "--key-id"), &rel, na));
            println!("{}", serde_json::to_string_pretty(&c).unwrap());
        }
        "sign" => {
            let sk = ok(trust::seed_to_key(&read(&need(&args, "--key"))));
            let domain = if args.iter().any(|a| a == "--revocations") {
                trust::REVOCATIONS_DOMAIN
            } else {
                trust::MANIFEST_DOMAIN
            };
            let path = last(&args);
            let mut doc: serde_json::Value =
                ok(serde_json::from_str(&read(&path)).map_err(Into::into));
            ok(trust::sign_doc(
                domain,
                &sk,
                &need(&args, "--key-id"),
                &mut doc,
            ));
            std::fs::write(&path, serde_json::to_string_pretty(&doc).unwrap() + "\n")
                .unwrap_or_else(|e| die(e));
        }
        "verify" | "install" => {
            let roots: Vec<_> = args
                .windows(2)
                .filter(|w| w[0] == "--root-pub")
                .map(|w| ok(trust::parse_public(&w[1])))
                .collect();
            if roots.is_empty() {
                die("missing --root-pub");
            }
            let cert: KeyCert =
                ok(serde_json::from_str(&read(&need(&args, "--cert"))).map_err(Into::into));
            let dir = std::path::PathBuf::from(last(&args));
            let t = Trust {
                roots: &roots,
                cert: &cert,
            };
            if cmd == "install" {
                let v = ok(Store::new(need(&args, "--store")).install(&dir, &t, now()));
                println!("installed {v}");
            } else {
                let doc: serde_json::Value = ok(serde_json::from_str(&read(
                    &dir.join(MANIFEST_FILE).to_string_lossy(),
                ))
                .map_err(Into::into));
                let m = ok(Manifest::from_value(&doc));
                let rel = ok(trust::open_cert(&roots, &cert, now()));
                ok(trust::verify_doc(
                    trust::MANIFEST_DOMAIN,
                    &rel,
                    &cert.key_id,
                    &doc,
                ));
                ok(m.check_compat());
                ok(verify_files(&dir, &m));
                println!("ok {} {}", m.id, m.version);
            }
        }
        _ => die("unknown command"),
    }
}
