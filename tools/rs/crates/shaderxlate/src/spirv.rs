//! Minimal SPIR-V module builder (port of spirv.py): ids, deduplicated types and constants, sections.
//! Words are emitted little-endian. Version 1.3.

use std::collections::HashMap;

#[allow(non_upper_case_globals, dead_code)]
pub mod op {
    pub const Name: u32 = 5;
    pub const ExtInstImport: u32 = 11;
    pub const ExtInst: u32 = 12;
    pub const MemoryModel: u32 = 14;
    pub const EntryPoint: u32 = 15;
    pub const ExecutionMode: u32 = 16;
    pub const Capability: u32 = 17;
    pub const TypeVoid: u32 = 19;
    pub const TypeBool: u32 = 20;
    pub const TypeInt: u32 = 21;
    pub const TypeFloat: u32 = 22;
    pub const TypeVector: u32 = 23;
    pub const TypeImage: u32 = 25;
    pub const TypeSampledImage: u32 = 27;
    pub const TypeArray: u32 = 28;
    pub const TypeRuntimeArray: u32 = 29;
    pub const TypeStruct: u32 = 30;
    pub const TypePointer: u32 = 32;
    pub const TypeFunction: u32 = 33;
    pub const ConstantTrue: u32 = 41;
    pub const ConstantFalse: u32 = 42;
    pub const Constant: u32 = 43;
    pub const ConstantComposite: u32 = 44;
    pub const ConstantNull: u32 = 46;
    pub const SpecConstant: u32 = 50;
    pub const SpecConstantComposite: u32 = 51;
    pub const Function: u32 = 54;
    pub const FunctionEnd: u32 = 56;
    pub const Variable: u32 = 59;
    pub const Load: u32 = 61;
    pub const Store: u32 = 62;
    pub const AccessChain: u32 = 65;
    pub const Decorate: u32 = 71;
    pub const MemberDecorate: u32 = 72;
    pub const CompositeConstruct: u32 = 80;
    pub const CompositeExtract: u32 = 81;
    pub const SampledImage: u32 = 86;
    pub const ImageSampleImplicitLod: u32 = 87;
    pub const ImageSampleExplicitLod: u32 = 88;
    pub const ImageSampleDrefImplicitLod: u32 = 89;
    pub const ImageSampleDrefExplicitLod: u32 = 90;
    pub const ImageFetch: u32 = 95;
    pub const ImageGather: u32 = 96;
    pub const ImageDrefGather: u32 = 97;
    pub const ImageWrite: u32 = 99;
    pub const Image: u32 = 100;
    pub const ImageQuerySizeLod: u32 = 103;
    pub const ImageQuerySize: u32 = 104;
    pub const ImageQueryLevels: u32 = 106;
    pub const ConvertFToU: u32 = 109;
    pub const ConvertFToS: u32 = 110;
    pub const ConvertSToF: u32 = 111;
    pub const ConvertUToF: u32 = 112;
    pub const Bitcast: u32 = 124;
    pub const SNegate: u32 = 126;
    pub const FNegate: u32 = 127;
    pub const IAdd: u32 = 128;
    pub const FAdd: u32 = 129;
    pub const ISub: u32 = 130;
    pub const FSub: u32 = 131;
    pub const IMul: u32 = 132;
    pub const FMul: u32 = 133;
    pub const FDiv: u32 = 136;
    pub const Select: u32 = 169;
    pub const IEqual: u32 = 170;
    pub const INotEqual: u32 = 171;
    pub const UGreaterThan: u32 = 172;
    pub const SGreaterThan: u32 = 173;
    pub const UGreaterThanEqual: u32 = 174;
    pub const SGreaterThanEqual: u32 = 175;
    pub const ULessThan: u32 = 176;
    pub const SLessThan: u32 = 177;
    pub const ULessThanEqual: u32 = 178;
    pub const SLessThanEqual: u32 = 179;
    pub const FOrdEqual: u32 = 180;
    pub const FUnordEqual: u32 = 181;
    pub const FOrdNotEqual: u32 = 182;
    pub const FUnordNotEqual: u32 = 183;
    pub const FOrdLessThan: u32 = 184;
    pub const FUnordLessThan: u32 = 185;
    pub const FOrdGreaterThan: u32 = 186;
    pub const FUnordGreaterThan: u32 = 187;
    pub const FOrdLessThanEqual: u32 = 188;
    pub const FUnordLessThanEqual: u32 = 189;
    pub const FOrdGreaterThanEqual: u32 = 190;
    pub const FUnordGreaterThanEqual: u32 = 191;
    pub const LogicalNotEqual: u32 = 165;
    pub const LogicalOr: u32 = 166;
    pub const LogicalAnd: u32 = 167;
    pub const LogicalNot: u32 = 168;
    pub const IsNan: u32 = 156;
    pub const ShiftRightLogical: u32 = 194;
    pub const ShiftRightArithmetic: u32 = 195;
    pub const ShiftLeftLogical: u32 = 196;
    pub const BitwiseOr: u32 = 197;
    pub const BitwiseXor: u32 = 198;
    pub const BitwiseAnd: u32 = 199;
    pub const Not: u32 = 200;
    pub const BitFieldInsert: u32 = 201;
    pub const BitFieldSExtract: u32 = 202;
    pub const BitFieldUExtract: u32 = 203;
    pub const BitCount: u32 = 205;
    pub const EmitVertex: u32 = 218;
    pub const EndPrimitive: u32 = 219;
    pub const LoopMerge: u32 = 246;
    pub const SelectionMerge: u32 = 247;
    pub const Label: u32 = 248;
    pub const Branch: u32 = 249;
    pub const BranchConditional: u32 = 250;
    pub const Switch: u32 = 251;
    pub const Return: u32 = 253;
    pub const Unreachable: u32 = 255;
    pub const GroupNonUniformQuadBroadcast: u32 = 365;
    pub const DemoteToHelperInvocation: u32 = 5380;
}

pub fn cap_num(c: &str) -> u32 {
    match c {
        "Shader" => 1,
        "Geometry" => 2,
        "ClipDistance" => 32,
        "ImageCubeArray" => 34,
        "Sampled1D" => 43,
        "Image1D" => 44,
        "ImageQuery" => 50,
        "ImageGatherExtended" => 25,
        "MultiViewport" => 57,
        "GroupNonUniform" => 61,
        "GroupNonUniformQuad" => 68,
        "ShaderViewportIndexLayerEXT" => 5254,
        "DemoteToHelperInvocation" => 5379,
        "StorageImageWriteWithoutFormat" => 56,
        _ => panic!("unknown capability {}", c),
    }
}

pub fn storage_num(s: &str) -> u32 {
    match s {
        "UniformConstant" => 0,
        "Input" => 1,
        "Uniform" => 2,
        "Output" => 3,
        "Private" => 6,
        "Function" => 7,
        "StorageBuffer" => 12,
        _ => panic!("unknown storage class {}", s),
    }
}

#[allow(non_upper_case_globals, dead_code)]
pub mod dec {
    pub const SpecId: u32 = 1;
    pub const Block: u32 = 2;
    pub const ArrayStride: u32 = 6;
    pub const BuiltIn: u32 = 11;
    pub const NoPerspective: u32 = 13;
    pub const Flat: u32 = 14;
    pub const Invariant: u32 = 18;
    pub const NonWritable: u32 = 24;
    pub const Location: u32 = 30;
    pub const Binding: u32 = 33;
    pub const DescriptorSet: u32 = 34;
    pub const Offset: u32 = 35;
    pub const NoContraction: u32 = 42;
}

#[allow(non_upper_case_globals, dead_code)]
pub mod glsl {
    pub const RoundEven: u32 = 2;
    pub const Trunc: u32 = 3;
    pub const FAbs: u32 = 4;
    pub const SAbs: u32 = 5;
    pub const Floor: u32 = 8;
    pub const Ceil: u32 = 9;
    pub const Sin: u32 = 13;
    pub const Cos: u32 = 14;
    pub const Exp2: u32 = 29;
    pub const Log2: u32 = 30;
    pub const Sqrt: u32 = 31;
    pub const InverseSqrt: u32 = 32;
    pub const FMin: u32 = 37;
    pub const UMin: u32 = 38;
    pub const SMin: u32 = 39;
    pub const FMax: u32 = 40;
    pub const UMax: u32 = 41;
    pub const SMax: u32 = 42;
    pub const Fma: u32 = 50;
    pub const PackHalf2x16: u32 = 58;
    pub const UnpackHalf2x16: u32 = 62;
    pub const FindUMsb: u32 = 75;
    pub const FindSMsb: u32 = 74;
    pub const NMin: u32 = 79;
    pub const NMax: u32 = 80;
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum TKey {
    Void,
    Bool,
    Int(u32, bool),
    Float(u32),
    Vec(u32, u32),
    Arr(u32, u32),
    RtArr(u32),
    Struct(String, Vec<u32>),
    Ptr(String, u32),
    Fn(u32, Vec<u32>),
    Img([u32; 7]),
    SImg(u32),
    Stride(u32),
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum CKey {
    C(u32, u32),
    Cb(bool),
    Cc(u32, Vec<u32>),
    Cn(u32),
}

pub struct Module {
    pub version: (u32, u32),
    pub next_id: u32,
    pub caps: Vec<&'static str>,
    pub exts: Vec<&'static str>,
    pub imports: Vec<(u32, &'static str)>,
    pub entry: Vec<u32>,
    pub modes: Vec<u32>,
    pub names: Vec<u32>,
    pub decos: Vec<u32>,
    pub globals: Vec<u32>,
    pub funcs: Vec<Vec<u32>>,
    types: HashMap<TKey, u32>,
    consts: HashMap<CKey, u32>,
    pub glsl: Option<u32>,
}

pub fn ins(buf: &mut Vec<u32>, opc: u32, words: &[u32]) {
    buf.push((((words.len() + 1) as u32) << 16) | opc);
    buf.extend_from_slice(words);
}

pub fn string(s: &str) -> Vec<u32> {
    let mut b: Vec<u8> = s.as_bytes().to_vec();
    b.push(0);
    while b.len() % 4 != 0 {
        b.push(0);
    }
    b.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

impl Module {
    pub fn new() -> Self {
        Module {
            version: (1, 3),
            next_id: 1,
            caps: vec![],
            exts: vec![],
            imports: vec![],
            entry: vec![],
            modes: vec![],
            names: vec![],
            decos: vec![],
            globals: vec![],
            funcs: vec![],
            types: HashMap::new(),
            consts: HashMap::new(),
            glsl: None,
        }
    }

    pub fn id(&mut self) -> u32 {
        let i = self.next_id;
        self.next_id += 1;
        i
    }

    pub fn cap(&mut self, c: &'static str) {
        if !self.caps.contains(&c) {
            self.caps.push(c);
        }
    }

    pub fn ext(&mut self, e: &'static str) {
        if !self.exts.contains(&e) {
            self.exts.push(e);
        }
    }

    pub fn glsl_id(&mut self) -> u32 {
        if let Some(g) = self.glsl {
            return g;
        }
        let g = self.id();
        self.glsl = Some(g);
        self.imports.push((g, "GLSL.std.450"));
        g
    }

    pub fn name(&mut self, i: u32, s: &str) {
        let mut w = vec![i];
        w.extend(string(s));
        ins(&mut self.names, op::Name, &w);
    }

    pub fn deco(&mut self, i: u32, d: u32, args: &[u32]) {
        let mut w = vec![i, d];
        w.extend_from_slice(args);
        ins(&mut self.decos, op::Decorate, &w);
    }

    pub fn mdeco(&mut self, i: u32, m: u32, d: u32, args: &[u32]) {
        let mut w = vec![i, m, d];
        w.extend_from_slice(args);
        ins(&mut self.decos, op::MemberDecorate, &w);
    }

    fn ty(&mut self, key: TKey, opc: u32, words: &[u32]) -> u32 {
        if let Some(&t) = self.types.get(&key) {
            return t;
        }
        let t = self.id();
        self.types.insert(key, t);
        let mut w = vec![t];
        w.extend_from_slice(words);
        ins(&mut self.globals, opc, &w);
        t
    }

    pub fn t_void(&mut self) -> u32 {
        self.ty(TKey::Void, op::TypeVoid, &[])
    }
    pub fn t_bool(&mut self) -> u32 {
        self.ty(TKey::Bool, op::TypeBool, &[])
    }
    pub fn t_int(&mut self, w: u32, signed: bool) -> u32 {
        self.ty(TKey::Int(w, signed), op::TypeInt, &[w, signed as u32])
    }
    pub fn t_u32(&mut self) -> u32 {
        self.t_int(32, false)
    }
    pub fn t_i32(&mut self) -> u32 {
        self.t_int(32, true)
    }
    pub fn t_f32(&mut self) -> u32 {
        self.ty(TKey::Float(32), op::TypeFloat, &[32])
    }
    pub fn t_vec(&mut self, comp: u32, n: u32) -> u32 {
        self.ty(TKey::Vec(comp, n), op::TypeVector, &[comp, n])
    }
    pub fn t_array(&mut self, el: u32, n: u32) -> u32 {
        let ln = self.const_u32(n);
        self.ty(TKey::Arr(el, n), op::TypeArray, &[el, ln])
    }
    pub fn t_rtarray(&mut self, el: u32) -> u32 {
        self.ty(TKey::RtArr(el), op::TypeRuntimeArray, &[el])
    }
    pub fn t_struct(&mut self, key: &str, members: &[u32]) -> u32 {
        self.ty(TKey::Struct(key.to_string(), members.to_vec()), op::TypeStruct, members)
    }
    pub fn t_ptr(&mut self, sc: &str, t: u32) -> u32 {
        self.ty(TKey::Ptr(sc.to_string(), t), op::TypePointer, &[storage_num(sc), t])
    }
    pub fn t_func(&mut self, ret: u32, params: &[u32]) -> u32 {
        let mut w = vec![ret];
        w.extend_from_slice(params);
        self.ty(TKey::Fn(ret, params.to_vec()), op::TypeFunction, &w)
    }
    #[allow(clippy::too_many_arguments)]
    pub fn t_image(&mut self, sampled: u32, dim: u32, depth: u32, arrayed: u32, ms: u32, sampled_flag: u32, fmt: u32) -> u32 {
        let k = [sampled, dim, depth, arrayed, ms, sampled_flag, fmt];
        self.ty(TKey::Img(k), op::TypeImage, &k)
    }
    pub fn t_sampled_image(&mut self, img: u32) -> u32 {
        self.ty(TKey::SImg(img), op::TypeSampledImage, &[img])
    }

    /// Marks `Stride(t)` seen; true when it was not seen before (python: `('stride', t) not in _types`).
    pub fn stride_first(&mut self, t: u32) -> bool {
        let k = TKey::Stride(t);
        if self.types.contains_key(&k) {
            false
        } else {
            self.types.insert(k, 0);
            true
        }
    }

    pub fn constant(&mut self, t: u32, word: u32) -> u32 {
        let key = CKey::C(t, word);
        if let Some(&c) = self.consts.get(&key) {
            return c;
        }
        let c = self.id();
        self.consts.insert(key, c);
        ins(&mut self.globals, op::Constant, &[t, c, word]);
        c
    }
    pub fn const_u32(&mut self, v: u32) -> u32 {
        let t = self.t_u32();
        self.constant(t, v)
    }
    pub fn const_i32(&mut self, v: i64) -> u32 {
        let t = self.t_i32();
        self.constant(t, (v & 0xFFFF_FFFF) as u32)
    }
    pub fn const_f32_bits(&mut self, bits: u32) -> u32 {
        let t = self.t_f32();
        self.constant(t, bits)
    }
    pub fn const_f32(&mut self, f: f32) -> u32 {
        self.const_f32_bits(f.to_bits())
    }
    pub fn const_bool(&mut self, b: bool) -> u32 {
        let key = CKey::Cb(b);
        if let Some(&c) = self.consts.get(&key) {
            return c;
        }
        let c = self.id();
        self.consts.insert(key, c);
        let t = self.t_bool();
        ins(&mut self.globals, if b { op::ConstantTrue } else { op::ConstantFalse }, &[t, c]);
        c
    }
    pub fn const_composite(&mut self, t: u32, parts: &[u32]) -> u32 {
        let key = CKey::Cc(t, parts.to_vec());
        if let Some(&c) = self.consts.get(&key) {
            return c;
        }
        let c = self.id();
        self.consts.insert(key, c);
        let mut w = vec![t, c];
        w.extend_from_slice(parts);
        ins(&mut self.globals, op::ConstantComposite, &w);
        c
    }
    pub fn const_null(&mut self, t: u32) -> u32 {
        let key = CKey::Cn(t);
        if let Some(&c) = self.consts.get(&key) {
            return c;
        }
        let c = self.id();
        self.consts.insert(key, c);
        ins(&mut self.globals, op::ConstantNull, &[t, c]);
        c
    }
    pub fn spec_u32(&mut self, spec_id: u32, default: u32) -> u32 {
        let c = self.id();
        let t = self.t_u32();
        ins(&mut self.globals, op::SpecConstant, &[t, c, default]);
        self.deco(c, dec::SpecId, &[spec_id]);
        c
    }
    pub fn spec_composite(&mut self, t: u32, parts: &[u32]) -> u32 {
        let c = self.id();
        let mut w = vec![t, c];
        w.extend_from_slice(parts);
        ins(&mut self.globals, op::SpecConstantComposite, &w);
        c
    }
    pub fn gvar(&mut self, ptr_t: u32, sc: &str, init: Option<u32>) -> u32 {
        let v = self.id();
        match init {
            None => ins(&mut self.globals, op::Variable, &[ptr_t, v, storage_num(sc)]),
            Some(i) => ins(&mut self.globals, op::Variable, &[ptr_t, v, storage_num(sc), i]),
        }
        v
    }

    pub fn assemble(&self) -> Vec<u8> {
        let mut out: Vec<u32> = Vec::new();
        for c in &self.caps {
            ins(&mut out, op::Capability, &[cap_num(c)]);
        }
        for e in &self.exts {
            ins(&mut out, 10, &string(e)); // OpExtension
        }
        for (i, n) in &self.imports {
            let mut w = vec![*i];
            w.extend(string(n));
            ins(&mut out, op::ExtInstImport, &w);
        }
        ins(&mut out, op::MemoryModel, &[0, 1]);
        out.extend_from_slice(&self.entry);
        out.extend_from_slice(&self.modes);
        out.extend_from_slice(&self.names);
        out.extend_from_slice(&self.decos);
        out.extend_from_slice(&self.globals);
        for f in &self.funcs {
            out.extend_from_slice(f);
        }
        let mut words = vec![0x07230203, (self.version.0 << 16) | (self.version.1 << 8), 0x00530052, self.next_id, 0];
        words.extend(out);
        let mut bytes = Vec::with_capacity(words.len() * 4);
        for w in words {
            bytes.extend_from_slice(&w.to_le_bytes());
        }
        bytes
    }
}

impl Default for Module {
    fn default() -> Self {
        Self::new()
    }
}
