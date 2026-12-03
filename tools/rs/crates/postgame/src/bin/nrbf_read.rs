//! Port of tools/postgame/nrbf_read.py: `nrbf_read FILE` prints the resolved table as JSON (indent 1).
use std::io::Write;

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: nrbf_read FILE");
        std::process::exit(2)
    };
    let data = std::fs::read(&path).unwrap_or_else(|e| {
        eprintln!("cannot read {}: {}", path, e);
        std::process::exit(1)
    });
    let v = postgame::read_table(&data);
    let mut s = postgame::dumps(&v);
    s.push('\n');
    std::io::stdout().write_all(s.as_bytes()).unwrap();
}
