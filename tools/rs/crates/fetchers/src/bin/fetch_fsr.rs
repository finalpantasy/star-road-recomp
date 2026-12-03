//! Port of tools/thirdparty/fetch_fsr.py: fetch the pinned AMD FidelityFX FSR 1 sources (MIT) to A:.
//!   fetch_fsr [--dest DIR] [--force] [--archive ZIP]
//! `--archive` (new) reads a local zip instead of downloading, for offline checks.
use fetchers::{download, sha256_bytes};
use std::io::Read;
use std::path::PathBuf;

const REPO: &str = "GPUOpen-Effects/FidelityFX-FSR";
const TAG: &str = "v1.0.2";
const COMMIT: &str = "a21ffb8f6c13233ba336352bdff293894c706575";
const FILES: [(&str, &str, &str); 3] = [
    ("ffx-fsr/ffx_a.h", "ffx_a.h", "f60e2722fcd13989523b9164d776ab382b3692791767f3bf8bb19967f763f3fb"),
    ("ffx-fsr/ffx_fsr1.h", "ffx_fsr1.h", "93c3922362ea7fc99cbcc698ca30c98de4f8c246d1fbb0b09e015ddef38ce3a5"),
    ("license.txt", "LICENSE.txt", "db089274ce766da70f5b7d791029c3486f9f9e27c8c79c652689603d3192e802"),
];
const DEFAULT_DEST: &str = r"A:\AI\Recomps\thirdparty\fsr";

fn have_all(dest: &std::path::Path) -> bool {
    FILES.iter().all(|(_, name, h)| std::fs::read(dest.join(name)).map(|b| sha256_bytes(&b) == *h).unwrap_or(false))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut dest = PathBuf::from(std::env::var("SMRPG_FSR_DIR").unwrap_or_else(|_| DEFAULT_DEST.to_string()));
    let (mut force, mut archive) = (false, None);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dest" => {
                i += 1;
                dest = PathBuf::from(&args[i]);
            }
            "--force" => force = true,
            "--archive" => {
                i += 1;
                archive = Some(PathBuf::from(&args[i]));
            }
            a => {
                eprintln!("unknown argument {}", a);
                std::process::exit(2);
            }
        }
        i += 1;
    }
    if have_all(&dest) && !force {
        println!("FSR {} already present and matching in {}", TAG, dest.display());
        return;
    }
    let url = format!("https://codeload.github.com/{}/zip/{}", REPO, COMMIT);
    let data = match archive {
        Some(p) => std::fs::read(&p).expect("archive"),
        None => {
            println!("downloading {}", url);
            let tmp = std::env::temp_dir().join(format!("fsr-{}.zip", std::process::id()));
            if let Err(e) = download(&url, &tmp) {
                eprintln!("{}", e);
                std::process::exit(1);
            }
            let d = std::fs::read(&tmp).unwrap();
            let _ = std::fs::remove_file(&tmp);
            d
        }
    };
    println!("archive: {} bytes, sha256 {}", data.len(), sha256_bytes(&data));
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(data)).expect("zip");
    let root = format!("FidelityFX-FSR-{}/", COMMIT);
    let mut out: Vec<(&str, Vec<u8>)> = Vec::new();
    for (member, name, want) in FILES {
        let mut blob = Vec::new();
        match z.by_name(&format!("{}{}", root, member)) {
            Ok(mut f) => {
                f.read_to_end(&mut blob).unwrap();
            }
            Err(_) => {
                println!("missing in archive: {}", member);
                std::process::exit(1);
            }
        }
        let got = sha256_bytes(&blob);
        if got != want {
            println!("sha256 mismatch for {}: got {}, pinned {}", member, got, want);
            std::process::exit(1);
        }
        out.push((name, blob));
    }
    std::fs::create_dir_all(&dest).unwrap();
    for (name, blob) in &out {
        let p = dest.join(name);
        std::fs::write(&p, blob).unwrap();
        println!("wrote {} {}", p.display(), blob.len());
    }
    std::fs::write(dest.join("VERSION.txt"), format!("{} {}\ncommit {}\nMIT license (LICENSE.txt)\n", REPO, TAG, COMMIT)).unwrap();
}
