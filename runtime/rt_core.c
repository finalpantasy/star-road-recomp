/* Star Road Recomp runtime core (task-5): log, dispatch tables, indirect calls, fatal paths, crash handler.
 * Our own code. */
#include "rt_internal.h"
#include "eh/eh.h"
#include "gc/gc.h"
#include "decomp/swap.h"

uint32_t *g_fn[RT_NMOD];
int g_trace;
int g_continue;
_Thread_local Ctx *tl_ctx;

/* ------------------------------------------------------------------ log */
static FILE *g_logf;
static CRITICAL_SECTION g_logcs;
static LARGE_INTEGER g_qpf, g_q0;
static volatile LONG g_tidnext = 1;
static _Thread_local uint32_t tl_tid;

double rt_now(void) {
    LARGE_INTEGER q;
    QueryPerformanceCounter(&q);
    return (double)(q.QuadPart - g_q0.QuadPart) / (double)g_qpf.QuadPart;
}

/* SMRPG_DETERMINISTIC=1 (task-69): the guest clock is virtual. Ticks = fixed base + presented frames * (1/60 s) + a per-thread call
 * count (each call on a thread moves its clock a few microseconds, so a loop that waits for the clock to move still ends, and the
 * value does not depend on the other threads). Default off: the host clock, unchanged. */
volatile LONG g_rt_vframe;                       /* presented frames, bumped by plat_present_tick */
static int g_det = -1;
int rt_deterministic(void) {
    if (g_det < 0) { const char *e = getenv("SMRPG_DETERMINISTIC"); g_det = (e && *e && *e != '0') ? 1 : 0; }
    return g_det;
}
static _Thread_local uint32_t tl_vframe, tl_vcalls;
static _Thread_local uint64_t tl_vlast;
#define RT_DET_BASE (RT_CNTFRQ * 100000ULL)      /* about 27.7 h of uptime */
#define RT_DET_FRAME (RT_CNTFRQ / 60)
#define RT_DET_CALL 96ULL                        /* 5 us per call on one thread, at most 3/4 of a frame (frame 0, the boot, has no cap) */

uint64_t rt_cntvct(void) {
    if (rt_deterministic()) {
        uint32_t f = (uint32_t)g_rt_vframe;
        if (f != tl_vframe) {
            static int tr = -1;
            if (tr < 0) { const char *e = getenv("SMRPG_DET_TRACE"); tr = (e && *e && *e != '0') ? 1 : 0; }
            if (tr && tl_vcalls) rt_log("dettrace clock frame=%u calls=%u", tl_vframe, tl_vcalls);   /* task-71: diagnosis logging only */
            tl_vframe = f; tl_vcalls = 0;
        }
        uint64_t sub = (uint64_t)(++tl_vcalls) * RT_DET_CALL;
        if (f && sub > RT_DET_FRAME * 3 / 4) sub = RT_DET_FRAME * 3 / 4;       /* stay inside the frame, or deltaTime between frames collapses to 0 and the game freezes */
        uint64_t v = RT_DET_BASE + (uint64_t)f * RT_DET_FRAME + sub;
        if (v <= tl_vlast) v = tl_vlast + 1;
        return tl_vlast = v;
    }
    LARGE_INTEGER q;
    QueryPerformanceCounter(&q);
    uint64_t f = (uint64_t)g_qpf.QuadPart, v = (uint64_t)q.QuadPart;
    return (v / f) * RT_CNTFRQ + (v % f) * RT_CNTFRQ / f;
}

uint32_t rt_tid(void) {
    if (!tl_tid) tl_tid = (uint32_t)InterlockedIncrement(&g_tidnext) - 1;
    return tl_tid;
}

void rt_log_open(const char *path) {
    static int once;
    if (!once) {
        once = 1;
        InitializeCriticalSection(&g_logcs);
        QueryPerformanceFrequency(&g_qpf);
        QueryPerformanceCounter(&g_q0);
    }
    if (path && *path && !g_logf) g_logf = fopen(path, "w");
}

void rt_log(const char *fmt, ...) {
    char buf[2048];
    int n = snprintf(buf, sizeof buf, "[%8.3f T%u] ", rt_now(), rt_tid());
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(buf + n, sizeof buf - (size_t)n - 2, fmt, ap);
    va_end(ap);
    size_t l = strlen(buf);
    buf[l] = '\n';
    buf[l + 1] = 0;
    EnterCriticalSection(&g_logcs);
    fputs(buf, stdout);
    fflush(stdout);
    if (g_logf) {
        fputs(buf, g_logf);
        fflush(g_logf);
    }
    LeaveCriticalSection(&g_logcs);
}

void rt_log_flush(void) {
    EnterCriticalSection(&g_logcs);
    fflush(stdout);
    if (g_logf) fflush(g_logf);
    LeaveCriticalSection(&g_logcs);
}

const char *rt_safe_str(uint64_t addr, char *out, size_t n) {
    SIZE_T got = 0;
    out[0] = 0;
    if (addr < 0x10000) return out;
    if (!ReadProcessMemory(GetCurrentProcess(), (LPCVOID)addr, out, n - 1, &got) && got == 0) return out;
    out[got] = 0;
    for (size_t i = 0; i < got; i++) {
        if (!out[i]) break;
        if ((unsigned char)out[i] < 32 || (unsigned char)out[i] > 126) { out[i] = 0; break; }
    }
    return out;
}

/* ------------------------------------------------------------------ ring buffer */
typedef struct { const char *kind, *name; uint64_t a0, a1, a2; uint32_t tid; double t; } RingEnt;
static RingEnt g_ring[32];
static volatile LONG g_ring_i;

void rt_ring_push(const char *kind, const char *name, uint64_t a0, uint64_t a1, uint64_t a2) {
    LONG i = InterlockedIncrement(&g_ring_i) - 1;
    RingEnt *e = &g_ring[i & 31];
    e->kind = kind; e->name = name; e->a0 = a0; e->a1 = a1; e->a2 = a2; e->tid = rt_tid(); e->t = rt_now();
}

void rt_ring_dump(void) {
    LONG end = g_ring_i, start = end > 32 ? end - 32 : 0;
    rt_log("last %d HLE/svc calls (oldest first):", (int)(end - start));
    for (LONG i = start; i < end; i++) {
        RingEnt *e = &g_ring[i & 31];
        if (!e->kind) continue;
        rt_log("  [%8.3f T%u] %s %s x0=%#llx x1=%#llx x2=%#llx", e->t, e->tid, e->kind, e->name,
               (unsigned long long)e->a0, (unsigned long long)e->a1, (unsigned long long)e->a2);
    }
}

/* ------------------------------------------------------------------ dispatch tables */
static char *g_fn_arena;
static uint32_t g_fn_committed[RT_NMOD];

void rt_fn_tables_init(void) {
    uint64_t per = (GUEST_MOD_SPAN >> 2) * sizeof(uint32_t);
    g_fn_arena = VirtualAlloc(NULL, per * RT_NMOD, MEM_RESERVE, PAGE_READWRITE);
    if (!g_fn_arena) { rt_log("FATAL cannot reserve dispatch tables"); rt_exit(10, "fn table reserve"); }
    for (int m = 0; m < RT_NMOD; m++) g_fn[m] = (uint32_t *)(g_fn_arena + per * (uint64_t)m);
}

static void fn_commit(int m, uint64_t bytes) {
    bytes = (bytes + 0xFFFF) & ~0xFFFFULL;
    if (bytes > GUEST_MOD_SPAN) bytes = GUEST_MOD_SPAN;
    if (bytes <= g_fn_committed[m]) return;
    if (!VirtualAlloc((char *)g_fn[m], bytes, MEM_COMMIT, PAGE_READWRITE)) {
        rt_log("FATAL cannot commit dispatch table %d (%llu bytes)", m, (unsigned long long)bytes);
        rt_exit(10, "fn table commit");
    }
    g_fn_committed[m] = (uint32_t)bytes;
}

void rt_fn_commit_module(int m, uint64_t image_bytes) { fn_commit(m, image_bytes); }

void rt_reg(uint64_t a, GuestFn f) {
    extern char __ImageBase;
    uint64_t m = (a >> 28) & 0xF;
    if ((a >> 32) != 0x71 || m >= RT_NMOD) {
        rt_log("FATAL rt_reg of address %#llx outside the module slots", (unsigned long long)a);
        rt_exit(10, "rt_reg");
    }
    uint64_t idx = (a & (GUEST_MOD_SPAN - 1)) >> 2;
    if ((idx + 1) * 4 > g_fn_committed[m]) fn_commit((int)m, (idx + 1) * 4 + 0x10000);
    g_fn[m][idx] = (uint32_t)((char *)f - &__ImageBase);
}

/* ------------------------------------------------------------------ miss profile */
typedef struct { uint64_t addr, caller; uint64_t count; } MissEnt;
#define MISS_CAP 65536
static MissEnt g_miss[MISS_CAP];
static uint32_t g_nmiss;
static CRITICAL_SECTION g_misscs;
static volatile LONG g_miss_init;

static void miss_note(uint64_t addr, uint64_t caller) {
    if (InterlockedCompareExchange(&g_miss_init, 1, 0) == 0) { InitializeCriticalSection(&g_misscs); g_miss_init = 2; }
    while (g_miss_init != 2) Sleep(0);
    EnterCriticalSection(&g_misscs);
    uint32_t h = (uint32_t)((addr >> 2) * 2654435761u) & (MISS_CAP - 1);
    while (g_miss[h].addr && g_miss[h].addr != addr) h = (h + 1) & (MISS_CAP - 1);
    if (!g_miss[h].addr) {
        g_miss[h].addr = addr; g_miss[h].caller = caller; g_nmiss++;
        const Module *m = ld_module_of(addr);
        if (g_trace || g_nmiss <= 20)
            rt_log("MISS new indirect target %#llx (%s+%#llx) from lr=%#llx -> interpreter", (unsigned long long)addr,
                   m ? m->name : "?", (unsigned long long)(m ? addr - m->base : 0), (unsigned long long)caller);
    }
    g_miss[h].count++;
    LeaveCriticalSection(&g_misscs);
}

static void miss_dump(void) {
    if (!g_nmiss) { rt_log("interpreter misses: none"); return; }
    rt_log("interpreter misses: %u distinct targets (addr, count, first caller)", g_nmiss);
    int shown = 0;
    for (uint32_t i = 0; i < MISS_CAP && shown < 40; i++)
        if (g_miss[i].addr) { rt_log("  miss %#llx x%llu from %#llx", (unsigned long long)g_miss[i].addr, (unsigned long long)g_miss[i].count, (unsigned long long)g_miss[i].caller); shown++; }
    const char *p = getenv("SMRPG_PROFILE");
    if (p && *p) {
        FILE *f = fopen(p, "w");
        if (f) {
            fprintf(f, "addr\tcount\tcaller\n");
            for (uint32_t i = 0; i < MISS_CAP; i++)
                if (g_miss[i].addr) fprintf(f, "%#llx\t%llu\t%#llx\n", (unsigned long long)g_miss[i].addr, (unsigned long long)g_miss[i].count, (unsigned long long)g_miss[i].caller);
            fclose(f);
        }
    }
}

/* ------------------------------------------------------------------ calls */
__thread int g_rt_pure;   /* debug aid (rt_diffcall): while set, guest calls skip lifted code and run in the interpreter */
/* debug aid: SMRPG_ICTRACE=1 keeps the last 256 indirect calls (target, caller, x0, x1, thread) and prints them at a fatal error */
static int g_ictrace = -1;
static struct { uint64_t t, lr, x0, x1; DWORD tid; } g_icring[256];
static volatile LONG g_icn;
static void icring_dump(void) {
    if (g_ictrace <= 0) return;
    LONG n = g_icn;
    for (LONG i = n > 256 ? n - 256 : 0; i < n; i++) {
        int k = (int)(i & 255);
        rt_log("  icall T%lu %#llx from %#llx x0=%#llx x1=%#llx", (unsigned long)g_icring[k].tid, (unsigned long long)g_icring[k].t, (unsigned long long)g_icring[k].lr,
               (unsigned long long)g_icring[k].x0, (unsigned long long)g_icring[k].x1);
    }
}
void rt_icall(Ctx *c, uint64_t t) {
    if (__builtin_expect(g_ictrace != 0, 0)) {
        if (g_ictrace < 0) g_ictrace = getenv("SMRPG_ICTRACE") ? 1 : 0;
        if (g_ictrace) {
            int k = (int)(InterlockedIncrement(&g_icn) - 1) & 255;
            g_icring[k].t = t; g_icring[k].lr = c->x[30]; g_icring[k].x0 = c->x[0]; g_icring[k].x1 = c->x[1]; g_icring[k].tid = GetCurrentThreadId();
        }
    }
    GuestFn f = g_rt_pure ? 0 : rt_lookup(t);
    c->pc = t;                        /* HLE thunks identify their slot from c->pc */
    if (f) { f(c); return; }
    if ((t >> 32) != 0x71 || ((t >> 28) & 0xF) >= RT_NMOD) {
        rt_fatal(c, t ? "indirect call to a non-code address" : "indirect call to null", t);
        return;
    }
    miss_note(t, c->x[30]);
    if (g_trace && getenv("SMRPG_MISSREGS"))
        rt_log("  miss regs: pc=%#llx x0=%#llx x19=%#llx x20=%#llx x23=%#llx x29=%#llx x30=%#llx sp=%#llx", (unsigned long long)t, (unsigned long long)c->x[0],
               (unsigned long long)c->x[19], (unsigned long long)c->x[20], (unsigned long long)c->x[23], (unsigned long long)c->x[29], (unsigned long long)c->x[30],
               (unsigned long long)c->x[31]);
    interp_run(c, t);
}

void rt_dispatch(Ctx *c) { rt_icall(c, c->pc); }

void rt_poll(Ctx *c) { gc_poll(c); }

void rt_call_guest(Ctx *c, uint64_t addr) {
    c->x[30] = RT_SENTINEL;
    c->exc = 0;
    rt_icall(c, addr);
    if (c->exc) {
        char nm[160];
        const char *name = "?";
        if (c->exc_type > 0x10000) {
            uint64_t np = 0;
            SIZE_T got = 0;
            if (ReadProcessMemory(GetCurrentProcess(), (LPCVOID)(c->exc_type + 8), &np, 8, &got) && got == 8)
                name = rt_safe_str(np, nm, sizeof nm);
        }
        rt_log("UNCAUGHT C++ EXCEPTION at guest call boundary: object=%p type_info=%#llx name=%s", c->exc,
               (unsigned long long)c->exc_type, name);
        c->exc = 0;
    }
}

/* ------------------------------------------------------------------ fatal */
static volatile LONG g_dying;
static volatile DWORD g_dying_tid;
/* Another thread is already writing the crash report: wait for it to end the process. If the dying thread itself faults again while
 * reporting, or the report never finishes, end the process here so it can never be left parked forever (2026-12-03: a process lived
 * 44 h stuck after a run). */
static void wait_for_death(void) {
    if (g_dying_tid != GetCurrentThreadId()) Sleep(30000);
    TerminateProcess(GetCurrentProcess(), 6);
    for (;;) Sleep(1000);
}

static void dump_ctx(const Ctx *c) {
    rt_log("guest ctx: pc=%#llx sp=%#llx lr=%#llx fp=%#llx", (unsigned long long)c->pc, (unsigned long long)c->x[31],
           (unsigned long long)c->x[30], (unsigned long long)c->x[29]);
    rt_log("  x0-x7: %#llx %#llx %#llx %#llx %#llx %#llx %#llx %#llx", (unsigned long long)c->x[0], (unsigned long long)c->x[1],
           (unsigned long long)c->x[2], (unsigned long long)c->x[3], (unsigned long long)c->x[4], (unsigned long long)c->x[5],
           (unsigned long long)c->x[6], (unsigned long long)c->x[7]);
    rt_log("  x19-x28: %#llx %#llx %#llx %#llx %#llx %#llx %#llx %#llx %#llx %#llx", (unsigned long long)c->x[19], (unsigned long long)c->x[20],
           (unsigned long long)c->x[21], (unsigned long long)c->x[22], (unsigned long long)c->x[23], (unsigned long long)c->x[24],
           (unsigned long long)c->x[25], (unsigned long long)c->x[26], (unsigned long long)c->x[27], (unsigned long long)c->x[28]);
    const Module *m = ld_module_of(c->x[30]);
    if (m) rt_log("  lr is %s+%#llx", m->name, (unsigned long long)(c->x[30] - m->base));
    m = ld_module_of(c->pc);
    if (m) rt_log("  pc is %s+%#llx", m->name, (unsigned long long)(c->pc - m->base));
    /* guest call chain through the frame pointers (the sdk and il2cpp keep them), as module+offset */
    char bt[900]; int n = 0;
    uint64_t fp = c->x[29];
    for (int i = 0; i < 16 && fp > 0x10000 && !(fp & 7) && n < (int)sizeof bt - 40; i++) {
        if (IsBadReadPtr((const void *)fp, 16)) break;
        uint64_t lr = ((const uint64_t *)fp)[1];
        const Module *lm = ld_module_of(lr);
        n += snprintf(bt + n, sizeof bt - n, " %s+%#llx", lm ? lm->name : "?", (unsigned long long)(lm ? lr - lm->base : lr));
        fp = ((const uint64_t *)fp)[0];
    }
    if (n) rt_log("  guest frames:%s", bt);
}

static void dump_addrs(void) {
    icring_dump();   /* debug aid: SMRPG_DUMPADDR=<hex addr>[,<hex addr>...] dumps 0x60 bytes of guest memory at a fatal error */
    if (getenv("SMRPG_STACKSTR") && tl_ctx) {   /* debug aid: printable runs (8+ chars) in the 24 KiB above the guest sp, e.g. a formatted error message */
        const unsigned char *b = (const unsigned char *)tl_ctx->x[31];
        for (uint64_t i = 0; i < 0x6000 && !IsBadReadPtr(b + i, 16);) {
            uint64_t j = i;
            while (j < 0x6000 && b[j] >= 32 && b[j] < 127) j++;
            if (j - i >= 8) { char t[161]; uint64_t n = j - i < 160 ? j - i : 160; memcpy(t, b + i, n); t[n] = 0; rt_log("  stackstr sp+%#llx: \"%s\"", (unsigned long long)i, t); }
            i = j > i ? j : i + 1;
        }
    }
    const char *d = getenv("SMRPG_DUMPADDR");
    while (d && *d) {
        char *e; uint64_t da = strtoull(d, &e, 16);
        if (e == d) break;
        for (int i = 0; i < 0x60; i += 8) rt_log("  dump %#llx = %#llx", (unsigned long long)(da + i), (unsigned long long)*(uint64_t *)(da + i));
        { char t[161]; int k = 0; for (; k < 160 && ((const char *)da)[k] >= 32 && ((const char *)da)[k] < 127; k++) t[k] = ((const char *)da)[k]; t[k] = 0; rt_log("  dump %#llx as text: \"%s\"", (unsigned long long)da, t); }
        d = (*e == ',') ? e + 1 : e;
    }
}

void rt_fatal(Ctx *c, const char *what, uint64_t arg) {
    if (InterlockedExchange(&g_dying, 1)) wait_for_death();
    g_dying_tid = GetCurrentThreadId();
    rt_log("FATAL: %s (%#llx)", what, (unsigned long long)arg);
    if (c) dump_ctx(c);
    dump_addrs();
    rt_ring_dump();
    rt_exit(3, what);
}

void rt_brk(Ctx *c, uint32_t imm) { rt_fatal(c, "brk instruction executed", imm); }

int svc_stack_grow(uint64_t fa);
static LONG WINAPI rt_veh(EXCEPTION_POINTERS *ep) {
    DWORD code = ep->ExceptionRecord->ExceptionCode;
    if (code == EXCEPTION_ACCESS_VIOLATION && ep->ExceptionRecord->NumberParameters > 1 && svc_stack_grow((uint64_t)ep->ExceptionRecord->ExceptionInformation[1])) return EXCEPTION_CONTINUE_EXECUTION;
    if (code == EXCEPTION_ACCESS_VIOLATION && g_fn_arena) {
        uint64_t fa = (uint64_t)ep->ExceptionRecord->ExceptionInformation[1];
        uint64_t per = (GUEST_MOD_SPAN >> 2) * sizeof(uint32_t);
        if (fa >= (uint64_t)g_fn_arena && fa < (uint64_t)g_fn_arena + per * RT_NMOD) {
            uint64_t pg = fa & ~0xFFFFULL;
            if (VirtualAlloc((void *)pg, 0x10000, MEM_COMMIT, PAGE_READWRITE)) return EXCEPTION_CONTINUE_EXECUTION;
        }
    }
    switch (code) {
    case EXCEPTION_ACCESS_VIOLATION: case EXCEPTION_ILLEGAL_INSTRUCTION: case EXCEPTION_INT_DIVIDE_BY_ZERO:
    case EXCEPTION_STACK_OVERFLOW: case EXCEPTION_PRIV_INSTRUCTION: case EXCEPTION_IN_PAGE_ERROR:
    case EXCEPTION_DATATYPE_MISALIGNMENT: case EXCEPTION_ARRAY_BOUNDS_EXCEEDED:
        break;
    default:
        return EXCEPTION_CONTINUE_SEARCH;
    }
    if (InterlockedExchange(&g_dying, 1)) wait_for_death();
    g_dying_tid = GetCurrentThreadId();
    const EXCEPTION_RECORD *er = ep->ExceptionRecord;
    rt_log("HOST CRASH: code=%#lx host rip=%p (image+%#llx) fault addr=%#llx (%s)", (unsigned long)code, er->ExceptionAddress,
           (unsigned long long)((uintptr_t)er->ExceptionAddress - (uintptr_t)GetModuleHandleA(NULL)),
           (unsigned long long)(er->NumberParameters > 1 ? er->ExceptionInformation[1] : 0),
           er->NumberParameters > 1 ? (er->ExceptionInformation[0] == 0 ? "read" : er->ExceptionInformation[0] == 1 ? "write" : "exec") : "n/a");
    rt_log("  host rsp=%#llx rbp=%#llx", (unsigned long long)ep->ContextRecord->Rsp, (unsigned long long)ep->ContextRecord->Rbp);
    if (tl_ctx) {
        dump_ctx(tl_ctx);
        HleSlot *hs = hle_slot_at(tl_ctx->pc);
        if (hs) rt_log("  guest pc is HLE slot %s", hs->name);
    }
    dump_addrs();
    rt_ring_dump();
    rt_exit(5, "host crash");
}

void rt_install_veh(void) { AddVectoredExceptionHandler(1, rt_veh); }

/* ------------------------------------------------------------------ exit paths */
static volatile LONG g_summarized;

void rt_summary(void) {
    if (InterlockedExchange(&g_summarized, 1)) return;
    eh_summary();
    gc_summary();
    rt_log("---- svc usage (number, name, count) ----");
    for (int i = 0; i < 0x100; i++)
        if (g_svc_count[i]) rt_log("  svc 0x%02x %-28s x%lld", i, svc_name((uint32_t)i), (long long)g_svc_count[i]);
    int nh = hle_nslots(), used = 0;
    rt_log("---- HLE and stub symbols called (kind, symbol, count) ----");
    for (int i = 0; i < nh; i++) {
        HleSlot *s = hle_slot_n(i);
        if (s->count) {
            used++;
            rt_log("  %-5s %-60.60s x%lld%s", s->kind == SLOT_HLE ? "HLE" : s->kind == SLOT_STUB ? "STUB" : s->kind == SLOT_WRAP ? "WRAP" : "INT",
                   s->name, (long long)s->count, s->nn_service ? "  [nn service]" : "");
        }
    }
    rt_log("  %d symbols called of %d slots", used, nh);
    { extern void hle_ipc_summary(void); hle_ipc_summary(); }
    miss_dump();
}

void rt_exit(int code, const char *why) {
#ifdef SMRPG_DECOMP_BUILT
    decomp_summary();
#endif
    rt_log("EXIT code=%d (%s)", code, why ? why : "");
    { extern void prof_dump(void) __attribute__((weak)); if (prof_dump) prof_dump(); }   /* main.c's sampling profiler; absent in the unit-test builds */
    if (code == 4) dump_addrs();   /* watchdog: lets a passing run be compared with a crashing one */
    rt_summary();
    rt_log_flush();
    fflush(NULL);
    /* TerminateProcess, not ExitProcess: DLL detach in the GPU and audio drivers can hang an exiting process with its threads half gone,
     * and a hung process is never reaped (2026-12-03: a recomp process lived 19 h). Nothing here relies on atexit or DLL detach. */
    TerminateProcess(GetCurrentProcess(), (UINT)code);
    for (;;) Sleep(1000);
}

void rt_boot_reached(const char *what, const char *detail) {
    rt_log("========================================================================");
    rt_log("BOOT REACHED: %s %s", what, detail ? detail : "");
    rt_log("========================================================================");
    if (!g_continue) rt_exit(0, "first nn service request reached");
}

/* Debug aid for lifter bisecting: after a lifted call returned (c), replay the same call in the interpreter from the pre-call context and
 * log any difference in x0/x1. Used by hand-edited generated C only; never called by normal builds. */
void rt_diffcall(Ctx *c, const Ctx *pre, uint64_t addr, const char *tag) {
    Ctx t = *pre;
    g_rt_pure = 1;
    interp_run(&t, addr);
    g_rt_pure = 0;
    if (t.x[0] != c->x[0] || t.x[1] != c->x[1] || t.x[31] != c->x[31])
        rt_log("DIFF %s call %#llx args %#llx %#llx %#llx: lifted x0=%#llx x1=%#llx, interp x0=%#llx x1=%#llx", tag, (unsigned long long)addr,
               (unsigned long long)pre->x[0], (unsigned long long)pre->x[1], (unsigned long long)pre->x[2], (unsigned long long)c->x[0],
               (unsigned long long)c->x[1], (unsigned long long)t.x[0], (unsigned long long)t.x[1]);
    else rt_log("same %s call %#llx args %#llx %#llx %#llx -> x0=%#llx x1=%#llx", tag, (unsigned long long)addr, (unsigned long long)pre->x[0],
                (unsigned long long)pre->x[1], (unsigned long long)pre->x[2], (unsigned long long)c->x[0], (unsigned long long)c->x[1]);
}
