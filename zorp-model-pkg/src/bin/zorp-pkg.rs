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
//! Hardware token (the key never leaves it): print the exact bytes to sign, sign them on the
//! token (scripts/sign-with-token.sh), then attach the raw 64-byte signature. The attach forms
//! verify against the given public key before writing anything.
//!
//!   zorp-pkg tbs cert --key-id ID --release-pub PUB --not-after UNIX > tbs.bin
//!   zorp-pkg tbs manifest|revocations <file.json> > tbs.bin
//!   zorp-pkg cert --root-pub PUB --sig-file SIG --key-id ID --release-pub PUB --not-after UNIX
//!   zorp-pkg sign --pub PUB --sig-file SIG --key-id ID [--revocations] <file.json>
//!
//! Seed files are for throwaway keys, and for the 0.1 interim roots (scripts/software-keys.sh,
//! ADR 0155). The production root otherwise lives on a YubiKey
//! (docs/hardware-token-signing.md).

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

fn read_bytes(p: &str) -> Vec<u8> {
    std::fs::read(p).unwrap_or_else(|e| die(format!("{p}: {e}")))
}

fn not_after(args: &[String]) -> u64 {
    need(args, "--not-after")
        .parse()
        .unwrap_or_else(|_| die("--not-after must be unix seconds"))
}

fn ok<T>(r: zorp_model_pkg::Result<T>) -> T {
    r.unwrap_or_else(|e| die(e))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().cloned() else {
        die("usage: zorp-pkg keygen|tbs|cert|sign|verify|install")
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
        "tbs" => {
            let what = args.get(1).map(String::as_str);
            let bytes = match what {
                Some("cert") => {
                    let rel = ok(trust::parse_public(&need(&args, "--release-pub")));
                    ok(trust::cert_tbs(
                        &need(&args, "--key-id"),
                        &rel,
                        not_after(&args),
                    ))
                }
                Some("manifest") | Some("revocations") => {
                    let domain = if what == Some("manifest") {
                        trust::MANIFEST_DOMAIN
                    } else {
                        trust::REVOCATIONS_DOMAIN
                    };
                    let doc: serde_json::Value =
                        ok(serde_json::from_str(&read(&last(&args))).map_err(Into::into));
                    ok(trust::doc_tbs(domain, &doc))
                }
                _ => die("usage: zorp-pkg tbs cert|manifest|revocations"),
            };
            use std::io::Write;
            std::io::stdout()
                .write_all(&bytes)
                .unwrap_or_else(|e| die(e));
        }
        "cert" => {
            let rel = ok(trust::parse_public(&need(&args, "--release-pub")));
            let (id, na) = (need(&args, "--key-id"), not_after(&args));
            let c = match flag(&args, "--sig-file") {
                Some(sig) => {
                    let root = ok(trust::parse_public(&need(&args, "--root-pub")));
                    ok(trust::attach_cert_sig(
                        &root,
                        &id,
                        &rel,
                        na,
                        &read_bytes(&sig),
                    ))
                }
                None => {
                    let root = ok(trust::seed_to_key(&read(&need(&args, "--root"))));
                    ok(trust::issue_cert(&root, &id, &rel, na))
                }
            };
            println!("{}", serde_json::to_string_pretty(&c).unwrap());
        }
        "sign" => {
            let domain = if args.iter().any(|a| a == "--revocations") {
                trust::REVOCATIONS_DOMAIN
            } else {
                trust::MANIFEST_DOMAIN
            };
            let path = last(&args);
            let mut doc: serde_json::Value =
                ok(serde_json::from_str(&read(&path)).map_err(Into::into));
            let id = need(&args, "--key-id");
            match flag(&args, "--sig-file") {
                Some(sig) => {
                    let vk = ok(trust::parse_public(&need(&args, "--pub")));
                    ok(trust::attach_doc_sig(
                        domain,
                        &vk,
                        &id,
                        &mut doc,
                        &read_bytes(&sig),
                    ))
                }
                None => {
                    let sk = ok(trust::seed_to_key(&read(&need(&args, "--key"))));
                    ok(trust::sign_doc(domain, &sk, &id, &mut doc))
                }
            }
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
