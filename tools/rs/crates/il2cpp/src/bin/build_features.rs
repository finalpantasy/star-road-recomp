//! Port of tools/il2cpp/build_features.py. Writes <outdir>/features.srf (own binary format, replaces features.pkl).
use il2cpp::features;
use il2cpp::model::Model;
use il2cpp::registration::Registrations;
use il2cpp::{die, Loaded, OUT_DEFAULT};

fn main() {
    let t0 = std::time::Instant::now();
    let out = std::env::args().nth(1).unwrap_or_else(|| OUT_DEFAULT.to_string());
    let l = Loaded::load().unwrap_or_else(|e| die(e));
    let reg = Registrations::new(&l.nso, &l.meta, &l.img).unwrap_or_else(|e| die(e));
    let m = Model::new(&l.meta, &reg).unwrap_or_else(|e| die(e));
    let f = features::build(&l.nso, &m, &l.img).unwrap_or_else(|e| die(e));
    println!("scan: bl={} b={} adrp={}", f.n_bl, f.n_b, f.n_adrp);
    println!(
        "refs: funcs={}, with strings={}, with got={}",
        f.funcs.len(),
        f.strs.iter().filter(|s| !s.is_empty()).count(),
        f.gots.iter().filter(|s| !s.is_empty()).count()
    );
    f.save(&format!("{}/features.srf", out)).unwrap_or_else(|e| die(e));
    println!("done {:.1}s {}", t0.elapsed().as_secs_f64(), f.funcs.len());
}
