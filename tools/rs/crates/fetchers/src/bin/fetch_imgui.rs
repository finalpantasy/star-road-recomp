//! Port of tools/thirdparty/fetch_imgui.py: fetch the pinned Dear ImGui release (MIT) for the options overlay.
//!   fetch_imgui [--dir DIR] [--force]
use fetchers::{download, sha256_file, unzip};
use std::path::PathBuf;

const VERSION: &str = "1.93.0";
const SHA256: &str = "e21907fd8dd5ea59aa00538632a02ad0a3ededb4ddc533b94702331fbcd6c470";
const DEFAULT_DIR: &str = r"A:\AI\Recomps\thirdparty\imgui";
const REQUIRED: [&str; 11] = [
    "imgui.h", "imgui.cpp", "imgui_draw.cpp", "imgui_tables.cpp", "imgui_widgets.cpp", "imgui_internal.h", "backends/imgui_impl_vulkan.cpp",
    "backends/imgui_impl_vulkan.h", "backends/imgui_impl_sdl3.cpp", "backends/imgui_impl_sdl3.h", "LICENSE.txt",
];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut base = PathBuf::from(std::env::var("SMRPG_IMGUI_DIR").unwrap_or_else(|_| DEFAULT_DIR.to_string()));
    let mut force = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" => {
                i += 1;
                base = PathBuf::from(&args[i]);
            }
            "--force" => force = true,
            a => {
                eprintln!("unknown argument {}", a);
                std::process::exit(2);
            }
        }
        i += 1;
    }
    let root = base.join("src").join(format!("imgui-{}", VERSION));
    let exists = |r: &str| root.join(r).exists();
    if !force && REQUIRED.iter().all(|r| exists(r)) {
        println!("imgui {} already unpacked: {}", VERSION, root.display());
        println!("IMGUI_ROOT={}", root.display());
        return;
    }
    std::fs::create_dir_all(&base).unwrap();
    let zpath = base.join(format!("imgui-v{}.zip", VERSION));
    if force || !zpath.exists() || sha256_file(&zpath).map(|s| s != SHA256).unwrap_or(true) {
        let url = format!("https://github.com/ocornut/imgui/archive/refs/tags/v{}.zip", VERSION);
        println!("downloading {}", url);
        if let Err(e) = download(&url, &zpath) {
            eprintln!("{}", e);
            std::process::exit(1);
        }
    }
    let got = sha256_file(&zpath).unwrap();
    if got != SHA256 {
        println!("sha256 mismatch for {}\n  expected {}\n  got      {}", zpath.display(), SHA256, got);
        std::process::exit(1);
    }
    println!("sha256 ok {}", got);
    if base.join("src").is_dir() {
        std::fs::remove_dir_all(base.join("src")).unwrap();
    }
    if let Err(e) = unzip(&zpath, &base.join("src")) {
        println!("{}", e);
        std::process::exit(1);
    }
    let missing: Vec<&str> = REQUIRED.iter().copied().filter(|r| !exists(r)).collect();
    if !missing.is_empty() {
        println!("missing after unpack: [{}]", missing.iter().map(|m| format!("'{}'", m)).collect::<Vec<_>>().join(", "));
        std::process::exit(1);
    }
    println!("unpacked {}", root.display());
    println!("IMGUI_ROOT={}", root.display());
}
