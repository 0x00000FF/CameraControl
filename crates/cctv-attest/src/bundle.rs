use std::io::{Cursor, Write};

use cctv_core::config::TimestampService;
use data_encoding::{BASE64, HEXLOWER, HEXUPPER};
use zip::write::SimpleFileOptions;

use crate::readme::{self, Entry, Evidence};
use crate::reason::{Reason, Result};
use crate::types::Proof;
use crate::{bitcoin, hash, rfc3161, verify};

/// A ZIP with which others can check a recording without this software: the
/// digest in `sha256sum` format, every proof in its standard format, the
/// certificates of the timestamp authorities, and instructions in Korean,
/// English and Japanese.
///
/// `file_name` is the name under which the recording is handed out; the commands
/// in the instructions use it. It stays local. Proofs that do not verify are
/// included and marked as such.
pub fn bundle(
    file_name: &str,
    sha256: &[u8; 32],
    proofs: &[(&TimestampService, &Proof)],
) -> Result<Vec<u8>> {
    let file_name = plain_name(file_name);
    let mut files = vec![(
        format!("{file_name}.sha256"),
        format!("{}  {file_name}\n", HEXLOWER.encode(sha256)).into_bytes(),
    )];
    let mut entries = Vec::new();
    for (i, (service, proof)) in proofs.iter().enumerate() {
        let id: String = service
            .id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || "-_".contains(*c))
            .take(40)
            .collect();
        let stem = format!("{}-{id}", i + 1);
        let proof_file = format!("{stem}.{}", proof.extension());
        files.push((proof_file.clone(), proof.data.clone()));

        let verdict = verify(proof, sha256, service);
        let evidence = match &verdict.reason {
            None if verdict.bitcoin_block.is_some() => {
                let header = proof
                    .bitcoin_header
                    .as_ref()
                    .ok_or(Reason::NoBitcoinAttestation)?;
                let mut root = bitcoin::merkle_root(header).to_vec();
                root.reverse();
                Evidence::Bitcoin {
                    height: verdict.bitcoin_block.unwrap_or_default(),
                    hash: HEXLOWER.encode(&bitcoin::block_hash(header)),
                    merkle_root: HEXLOWER.encode(&root),
                }
            }
            None => {
                let token = rfc3161::verify(&proof.data, sha256, None, service.ca_pem.as_deref())?;
                let chain = format!("{stem}.chain.pem");
                let root = format!("{stem}.root.pem");
                files.push((
                    chain.clone(),
                    token
                        .chain
                        .iter()
                        .map(|c| pem(c))
                        .collect::<String>()
                        .into_bytes(),
                ));
                files.push((root.clone(), pem(&token.root_der).into_bytes()));
                Evidence::Token {
                    chain,
                    root,
                    signer: token.signer,
                    root_name: token.root,
                    root_fingerprint: HEXUPPER
                        .encode(&hash::sha256(&token.root_der))
                        .as_bytes()
                        .chunks(2)
                        .map(|c| String::from_utf8_lossy(c).into_owned())
                        .collect::<Vec<_>>()
                        .join(":"),
                }
            }
            Some(_) if verdict.status == crate::StampStatus::Pending => Evidence::Pending,
            Some(reason) => Evidence::Failed {
                code: reason.code(),
                message: reason.to_string(),
            },
        };
        let name = crate::reason::clean(&service.name);
        entries.push(Entry {
            name,
            file: proof_file,
            time: verdict.time,
            evidence,
        });
    }
    for (lang, text) in readme::all(&file_name, &HEXLOWER.encode(sha256), &entries) {
        files.push((format!("README.{lang}.txt"), text.into_bytes()));
    }

    let internal = |e: &dyn std::fmt::Display| Reason::Internal {
        detail: format!("ZIP: {e}"),
    };
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .unix_permissions(0o644);
    for (name, data) in files {
        zip.start_file(name, options).map_err(|e| internal(&e))?;
        zip.write_all(&data).map_err(|e| internal(&e))?;
    }
    Ok(zip.finish().map_err(|e| internal(&e))?.into_inner())
}

/// No directories, and nothing that a shell or `sha256sum -c` treats specially,
/// so the commands can be pasted without quotes.
fn plain_name(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "._-+=@".contains(c) {
                c
            } else {
                '_'
            }
        })
        .take(120)
        .collect();
    match name.trim_start_matches(['.', '-']) {
        "" => "recording.mp4".into(),
        n => n.into(),
    }
}

fn pem(der: &[u8]) -> String {
    let b64 = BASE64.encode(der);
    let mut out = String::from("-----BEGIN CERTIFICATE-----\n");
    for line in b64.as_bytes().chunks(64) {
        out.push_str(&String::from_utf8_lossy(line));
        out.push('\n');
    }
    out.push_str("-----END CERTIFICATE-----\n");
    out
}

#[cfg(test)]
#[path = "bundle_tests.rs"]
mod tests;
