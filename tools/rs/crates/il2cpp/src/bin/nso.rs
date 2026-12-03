use il2cpp::{Nso, MAIN_DEFAULT};

fn hexl(v: &[u64]) -> String {
    format!("[{}]", v.iter().map(|x| format!("'{:#x}'", x)).collect::<Vec<_>>().join(", "))
}

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| MAIN_DEFAULT.to_string());
    let n = Nso::load(&path).unwrap_or_else(|e| {
        eprintln!("{}", e);
        std::process::exit(1)
    });
    println!("sha256 {} build_id {}", n.raw_sha256, n.build_id);
    for s in &n.segments {
        let h = match s.hash_ok {
            Some(true) => "True",
            Some(false) => "False",
            None => "None",
        };
        println!("{} file_off={:#x} mem={:#x} size={:#x} comp={:#x} hash_ok={}", s.name, s.file_off, s.mem_off, s.size, s.comp_size, h);
    }
    println!("bss={:#x} image={:#x}", n.bss_size, n.image_size);
    println!("MOD0 @{:#x} dynamic={:#x} eh_hdr={:#x}-{:#x}", n.mod0_off, n.dynamic_off, n.eh_frame_hdr_start, n.eh_frame_hdr_end);
    let needed = format!("[{}]", n.needed.iter().map(|s| format!("'{}'", s)).collect::<Vec<_>>().join(", "));
    println!(
        "rela {} jmprel {} init_array {} needed {}",
        hexl(&[n.rela.0, n.rela.1, n.rela.2]),
        hexl(&[n.jmprel.0, n.jmprel.1]),
        hexl(&[n.init_array.0, n.init_array.1]),
        needed
    );
    let s = n.dynsyms();
    println!("dynsyms {} defined {} named {}", s.len(), s.iter().filter(|x| x.shndx != 0).count(), s.iter().filter(|x| !x.name.is_empty()).count());
    let (_img, st) = n.relocated_image(&s, 0);
    println!(
        "{{'RELATIVE': {}, 'ABS64': {}, 'GLOB_DAT': {}, 'JUMP_SLOT': {}, 'undef_sym': {}, 'other': {}}}",
        st.relative, st.abs64, st.glob_dat, st.jump_slot, st.undef_sym, st.other
    );
}
