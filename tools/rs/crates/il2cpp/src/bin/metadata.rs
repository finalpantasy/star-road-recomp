use il2cpp::metadata::{Metadata, META_DEFAULT};

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| META_DEFAULT.to_string());
    let m = Metadata::load(&path).unwrap_or_else(|e| {
        eprintln!("{}", e);
        std::process::exit(1)
    });
    println!("sha256 {} version {}", m.sha256, m.version);
    for (k, v) in &m.counts {
        println!("{:<40} {}", k, v);
    }
    println!("images:");
    for (i, im) in m.images.iter().enumerate() {
        println!("{} {} {}", i, m.image_name(i), im.type_count);
    }
}
