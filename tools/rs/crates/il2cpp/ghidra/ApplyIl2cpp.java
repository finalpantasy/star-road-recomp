// Apply the recovered IL2CPP names, origin classes, import labels and C# struct types in Ghidra.
//
// Java GhidraScript port of tools/il2cpp/ghidra_apply_il2cpp.py (Jython). Not compiled or run in the
// port session: neither Ghidra nor a JDK is installed on that machine. Behavior follows the Python
// line by line; compile it in the Ghidra script manager and compare against the Python result.
//
// Input: the TSV files written by export_tables, classify and ghidra_export (Rust tools), by default
// in A:\AI\Recomps\smrpg-work\analysis\il2cpp (override with the first script argument).
//
// Steps: import main_v101.elf (written by nso2elf, base 0x7100000000 baked in) with the ELF loader, answer
// No to auto-analysis, then run this script (Script Manager, or analyzeHeadless ... -noanalysis
// -postScript ApplyIl2cpp.java). It is idempotent.
//
// @category SMRPG

import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;
import ghidra.program.model.data.BooleanDataType;
import ghidra.program.model.data.ByteDataType;
import ghidra.program.model.data.CategoryPath;
import ghidra.program.model.data.DataType;
import ghidra.program.model.data.DataTypeConflictHandler;
import ghidra.program.model.data.DataTypeManager;
import ghidra.program.model.data.DoubleDataType;
import ghidra.program.model.data.FloatDataType;
import ghidra.program.model.data.IntegerDataType;
import ghidra.program.model.data.LongLongDataType;
import ghidra.program.model.data.PointerDataType;
import ghidra.program.model.data.ShortDataType;
import ghidra.program.model.data.SignedByteDataType;
import ghidra.program.model.data.StructureDataType;
import ghidra.program.model.data.UnsignedIntegerDataType;
import ghidra.program.model.data.UnsignedLongLongDataType;
import ghidra.program.model.data.UnsignedShortDataType;
import ghidra.program.model.listing.Function;
import ghidra.program.model.symbol.SourceType;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;

public class ApplyIl2cpp extends GhidraScript {
    private static final long BASE = 0x7100000000L;
    private static final String DEFAULT_DIR = "A:\\AI\\Recomps\\smrpg-work\\analysis\\il2cpp";
    private static final CategoryPath CATEGORY = new CategoryPath("/il2cpp");

    private static class Field {
        int off;
        String name, kind, arg;
    }

    private static class Info {
        String name, under;
        int size;
        boolean vt, isEnum;
        List<Field> fields = new ArrayList<>();
    }

    private final Map<Integer, Info> structs = new TreeMap<>();
    private final Map<Integer, DataType> made = new HashMap<>();
    private final Set<Integer> building = new HashSet<>();

    private static DataType prim(String name) {
        switch (name) {
            case "bool": return BooleanDataType.dataType;
            case "byte": return ByteDataType.dataType;
            case "sbyte": return SignedByteDataType.dataType;
            case "short": return ShortDataType.dataType;
            case "ushort": return UnsignedShortDataType.dataType;
            case "int": return IntegerDataType.dataType;
            case "uint": return UnsignedIntegerDataType.dataType;
            case "long": return LongLongDataType.dataType;
            case "ulong": return UnsignedLongLongDataType.dataType;
            case "float": return FloatDataType.dataType;
            case "double": return DoubleDataType.dataType;
            default: return null;
        }
    }

    private static List<String[]> readTsv(Path path) throws IOException {
        List<String[]> rows = new ArrayList<>();
        boolean first = true;
        for (String line : Files.readAllLines(path, StandardCharsets.UTF_8)) {
            if (first) {
                first = false;
                if (line.startsWith("rva") || line.startsWith("slot_rva")) {
                    continue;
                }
            }
            if (!line.isEmpty()) {
                rows.add(line.split("\t", -1));
            }
        }
        return rows;
    }

    private Address addrOf(long rva) {
        return toAddr(BASE + rva);
    }

    private DataType get(int ti) {
        if (made.containsKey(ti)) {
            return made.get(ti);
        }
        Info info = structs.get(ti);
        if (info == null || building.contains(ti)) {
            return null;
        }
        building.add(ti);
        int size = Math.max(info.size, 1);
        if (info.isEnum) {
            DataType dt = prim(info.under);
            if (dt == null) {
                dt = IntegerDataType.dataType;
            }
            made.put(ti, dt);
            building.remove(ti);
            return dt;
        }
        StructureDataType st = new StructureDataType(CATEGORY, info.name, size);
        DataType ptr = PointerDataType.dataType;
        if (!info.vt && size >= 16) {
            st.replaceAtOffset(0, ptr, 8, "klass", "Il2CppClass*");
            st.replaceAtOffset(8, ptr, 8, "monitor", "");
        }
        for (Field f : info.fields) {
            DataType ftype = null;
            switch (f.kind) {
                case "prim":
                case "enum":
                    ftype = prim(f.arg);
                    break;
                case "ptr":
                    ftype = ptr;
                    break;
                case "vt":
                    ftype = get(Integer.parseInt(f.arg));
                    break;
                default:
                    break;
            }
            if (ftype == null) {
                continue; // generic value type or unresolved: leave the bytes undefined
            }
            int flen = ftype.getLength();
            if (flen <= 0 || f.off < 0 || f.off + flen > size) {
                continue;
            }
            try {
                st.replaceAtOffset(f.off, ftype, flen, f.name, "");
            } catch (Exception e) {
                // overlapping field in a flattened hierarchy
            }
        }
        made.put(ti, st);
        building.remove(ti);
        return st;
    }

    private void buildStructs(Path dir) throws IOException {
        Path path = dir.resolve("ghidra_structs.tsv");
        if (!Files.exists(path)) {
            println("no ghidra_structs.tsv, skipping structs");
            return;
        }
        for (String[] r : readTsv(path)) {
            if (r[0].equals("S")) {
                Info i = new Info();
                i.name = r[2];
                i.size = Integer.parseInt(r[3]);
                i.vt = r[4].equals("1");
                i.isEnum = r[5].equals("1");
                i.under = r.length > 6 ? r[6] : "";
                structs.put(Integer.parseInt(r[1]), i);
            } else if (r[0].equals("F")) {
                Info i = structs.get(Integer.parseInt(r[1]));
                if (i != null) {
                    Field f = new Field();
                    f.off = Integer.parseInt(r[2]);
                    f.name = r[3];
                    f.kind = r[4];
                    f.arg = r.length > 5 ? r[5] : "";
                    i.fields.add(f);
                }
            }
        }
        DataTypeManager dtm = currentProgram.getDataTypeManager();
        int count = 0;
        for (int ti : structs.keySet()) {
            DataType dt = get(ti);
            if (dt instanceof StructureDataType) {
                dtm.addDataType(dt, DataTypeConflictHandler.REPLACE_HANDLER);
                count++;
            }
        }
        println("structs added: " + count);
    }

    private boolean setFunction(long rva, String name, String comment) throws Exception {
        Address a = addrOf(rva);
        Function fn = getFunctionAt(a);
        if (fn == null) {
            disassemble(a);
            fn = createFunction(a, name);
            if (fn == null) {
                return false;
            }
        } else if (!fn.getName().equals(name)) {
            fn.setName(name, SourceType.USER_DEFINED);
        }
        if (comment != null && !comment.isEmpty()) {
            setPlateComment(a, comment);
        }
        return true;
    }

    private static long parseHex(String s) {
        return Long.parseUnsignedLong(s.startsWith("0x") ? s.substring(2) : s, 16);
    }

    private void applyNames(Path dir) throws Exception {
        int done = 0, fail = 0;
        for (String[] r : readTsv(dir.resolve("ghidra_names.tsv"))) {
            if (setFunction(parseHex(r[0]), r[3], r.length > 4 ? r[4] : "")) {
                done++;
            } else {
                fail++;
            }
            if (monitor.isCancelled()) {
                break;
            }
        }
        println("named functions: " + done + ", failed: " + fail);
    }

    private void applyClasses(Path dir) throws Exception {
        int done = 0, fail = 0;
        for (String[] r : readTsv(dir.resolve("ghidra_classes.tsv"))) {
            long rva = parseHex(r[0]);
            if (setFunction(rva, r[2] + "_" + Long.toHexString(rva), "")) {
                done++;
            } else {
                fail++;
            }
            if (monitor.isCancelled()) {
                break;
            }
        }
        println("class named functions: " + done + ", failed: " + fail);
    }

    private void applyImports(Path dir) throws Exception {
        int n = 0;
        for (String[] r : readTsv(dir.resolve("imports.tsv"))) {
            try {
                createLabel(addrOf(parseHex(r[0])), "imp_" + r[1], true);
                n++;
            } catch (Exception e) {
                // label could not be created: skip, as the Python did
            }
        }
        println("import labels: " + n);
    }

    @Override
    protected void run() throws Exception {
        String[] args = getScriptArgs();
        Path dir = Paths.get(args.length > 0 ? args[0] : DEFAULT_DIR);
        if (!currentProgram.getMemory().contains(addrOf(0x100))) {
            printerr(String.format("image base is not %#x: import main_v101.elf (base baked in), not a rebased copy", BASE));
            return;
        }
        buildStructs(dir);
        applyNames(dir);
        applyClasses(dir);
        applyImports(dir);
        println("done");
    }
}
