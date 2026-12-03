r"""Run the game executable hidden at BelowNormal with a hard time limit and print the interesting log lines (task-13). Our own code.

  python -I tools/rtprep/run_game.py [--seconds 60] [--log NAME] [--grep REGEX] [-- extra smrpg.exe args]
Log: A:\AI\Recomps\smrpg-work\build\logs\<NAME>.log (default hle_boot)
Takes the machine-wide heavy slot first (tools/rtprep/heavy_lock.py); SMRPG_HEAVY_LOCK=0 skips it for nested calls.
"""
import argparse
import os
import re
import subprocess
import sys

BUILD = r"A:\AI\Recomps\smrpg-work\build"


def gpu_busy():
    """Percent GPU use right now, or None (task-48: other 3D work on the GPU makes runs crawl)."""
    try:
        out = subprocess.run(["nvidia-smi", "--query-gpu=utilization.gpu", "--format=csv,noheader,nounits"],
                             capture_output=True, text=True, timeout=10).stdout
        return max(int(x) for x in out.split())
    except Exception:
        return None


def kill_on_close_job(pid):
    """Put pid in a kill-on-close job held by this process, so the game dies with the runner even if the runner is killed
    (2026-12-03: an orphaned smrpg.exe got stuck and held 4.4 million handles for 44 hours). Returns the job handle or None."""
    import ctypes
    from ctypes import wintypes as W
    k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    k32.CreateJobObjectW.restype = W.HANDLE
    k32.OpenProcess.restype = W.HANDLE
    k32.SetInformationJobObject.argtypes = [W.HANDLE, ctypes.c_int, ctypes.c_void_p, W.DWORD]
    k32.AssignProcessToJobObject.argtypes = [W.HANDLE, W.HANDLE]
    k32.CloseHandle.argtypes = [W.HANDLE]
    job = k32.CreateJobObjectW(None, None)
    if not job:
        return None
    info = (ctypes.c_byte * 144)()                      # JOBOBJECT_EXTENDED_LIMIT_INFORMATION (x64)
    ctypes.c_uint32.from_buffer(info, 16).value = 0x2000  # BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    ph = k32.OpenProcess(0x0001 | 0x0100, False, pid)   # PROCESS_TERMINATE | PROCESS_SET_QUOTA
    ok = ph and k32.SetInformationJobObject(job, 9, info, 144) and k32.AssignProcessToJobObject(job, ph)
    if ph:
        k32.CloseHandle(ph)
    if not ok:
        k32.CloseHandle(job)
        return None
    return job                                          # never closed on purpose: the job closes when this process exits


def run(a):
    busy = gpu_busy()
    if busy is not None and busy >= 30:
        print(f"WARNING: GPU already {busy}% busy before the run; frame rate results may be invalid (task-48)")
    log = os.path.join(BUILD, "logs", a.log + ".log")
    exe = os.path.join(BUILD, "bin", "smrpg.exe")
    env = dict(os.environ)
    if "--audio" not in a.rest:     # task-22: every background run is muted (owner rule): SDL audio driver dummy, and the runtime's audout stays a null sink
        env.setdefault("SDL_AUDIO_DRIVER", "dummy")
        env.setdefault("SDL_AUDIODRIVER", "dummy")
    for kv in a.env:
        k, v = kv.split("=", 1)
        env[k] = v
    cmd = [exe, "--max-seconds", str(a.seconds), "--log", log, "--img", os.path.join(BUILD, "img")] + a.rest
    errf = open(log + ".err", "wb")          # the NVN layer and other host libraries print to stderr
    p = subprocess.Popen(cmd, creationflags=0x4000 | 0x08000000, stdout=subprocess.DEVNULL, stderr=errf, env=env)
    if not kill_on_close_job(p.pid):
        print("WARNING: could not put the game in a kill-on-close job; only the timeout kill protects this run")
    try:
        p.wait(timeout=a.seconds + 30)
    except subprocess.TimeoutExpired:
        subprocess.run(["taskkill", "/PID", str(p.pid), "/T", "/F"], capture_output=True)
        try:
            p.wait(timeout=5)
            print("(killed after timeout)")
        except subprocess.TimeoutExpired:
            print(f"(killed after timeout; WARNING: smrpg.exe pid {p.pid} is still alive, kill it by PID)")
    rx = re.compile(a.grep)
    n = 0
    for line in open(log, errors="replace"):
        if rx.search(line):
            print(line.rstrip()[:300])
            n += 1
            if n > 150:
                print("... (more in log)")
                break
    busy_after = gpu_busy()
    print("gpu busy before", busy, "after", busy_after)
    print("exit code", p.returncode, "log", log)
    return 0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--seconds", type=int, default=60)
    ap.add_argument("--log", default="hle_boot")
    ap.add_argument("--grep", default=r"IPC|sm:|EXIT|FATAL|svcBreak|UNIMPL|BOOT|UNKNOWN|C\+\+ throw|guest thread|crash|Exception")
    ap.add_argument("--env", action="append", default=[])
    ap.add_argument("rest", nargs="*")
    a = ap.parse_args()
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))     # python -I does not add the script directory
    from heavy_lock import heavy_slot, HeavyLockTimeout, EX_TEMPFAIL
    try:
        with heavy_slot("run_game.py"):                              # one heavy process at a time across both leads (task-27)
            return run(a)
    except HeavyLockTimeout as e:
        print("[heavy-lock]", e)
        return EX_TEMPFAIL


if __name__ == "__main__":
    sys.exit(main())
