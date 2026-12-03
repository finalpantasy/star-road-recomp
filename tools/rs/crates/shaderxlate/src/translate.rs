//! Translate one NVN stage program (control + data sections) to SPIR-V plus a manifest
//! (port of translate.py).

use std::path::Path;
use std::process::Command;

use crate::container::{self, NvnStage};
use crate::emit::{EmitErr, Emitter};
use crate::json::Value;
use crate::lift::{self, Compat, Program};

pub const TRANSLATOR: &str = "shaderxlate 1";
pub const DEFAULT_SPIRV_VAL: &str = r"A:\AI\Recomps\new-pokemon-snap\tools\vulkan_sdk\Bin\spirv-val.exe";

pub fn spirv_val_path() -> String {
    std::env::var("SPIRV_VAL").unwrap_or_else(|_| DEFAULT_SPIRV_VAL.to_string())
}

pub enum TErr {
    /// A translation failure with a reason (python `translate.Failed`, `Unsupported`, `EmitError`).
    Failed(String),
    /// Anything else (python: an unexpected exception, recorded as "internal error: ...").
    Internal(String),
}

fn program_of(stage: &'static str, control: &[u8], data: &[u8]) -> Result<Program, TErr> {
    let st = NvnStage::new(stage, control, data).map_err(|e| {
        if e.starts_with("data size mismatch") {
            TErr::Internal(format!("ValueError: {}", e))
        } else {
            TErr::Internal(format!("error: {}", e))
        }
    })?;
    let mut p = Program::new(stage, st.code, &st.sph, st.consts, st.key).map_err(|e| TErr::Internal(format!("error: {}", e)))?;
    if stage == "cs" {
        p.local_size = Some(container::local_size(control).map_err(TErr::Failed)?);
    }
    Ok(p)
}

/// Returns (spv bytes, manifest) or the failure.
pub fn translate(stage: &'static str, control: &[u8], data: &[u8], mode: &'static str, compat: &Compat) -> Result<(Vec<u8>, Value), TErr> {
    let prog = program_of(stage, control, data)?;
    let (fnc, info, prog) = lift::lift(prog, compat.clone()).map_err(|e| TErr::Failed(e.0))?;
    let mut em = Emitter::new(fnc, info, prog, mode, compat.clone());
    let spv = match em.run() {
        Ok(s) => s,
        Err(EmitErr::Emit(s)) | Err(EmitErr::Fallback(s)) => return Err(TErr::Failed(s)),
    };
    let key = em.key().to_string();
    let mut man = match em.manifest(&key) {
        Ok(m) => m,
        Err(EmitErr::Emit(s)) | Err(EmitErr::Fallback(s)) => return Err(TErr::Internal(format!("EmitError: {}", s))),
    };
    man.set("insns", Value::Int(em.insns() as i64));
    man.set("translator", Value::s(TRANSLATOR));
    Ok((spv, man))
}

/// spirv-val for Vulkan 1.3 semantics. Returns (ok, message).
pub fn validate(spv_path: &Path) -> Result<(bool, String), String> {
    let out = Command::new(spirv_val_path())
        .args(["--target-env", "vulkan1.3"])
        .arg(spv_path)
        .output()
        .map_err(|e| format!("OSError: {}", e))?;
    let mut msg = String::from_utf8_lossy(&out.stdout).to_string();
    msg.push_str(&String::from_utf8_lossy(&out.stderr));
    Ok((out.status.success(), msg.trim().to_string()))
}
