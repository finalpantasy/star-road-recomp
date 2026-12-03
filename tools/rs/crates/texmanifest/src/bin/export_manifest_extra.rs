//! Port of runtime/gfx/texture/tools/export_manifest_extra.py: Texture2D and Cubemap objects outside the
//! addressable bundles (plain serialized files, parsed by hand for Unity 2021.3) plus every bundle Cubemap.
//! Usage: export_manifest_extra [--data DIR] [--out DIR] [--aa ROOT] [--classes TSV] [--first-id N]
use std::io::Write;
use unityfs::{pyjoin, read_tree, Bundle, Serialized, Value};

struct P<'a> {
    d: &'a [u8],
    p: usize,
}

type Res<T> = Result<T, String>;

impl P<'_> {
    fn need(&self, n: usize) -> Res<()> {
        if self.p + n > self.d.len() {
            Err(format!("unpack_from requires a buffer of at least {} bytes for unpacking {} bytes at offset {} (actual buffer size is {})", self.p + n, n, self.p, self.d.len()))
        } else {
            Ok(())
        }
    }
    fn u32(&mut self) -> Res<u32> {
        self.need(4)?;
        let v = u32::from_le_bytes(self.d[self.p..self.p + 4].try_into().unwrap());
        self.p += 4;
        Ok(v)
    }
    fn i32(&mut self) -> Res<i32> {
        Ok(self.u32()? as i32)
    }
    fn u64(&mut self) -> Res<u64> {
        self.need(8)?;
        let v = u64::from_le_bytes(self.d[self.p..self.p + 8].try_into().unwrap());
        self.p += 8;
        Ok(v)
    }
    fn u8(&mut self) -> Res<u8> {
        if self.p >= self.d.len() {
            return Err("index out of range".into());
        }
        let v = self.d[self.p];
        self.p += 1;
        Ok(v)
    }
    fn al(&mut self) {
        self.p = (self.p + 3) & !3;
    }
    fn string(&mut self) -> Res<String> {
        let n = self.u32()? as usize;
        let e = (self.p + n).min(self.d.len());
        let v = String::from_utf8_lossy(&self.d[self.p..e]).into_owned();
        self.p += n;
        self.al();
        Ok(v)
    }
    fn bytes(&mut self) -> Res<Vec<u8>> {
        let n = self.u32()? as usize;
        let e = (self.p + n).min(self.d.len());
        let v = self.d[self.p.min(e)..e].to_vec();
        self.p += n;
        self.al();
        Ok(v)
    }
}

struct Tex {
    name: String,
    w: i32,
    h: i32,
    csize: u32,
    stripped: i32,
    fmt: i32,
    mips: i32,
    imgc: i32,
    dim: i32,
    cs: i32,
    blob: Vec<u8>,
    img: Vec<u8>,
    soff: u64,
    ssize: u32,
    spath: String,
    end: usize,
    total: usize,
}

fn parse(raw: &[u8]) -> Res<Tex> {
    let mut p = P { d: raw, p: 0 };
    let name = p.string()?;
    p.i32()?;
    p.u8()?;
    p.u8()?;
    p.al();
    let w = p.i32()?;
    let h = p.i32()?;
    let csize = p.u32()?;
    let stripped = p.i32()?;
    let fmt = p.i32()?;
    let mips = p.i32()?;
    for _ in 0..4 {
        p.u8()?;
    }
    p.al();
    p.i32()?;
    let imgc = p.i32()?;
    let dim = p.i32()?;
    p.p += 24;
    p.i32()?;
    let cs = p.i32()?;
    let blob = p.bytes()?;
    let img = p.bytes()?;
    let soff = p.u64()?;
    let ssize = p.u32()?;
    let spath = p.string()?;
    Ok(Tex { name, w, h, csize, stripped, fmt, mips, imgc, dim, cs, blob, img, soff, ssize, spath, end: p.p, total: raw.len() })
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

fn main() {
    let mut data = r"A:\AI\Recomps\smrpg-work\v101\romfs\Data".to_string();
    let mut out_dir = r"A:\AI\Recomps\smrpg-work\textures".to_string();
    let mut aa = r"A:\AI\Recomps\smrpg-work\v101\romfs\Data\StreamingAssets\aa\Switch".to_string();
    let mut classes = r"A:\AI\Recomps\smrpg-work\analysis\survey\bundle_classes.tsv".to_string();
    let mut first_id = 13883usize;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let v = args.get(i + 1).cloned().unwrap_or_default();
        match args[i].as_str() {
            "--data" => data = v,
            "--out" => out_dir = v,
            "--aa" => aa = v,
            "--classes" => classes = v,
            "--first-id" => first_id = v.parse().expect("--first-id"),
            a => panic!("unknown argument {}", a),
        }
        i += 2;
    }
    let files: [(&str, Option<&str>); 4] = [
        ("globalgamemanagers.assets", Some("globalgamemanagers.assets.resS")),
        ("resources.assets", Some("resources.assets.resS")),
        ("Resources\\unity default resources", None),
        ("level0", Some("level0.resS")),
    ];
    std::fs::create_dir_all(pyjoin(&out_dir, "inline_extra")).unwrap();
    let mut out = std::io::BufWriter::new(std::fs::File::create(pyjoin(&out_dir, "manifest_extra.tsv")).unwrap());
    out.write_all(b"id\tbundle\tname\tunity_fmt\twidth\theight\tmips\tcolorspace\tcomplete_size\tres_node_offset\tstream_offset\tstream_size\tinline_file\tblob_hex\timage_count\tdimension\tmips_stripped\n").unwrap();
    let mut n = first_id;
    let mut skipped: Vec<String> = Vec::new();
    for (fname, ress) in files {
        let path = pyjoin(&data, fname);
        let d = std::fs::read(&path).unwrap_or_else(|e| panic!("cannot read {}: {}", path, e));
        let s = Serialized::parse(&d);
        let rs = match ress {
            Some(r) => std::fs::read(pyjoin(&data, r)).unwrap(),
            None => Vec::new(),
        };
        for obj in &s.objects {
            let cid = obj.class_id;
            if cid != 28 && cid != 89 {
                continue;
            }
            let st = (s.data_offset + obj.byte_offset) as usize;
            let raw = &d[st.min(d.len())..(st + obj.byte_size as usize).min(d.len())];
            let t = match parse(raw) {
                Ok(t) => t,
                Err(e) => {
                    skipped.push(format!("('{}', {}, 'parse error {}')", fname, obj.path_id, e));
                    continue;
                }
            };
            if t.end != t.total && !(cid == 89 && t.end < t.total) {
                skipped.push(format!("('{}', {}, 'trailing bytes {} of {} ({})')", fname, obj.path_id, t.total as i64 - t.end as i64, t.total, t.name));
                continue;
            }
            let mut dat: Vec<u8> = t.img.clone();
            if t.ssize != 0 && !t.spath.is_empty() {
                let a = (t.soff as usize).min(rs.len());
                let b = (t.soff as usize + t.ssize as usize).min(rs.len());
                dat = rs[a..b].to_vec();
            }
            let mut inline = String::new();
            if !dat.is_empty() {
                inline = pyjoin(&pyjoin(&out_dir, "inline_extra"), &format!("tex_{:05}.bin", n));
                std::fs::write(&inline, &dat).unwrap();
            }
            let f = [
                n.to_string(), fname.replace('\\', "/"), t.name.replace('\t', " "), t.fmt.to_string(), t.w.to_string(), t.h.to_string(),
                t.mips.to_string(), t.cs.to_string(), t.csize.to_string(), "-1".into(), "0".into(), "0".into(), inline, hex(&t.blob),
                t.imgc.to_string(), t.dim.to_string(), t.stripped.to_string(),
            ];
            out.write_all(f.join("\t").as_bytes()).unwrap();
            out.write_all(b"\n").unwrap();
            n += 1;
        }
    }
    // Cubemaps inside the addressable bundles (type tree present)
    let text = std::fs::read_to_string(&classes).expect("classes");
    for line in text.split('\n').skip(1) {
        let r: Vec<&str> = line.trim_end_matches('\r').split('\t').collect();
        if r.len() < 4 || !r[3].contains("Cubemap=") {
            continue;
        }
        let mut b = Bundle::open(&pyjoin(&aa, r[0]));
        let (_nm, o, sz, _fl) = b.nodes[0].clone();
        let d = b.read(o, sz);
        let s = Serialized::parse(&d);
        let resnodes: std::collections::HashMap<String, (String, i64, i64, u32)> = b.nodes[1..].iter().map(|x| (x.0.clone(), x.clone())).collect();
        for obj in &s.objects {
            if obj.class_id != 89 {
                continue;
            }
            let tree = s.types[obj.type_index as usize].tree.as_ref().expect("type tree");
            let v = read_tree(tree, &d, (s.data_offset + obj.byte_offset) as usize);
            let pb = v.get("m_PlatformBlob").expect("m_PlatformBlob");
            let pb = if let Value::Dict(_) = pb { pb.get("Array").expect("Array") } else { pb };
            let empty = Value::Dict(Vec::new());
            let sd = match v.get("m_StreamData") {
                Some(x) if x.py_len() > 0 => x,
                _ => &empty,
            };
            let mut dat: Vec<u8> = match v.get("image data") {
                Some(Value::Bytes(x)) => x.clone(),
                _ => Vec::new(),
            };
            let sd_size = sd.get("size").map(|x| x.int()).unwrap_or(0);
            let sd_path = match sd.get("path") {
                Some(Value::Str(s)) => s.clone(),
                _ => String::new(),
            };
            if sd_size != 0 && !sd_path.is_empty() {
                let key = sd_path.rsplit('/').next().unwrap();
                let Some(rn) = resnodes.get(key) else {
                    eprintln!("missing resS node in {}", r[0]);
                    std::process::exit(1);
                };
                let off = sd.get("offset").map(|x| x.int()).unwrap_or(0) as i64;
                dat = b.read(rn.1 + off, sd_size as i64);
            }
            let mut inline = String::new();
            if !dat.is_empty() {
                inline = pyjoin(&pyjoin(&out_dir, "inline_extra"), &format!("tex_{:05}.bin", n));
                std::fs::write(&inline, &dat).unwrap();
            }
            let pbb = match pb {
                Value::Bytes(x) => x.clone(),
                other => panic!("m_PlatformBlob is {:?}", other),
            };
            let gi = |k: &str, def: &str| v.get(k).map(|x| x.py_str()).unwrap_or_else(|| def.to_string());
            let f = [
                n.to_string(), r[0].replace('\\', "/"), v.get("m_Name").expect("name").py_str().replace('\t', " "), gi("m_TextureFormat", ""),
                gi("m_Width", ""), gi("m_Height", ""), gi("m_MipCount", ""), gi("m_ColorSpace", "0"), gi("m_CompleteImageSize", ""), "-1".into(),
                "0".into(), "0".into(), inline, hex(&pbb), gi("m_ImageCount", "1"), gi("m_TextureDimension", "2"), gi("m_MipsStripped", "0"),
            ];
            out.write_all(f.join("\t").as_bytes()).unwrap();
            out.write_all(b"\n").unwrap();
            n += 1;
        }
    }
    out.flush().unwrap();
    println!("extra textures {} skipped {}", n - first_id, skipped.len());
    for x in &skipped {
        println!("  skipped {}", x);
    }
}
