//! Instructions in the proof bundle.

use std::fmt::Write;

use chrono::{DateTime, Utc};

pub(crate) struct Entry {
    pub name: String,
    pub file: String,
    pub time: Option<DateTime<Utc>>,
    pub evidence: Evidence,
}

pub(crate) enum Evidence {
    Token {
        chain: String,
        root: String,
        signer: String,
        root_name: String,
        root_fingerprint: String,
    },
    Bitcoin {
        height: u32,
        hash: String,
        merkle_root: String,
    },
    Pending,
    Failed {
        code: String,
        message: String,
    },
}

struct Texts {
    lang: &'static str,
    title: &'static str,
    intro: &'static str,
    file: &'static str,
    digest_title: &'static str,
    digest_help: &'static str,
    openssl_title: &'static str,
    openssl_help: &'static str,
    time: &'static str,
    signer: &'static str,
    root: &'static str,
    fingerprint: &'static str,
    show: &'static str,
    ots_title: &'static str,
    ots_help: &'static str,
    ots_manual: &'static str,
    ots_node: &'static str,
    block: &'static str,
    pending_title: &'static str,
    pending_help: &'static str,
    failed_title: &'static str,
    failed_help: &'static str,
    none: &'static str,
}

const KO: Texts = Texts {
    lang: "ko",
    title: "녹화 파일 존재 시각 증명",
    intro: "이 묶음으로 녹화 파일이 아래 시각에 이미 있었고 그 뒤로 바뀌지 않았음을 이 프로그램 없이 확인할 수 있습니다.\n\
        외부 기관에는 파일의 SHA-256 값만 전달되었습니다. 이 증명은 촬영 시각이나 촬영 내용이 사실임을 증명하지는 않습니다.\n\
        녹화 파일을 이 폴더에 넣고, 이 폴더에서 터미널을 열어 아래 명령을 그대로 실행하십시오.",
    file: "녹화 파일",
    digest_title: "파일이 바뀌지 않았는지 확인",
    digest_help: "파일 이름 뒤에 OK(또는 성공)가 나오면 파일이 그대로입니다.",
    openssl_title: "타임스탬프 기관(RFC 3161)의 증명 확인",
    openssl_help: "OpenSSL 3 이상이 필요합니다. \"Verification: OK\"가 나오면 유효합니다. \"is not a CA cert\" 경고는 정상입니다.\n\
        -attime은 인증서를 발급 시각 기준으로 확인하게 합니다. 나중에 인증서가 만료되어도 확인할 수 있습니다.\n\
        루트 인증서도 이 묶음에 들어 있으므로, 지문이 해당 기관이 공개한 값과 같은지 따로 확인하십시오.",
    time: "증명된 시각",
    signer: "서명자",
    root: "루트 인증서",
    fingerprint: "루트 인증서 SHA-256 지문",
    show: "내용 보기",
    ots_title: "OpenTimestamps(비트코인) 증명 확인",
    ots_help: "opentimestamps-client가 필요합니다(pip install opentimestamps-client).",
    ots_manual: "비트코인 노드가 없을 때: 아래 명령이 \"check that Bitcoin block … has merkleroot …\"라고 알려 주는 값이\n\
        블록 탐색기에 나오는 그 블록의 Merkle root와 같으면 유효합니다. 이 방법에서는 유효해도 명령이 오류 코드 1로 끝납니다.",
    ots_node: "비트코인 노드가 같은 컴퓨터에 있을 때: \"Success!\"가 나오면 유효합니다.",
    block: "비트코인 블록",
    pending_title: "아직 완료되지 않은 증명",
    pending_help: "비트코인 블록에 기록되기를 기다리는 중이며 아직 시각을 증명하지 못합니다. 보통 몇 시간 걸립니다.\n\
        나중에 아래 첫 명령으로 증명을 완성한 다음 둘째 명령으로 확인하십시오.",
    failed_title: "확인에 실패한 증명",
    failed_help: "다음 파일은 참고용으로 넣었으며 증명으로 쓸 수 없습니다.",
    none: "이 녹화 파일에는 외부 증명이 없습니다. SHA-256 값만 들어 있습니다.",
};

const EN: Texts = Texts {
    lang: "en",
    title: "Proof of when a recording existed",
    intro: "With these files anyone can check, without the software that made them, that the recording already existed\n\
        at the times below and has not changed since. Only its SHA-256 digest was sent to outside services.\n\
        They do not prove when it was filmed or that what it shows is true.\n\
        Put the recording into this folder, open a terminal here and run the commands as they are.",
    file: "Recording",
    digest_title: "Check that the file is unchanged",
    digest_help: "\"OK\" after the file name means that the file is unchanged.",
    openssl_title: "Check the proofs of timestamp authorities (RFC 3161)",
    openssl_help: "Needs OpenSSL 3 or newer. \"Verification: OK\" means that the proof is valid.\n\
        A warning that a certificate \"is not a CA cert\" is normal.\n\
        -attime checks the certificates as of the time of the stamp, so this works after they have expired.\n\
        The root certificate comes with this bundle: compare its fingerprint with the one its owner publishes.",
    time: "Attested time",
    signer: "Signed by",
    root: "Root certificate",
    fingerprint: "SHA-256 fingerprint of the root certificate",
    show: "Show the content",
    ots_title: "Check the OpenTimestamps (Bitcoin) proofs",
    ots_help: "Needs opentimestamps-client (pip install opentimestamps-client).",
    ots_manual: "Without a Bitcoin node: the command says \"check that Bitcoin block … has merkleroot …\". The proof is valid\n\
        if a block explorer shows the same Merkle root for that block. The command ends with exit code 1 even then.",
    ots_node: "With a Bitcoin node on the same computer: \"Success!\" means that the proof is valid.",
    block: "Bitcoin block",
    pending_title: "Proofs that are not complete yet",
    pending_help: "They wait for a Bitcoin block and do not prove a time yet. That usually takes a few hours.\n\
        Later, complete the proof with the first command and check it with the second.",
    failed_title: "Proofs that did not verify",
    failed_help: "These files are included for reference. They do not prove anything.",
    none: "There are no outside proofs for this recording, only its SHA-256 digest.",
};

const JA: Texts = Texts {
    lang: "ja",
    title: "録画ファイルの存在時刻の証明",
    intro: "このファイル一式を使うと、録画ファイルが下記の時刻にすでに存在し、その後変更されていないことを、\n\
        作成元のソフトウェアなしで確認できます。外部の機関に送信したのはファイルの SHA-256 値だけです。\n\
        撮影時刻や、映っている内容が事実であることを証明するものではありません。\n\
        録画ファイルをこのフォルダーに置き、ここでターミナルを開いて、以下のコマンドをそのまま実行してください。",
    file: "録画ファイル",
    digest_title: "ファイルが変更されていないことの確認",
    digest_help: "ファイル名の後に OK(または「完了」)と表示されれば、変更されていません。",
    openssl_title: "タイムスタンプ局(RFC 3161)の証明の確認",
    openssl_help: "OpenSSL 3 以降が必要です。「Verification: OK」と表示されれば有効です。\n\
        「is not a CA cert」という警告は正常です。\n\
        -attime は証明書を発行時刻の時点で検証する指定です。証明書の期限が切れた後でも確認できます。\n\
        ルート証明書もこの一式に含まれているため、フィンガープリントが発行元の公開値と一致するか別途確認してください。",
    time: "証明された時刻",
    signer: "署名者",
    root: "ルート証明書",
    fingerprint: "ルート証明書の SHA-256 フィンガープリント",
    show: "内容の表示",
    ots_title: "OpenTimestamps(ビットコイン)の証明の確認",
    ots_help: "opentimestamps-client が必要です(pip install opentimestamps-client)。",
    ots_manual: "ビットコインノードがない場合:コマンドが「check that Bitcoin block … has merkleroot …」と表示する値が、\n\
        ブロックエクスプローラーに表示されるそのブロックの Merkle root と一致すれば有効です。\n\
        この方法では、有効な場合でもコマンドは終了コード 1 で終わります。",
    ots_node: "同じコンピューターにビットコインノードがある場合:「Success!」と表示されれば有効です。",
    block: "ビットコインブロック",
    pending_title: "まだ完了していない証明",
    pending_help: "ビットコインブロックへの記録を待っており、まだ時刻を証明できません。通常は数時間かかります。\n\
        後で最初のコマンドで証明を完成させ、次のコマンドで確認してください。",
    failed_title: "検証に失敗した証明",
    failed_help: "以下のファイルは参考のために含めたもので、証明にはなりません。",
    none: "この録画ファイルには外部の証明がなく、SHA-256 値だけが含まれています。",
};

/// Language code and text of each README.
pub(crate) fn all(file: &str, digest: &str, entries: &[Entry]) -> Vec<(&'static str, String)> {
    [&KO, &EN, &JA]
        .map(|t| (t.lang, render(t, file, digest, entries)))
        .to_vec()
}

fn render(t: &Texts, file: &str, digest: &str, entries: &[Entry]) -> String {
    let mut out = format!(
        "{}\n\n{}\n\n{}: {file}\nSHA-256: {digest}\n\n\n1. {}\n\n    sha256sum -c {file}.sha256\n\n{}\n",
        t.title, t.intro, t.file, t.digest_title, t.digest_help
    );
    let mut n = 1;
    let mut section = |out: &mut String, title: &str, help: &str| {
        n += 1;
        let _ = write!(out, "\n\n{n}. {title}\n\n{help}\n");
    };
    let head = |e: &Entry| {
        let mut s = format!("\n[{}] {}\n", e.name, e.file);
        if let Some(time) = e.time {
            let _ = writeln!(s, "{}: {}", t.time, time.format("%Y-%m-%d %H:%M:%S UTC"));
        }
        s
    };

    let mut first = true;
    for e in entries {
        let Evidence::Token {
            chain,
            root,
            signer,
            root_name,
            root_fingerprint,
        } = &e.evidence
        else {
            continue;
        };
        if std::mem::take(&mut first) {
            section(&mut out, t.openssl_title, t.openssl_help);
        }
        let at = e.time.map_or(0, |t| t.timestamp());
        let f = &e.file;
        let _ = write!(
            out,
            "{}{}: {signer}\n{}: {root_name}\n{}:\n  {root_fingerprint}\n\n    \
             openssl ts -verify -data {file} -in {f} -CAfile {root} -untrusted {chain} -attime {at}\n\n\
             {}:\n\n    openssl ts -reply -in {f} -text\n",
            head(e),
            t.signer,
            t.root,
            t.fingerprint,
            t.show
        );
    }
    let mut first = true;
    for e in entries {
        let Evidence::Bitcoin {
            height,
            hash,
            merkle_root,
        } = &e.evidence
        else {
            continue;
        };
        if std::mem::take(&mut first) {
            section(&mut out, t.ots_title, t.ots_help);
        }
        let f = &e.file;
        let _ = write!(
            out,
            "{}{}: {height}\n  hash        {hash}\n  Merkle root {merkle_root}\n  https://blockstream.info/block/{hash}\n  \
             https://mempool.space/block/{hash}\n\n{}\n\n    ots --no-bitcoin verify -f {file} {f}\n\n{}\n\n    \
             ots verify -f {file} {f}\n",
            head(e),
            t.block,
            t.ots_manual,
            t.ots_node
        );
    }
    let mut first = true;
    for e in entries
        .iter()
        .filter(|e| matches!(e.evidence, Evidence::Pending))
    {
        if std::mem::take(&mut first) {
            section(
                &mut out,
                t.pending_title,
                &format!("{}\n{}", t.ots_help, t.pending_help),
            );
        }
        let f = &e.file;
        let _ = write!(
            out,
            "{}\n    ots upgrade {f}\n    ots --no-bitcoin verify -f {file} {f}\n",
            head(e)
        );
    }
    let mut first = true;
    for e in entries {
        let Evidence::Failed { code, message } = &e.evidence else {
            continue;
        };
        if std::mem::take(&mut first) {
            section(&mut out, t.failed_title, t.failed_help);
        }
        let _ = writeln!(out, "{}  {code}: {message}", head(e));
    }
    if entries.is_empty() {
        let _ = write!(out, "\n\n{}\n", t.none);
    }
    out
}
