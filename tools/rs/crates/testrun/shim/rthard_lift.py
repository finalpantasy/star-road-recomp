"""Temporary bridge for `testrun rthard` until the Rust lifter (task-74) exposes the same steps.

The lifting half of tests/test_rthard.py (lift_all) and the LSDA site dump of real_selftest, unchanged, because the lifter modules
(tools/lifter/*.py) are Python-only today. Everything else in rthard is Rust. Delete this file when the Rust lifter takes over.

  python -I rthard_lift.py lift  ROOT IMGDIR CDIR      writes C files and ir_*.bin, prints {"stats":..., "entries":...} as JSON
  python -I rthard_lift.py sites ROOT GAMEIMG OUTFILE  writes the call-site table, prints the count
"""
import array
import json
import os
import shutil
import sys

BASES = {"main": 0x7100000000, "sdk": 0x7110000000, "subsdk0": 0x7120000000}
INTERP_ONLY = {"interp_frame", "interp_cleanup_only"}


def lift(root, img, cdir):
    sys.path.insert(0, os.path.join(root, "tools", "lifter"))
    import lift as lf
    import eh_tables
    import inventory as inv
    import lower as lw
    import gen
    import build
    shutil.rmtree(cdir, ignore_errors=True)
    os.makedirs(cdir)
    stats, names, red_all, entries = {}, [], [], {}
    for m in ("main", "sdk", "subsdk0"):
        j = json.load(open(os.path.join(img, m + ".json")))
        base = BASES[m]
        data = open(os.path.join(img, m + ".img"), "rb").read()
        words = array.array("I")
        words.frombytes(data[:j["text_size"]])
        size = len(data)

        def rd_mem(addr, n, data=data, base=base, size=size):
            o = addr - base
            return None if o < 0 or o + n > size else int.from_bytes(data[o:o + n], "little")
        funcs = [(s, e, n) for s, e, n in j["functions"] if s >= 4 and e <= j["text_size"]]
        want = set(eh_tables.REDIRECT_NAMES)
        redirect = {base + e["value"]: e["name"] for e in inv.load_sym(os.path.join(img, m + ".sym"))
                    if e["defined"] and e["type"] == 2 and e["name"] in want}
        red_all += sorted(redirect.items())
        mod = dict(name=m, base=base, words=words, starts={base + s for s, e, n in funcs},
                   ends={base + s: base + e for s, e, n in funcs}, rd_mem=rd_mem, redirect=redirect)
        h0, h1 = j["mod0"]["eh_frame_hdr"]
        if h1 > h0:
            mod["eh"] = eh_tables.EhInfo(data, base, h0, h1)
        L = lf.Lifter(mod)
        bodies, lifted, interp, failed, tot = [], [], [], [], {}
        for s, e, n in funcs:
            a = base + s
            if n in ("eh_main", "gc_main", "gc_main_control"):
                entries[n] = a
            if n in INTERP_ONLY:
                interp.append(a)
                continue
            try:
                text, info = L.lift(a, base + e)
            except Exception as ex:
                failed.append((a, n, "%s: %s" % (type(ex).__name__, ex)))
                continue
            bodies.append(text)
            lifted.append(a)
            for k in ("eh_sites", "eh_pads", "eh_pads_out", "eh_nosite", "polls", "redirects", "calls"):
                tot[k] = tot.get(k, 0) + info.get(k, 0)
        body = "\n".join(bodies)
        called = set(int(x, 16) for x in build.CALL_RE.findall(body))
        stubs = interp + [a for a, _n, _w in failed]
        protos = "".join("void f_%x(Ctx *restrict c);\n" % x for x in sorted(called | set(lifted) | set(stubs)))
        stub_c = "".join("void f_%x(Ctx *restrict c) { interp_run(c, 0x%xull); }\n" % (a, a) for a in stubs)
        reg = "void reg_%s_0000(void) {\n" % m + "".join("  rt_reg(0x%xull, f_%x);\n" % (a, a) for a in lifted + stubs) + "}\n"
        open(os.path.join(cdir, "%s_0000.c" % m), "w").write('#include "prelude.h"\n' + protos + body + "\n" + stub_c + reg)
        names.append("reg_%s_0000" % m)
        out = bytearray()
        for i, w in enumerate(words):
            try:
                nm, ff = lw.decode_any(w, base + i * 4)
                out += gen.encode(nm, ff)
            except Exception:
                out += gen.encode_bad(w)
        open(os.path.join(img, "ir_%s.bin" % m), "wb").write(out)
        stats[m] = dict(functions=len(funcs), lifted=len(lifted), interpreted=len(interp), failed=failed, redirect_targets=len(redirect), **tot)
    with open(os.path.join(cdir, "regs.c"), "w") as f:
        f.write('#include "prelude.h"\n' + "".join("void %s(void);\n" % n for n in names))
        f.write("static const RtRedirect g_rt_redirects[] = {" + "".join('{0x%xull, "%s"}, ' % r for r in red_all) + "{0, 0}};\n")
        f.write("static void reg_zz_post(void) { eh_post_register(g_rt_redirects, %d); }\n" % len(red_all))
        names.append("reg_zz_post")
        f.write("const RegFn g_reg_chunks[] = {" + ",".join(names) + "};\nconst uint32_t g_reg_nchunks = %d;\n" % len(names))
    print(json.dumps({"stats": stats, "entries": entries}))


def sites(root, gimg, outfile):
    sys.path.insert(0, os.path.join(root, "tools", "lifter"))
    import eh_tables
    n = 0
    with open(outfile, "w") as f:
        for m, base in BASES.items():
            j = json.load(open(os.path.join(gimg, m + ".json")))
            data = open(os.path.join(gimg, m + ".img"), "rb").read()
            h0, h1 = j["mod0"]["eh_frame_hdr"]
            eh = eh_tables.EhInfo(data, base, h0, h1)
            words = array.array("I")
            words.frombytes(data[:j["text_size"]])
            for fs, fe in eh.lsda_ranges():
                for a in range(fs, fe, 4):
                    w = words[(a - base) >> 2]
                    if (w & 0xFC000000) == 0x94000000 or (w & 0xFFFFFC1F) == 0xD63F0000:
                        k, pad, _l, act = eh.site(a + 4)
                        f.write("%x %d %x %x\n" % (a + 4, k, pad, act))
                        n += 1
    print(n)


if __name__ == "__main__":
    if sys.argv[1] == "lift":
        lift(*sys.argv[2:5])
    else:
        sites(*sys.argv[2:5])
