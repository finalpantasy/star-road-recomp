//! Canonical text dump of features.srf (parity checks against the Python pickle).
fn main() {
    let p = std::env::args().nth(1).unwrap_or_else(|| format!("{}/features.srf", il2cpp::OUT_DEFAULT));
    let f = il2cpp::features::Features::load(&p).unwrap_or_else(|e| il2cpp::die(e));
    print!("{}", f.dump());
}
