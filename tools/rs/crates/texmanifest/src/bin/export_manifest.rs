//! Port of runtime/gfx/texture/tools/export_manifest.py: one TSV row per Texture2D of the owner's Unity bundles.
//! Usage: export_manifest [--aa ROOT] [--classes TSV] [--out DIR] [--limit N]
use std::io::Write;
use unityfs::{pyjoin, read_tree, set_below_normal, Bundle, Serialized, Value};

fn main() {
    let mut aa = r"A:\AI\Recomps\smrpg-work\v101\romfs\Data\StreamingAssets\aa\Switch".to_string();
    let mut classes = r"A:\AI\Recomps\smrpg-work\analysis\survey\bundle_classes.tsv".to_string();
    let mut out_dir = r"A:\AI\Recomps\smrpg-work\textures".to_string();
    let mut limit = 0usize;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let v = args.get(i + 1).cloned().unwrap_or_default();
        match args[i].as_str() {
            "--aa" => aa = v,
            "--classes" => classes = v,
            "--out" => out_dir = v,
            "--limit" => limit = v.parse().expect("--limit"),
            a => panic!("unknown argument {}", a),
        }
        i += 2;
    }
    set_below_normal();
    std::fs::create_dir_all(pyjoin(&out_dir, "inline")).unwrap();
    let text = std::fs::read_to_string(&classes).expect("classes");
    let mut bundles: Vec<String> = text
        .split('\n')
        .map(|l| l.trim_end_matches('\r'))
        .skip(1)
        .filter(|l| !l.is_empty())
        .map(|l| l.split('\t').map(|s| s.to_string()).collect::<Vec<_>>())
        .filter(|r| r.len() > 3 && r[3].contains("Texture2D="))
        .map(|r| r[0].clone())
        .collect();
    if limit > 0 {
        bundles.truncate(limit);
    }
    let mut out = std::io::BufWriter::new(std::fs::File::create(pyjoin(&out_dir, "manifest.tsv")).unwrap());
    out.write_all(b"id\tbundle\tname\tunity_fmt\twidth\theight\tmips\tcolorspace\tcomplete_size\tres_node_offset\tstream_offset\tstream_size\tinline_file\tblob_hex\timage_count\tdimension\tmips_stripped\n").unwrap();
    let mut n = 0usize;
    let t0 = std::time::Instant::now();
    let empty = Value::Dict(Vec::new());
    for bn in &bundles {
        let mut b = Bundle::open(&pyjoin(&aa, bn));
        let (_nm, o, sz, _fl) = b.nodes[0].clone();
        let d = b.read(o, sz);
        let s = Serialized::parse(&d);
        let resnodes: std::collections::HashMap<String, (String, i64, i64, u32)> = b.nodes[1..].iter().map(|x| (x.0.clone(), x.clone())).collect();
        for obj in &s.objects {
            if obj.class_id != 28 {
                continue;
            }
            let tree = s.types[obj.type_index as usize].tree.as_ref().expect("type tree");
            let v = read_tree(tree, &d, (s.data_offset + obj.byte_offset) as usize);
            let pb = v.get("m_PlatformBlob").expect("m_PlatformBlob");
            let pb = if let Value::Dict(_) = pb { pb.get("Array").expect("Array") } else { pb };
            let sd = match v.get("m_StreamData") {
                Some(x) if x.py_len() > 0 => x,
                _ => &empty,
            };
            let path = match sd.get("path") {
                Some(Value::Str(s)) => s.clone(),
                _ => String::new(),
            };
            let mut res_off: i64 = -1;
            let mut inline = String::new();
            let img = v.get("image data");
            let img_len = img.map(|x| x.py_len()).unwrap_or(0);
            let sd_size = sd.get("size").map(|x| x.int()).unwrap_or(0);
            if sd_size != 0 && !path.is_empty() {
                let key = path.rsplit('/').next().unwrap();
                match resnodes.get(key) {
                    Some(rn) => res_off = rn.1,
                    None => {
                        eprintln!("missing resS node {} in {}", key, bn);
                        std::process::exit(1);
                    }
                }
            } else if img_len > 0 {
                inline = pyjoin(&pyjoin(&out_dir, "inline"), &format!("tex_{:05}.bin", n));
                match img.unwrap() {
                    Value::Bytes(by) => std::fs::write(&inline, by).unwrap(),
                    other => panic!("bytes() of {:?}", other),
                }
            }
            let pbb = match pb {
                Value::Bytes(x) => x.clone(),
                other => panic!("m_PlatformBlob is {:?}", other),
            };
            let hex: String = pbb.iter().map(|x| format!("{:02x}", x)).collect();
            let get_int = |k: &str, def: i128| v.get(k).map(|x| x.py_str()).unwrap_or_else(|| def.to_string());
            let fields = [
                n.to_string(),
                bn.replace('\\', "/"),
                v.get("m_Name").expect("m_Name").py_str().replace('\t', " "),
                v.get("m_TextureFormat").expect("fmt").py_str(),
                v.get("m_Width").expect("w").py_str(),
                v.get("m_Height").expect("h").py_str(),
                v.get("m_MipCount").expect("mips").py_str(),
                get_int("m_ColorSpace", 0),
                v.get("m_CompleteImageSize").expect("size").py_str(),
                res_off.to_string(),
                sd.get("offset").map(|x| x.py_str()).unwrap_or_else(|| "0".into()),
                sd.get("size").map(|x| x.py_str()).unwrap_or_else(|| "0".into()),
                inline,
                hex,
                get_int("m_ImageCount", 1),
                get_int("m_TextureDimension", 2),
                get_int("m_MipsStripped", 0),
            ];
            out.write_all(fields.join("\t").as_bytes()).unwrap();
            out.write_all(b"\n").unwrap();
            n += 1;
        }
    }
    out.flush().unwrap();
    println!("textures {} bundles {} secs {:.1}", n, bundles.len(), t0.elapsed().as_secs_f64());
}
