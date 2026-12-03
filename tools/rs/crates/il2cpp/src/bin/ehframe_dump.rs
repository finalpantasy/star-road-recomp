//! Dump the FDE table of an NSO: one TSV row per FDE (no Python original CLI; compared through a driver).
use il2cpp::{ehframe, Nso, MAIN_DEFAULT};

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| MAIN_DEFAULT.to_string());
    let n = Nso::load(&path).unwrap_or_else(|e| {
        eprintln!("{}", e);
        std::process::exit(1)
    });
    let (fdes, info) = ehframe::parse_fde_table(&n.image, n.eh_frame_hdr_start).unwrap_or_else(|e| {
        eprintln!("{}", e);
        std::process::exit(1)
    });
    println!("version={} eh_frame_ptr={} count={} ncies={} personalities={:?}", info.version, info.eh_frame_ptr.map(|v| v.to_string()).unwrap_or("None".into()), info.count, info.ncies, info.personalities);
    for f in &fdes {
        println!(
            "{:#x}\t{}\t{:#x}\t{}\t{}\t{}\t{}",
            f.start,
            f.size,
            f.fde,
            f.lsda.map(|v| format!("{:#x}", v)).unwrap_or("-".into()),
            f.personality.map(|v| format!("{:#x}", v)).unwrap_or("-".into()),
            f.aug,
            f.fde_len
        );
    }
}
