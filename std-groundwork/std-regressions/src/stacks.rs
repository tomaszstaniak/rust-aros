//! Stacks of the program's own under a busy scheduler: a call on another
//! stack and coroutines, as stacker and wasmtime's fibers make them.
use std::{
    arch::global_asm,
    cell::Cell,
    ffi::c_void,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

unsafe extern "C" {
    fn aros_rs_stack_lower() -> *mut c_void;
    fn aros_rs_call_on_stack(lower: *mut c_void, size: usize, entry: extern "C" fn(*mut c_void), arg: *mut c_void);
    fn aros_rs_stack_switch_begin(bounds: *mut [*mut c_void; 2]);
    fn aros_rs_stack_switch_end();
    /// Save the registers and the stack pointer to `*save`, continue at `load`.
    fn stdreg_switch(save: *mut *mut usize, load: *mut usize);
}

#[cfg(target_arch = "x86_64")]
global_asm!(
    ".globl stdreg_switch",
    "stdreg_switch:",
    "push rbp", "push rbx", "push r12", "push r13", "push r14", "push r15",
    "mov [rdi], rsp",
    "mov rsp, rsi",
    "pop r15", "pop r14", "pop r13", "pop r12", "pop rbx", "pop rbp",
    "ret",
);
#[cfg(target_arch = "aarch64")]
global_asm!(
    ".globl stdreg_switch",
    "stdreg_switch:",
    "sub sp, sp, #160",
    "stp x19, x20, [sp]", "stp x21, x22, [sp, #16]", "stp x23, x24, [sp, #32]", "stp x25, x26, [sp, #48]",
    "stp x27, x28, [sp, #64]", "stp x29, x30, [sp, #80]",
    "stp d8, d9, [sp, #96]", "stp d10, d11, [sp, #112]", "stp d12, d13, [sp, #128]", "stp d14, d15, [sp, #144]",
    "mov x9, sp", "str x9, [x0]",
    "mov sp, x1",
    "ldp x19, x20, [sp]", "ldp x21, x22, [sp, #16]", "ldp x23, x24, [sp, #32]", "ldp x25, x26, [sp, #48]",
    "ldp x27, x28, [sp, #64]", "ldp x29, x30, [sp, #80]",
    "ldp d8, d9, [sp, #96]", "ldp d10, d11, [sp, #112]", "ldp d12, d13, [sp, #128]", "ldp d14, d15, [sp, #144]",
    "add sp, sp, #160",
    "ret",
);

struct Coroutine {
    stack: Vec<u128>,
    /// The bounds and the stack pointer of the side that is not running.
    bounds: [*mut c_void; 2],
    other: *mut usize,
    count: u64,
    lower_seen: bool,
}

thread_local!(static CURRENT: Cell<*mut Coroutine> = const { Cell::new(std::ptr::null_mut()) });

unsafe fn switch(c: *mut Coroutine) {
    unsafe {
        let load = (*c).other;
        aros_rs_stack_switch_begin(&raw mut (*c).bounds);
        stdreg_switch(&raw mut (*c).other, load);
        aros_rs_stack_switch_end();
    }
}

extern "C" fn body() -> ! {
    unsafe {
        aros_rs_stack_switch_end();
        let c = CURRENT.get();
        loop {
            // Ordinary code on the coroutine's stack: allocation and locks.
            let text = format!("{}", (*c).count + 1);
            (*c).count = text.parse().unwrap_or(0);
            (*c).lower_seen = aros_rs_stack_lower() == (*c).stack.as_mut_ptr().cast();
            switch(c);
        }
    }
}

impl Coroutine {
    fn new(size: usize) -> Box<Self> {
        let mut stack = vec![0u128; size / 16];
        let range = stack.as_mut_ptr_range();
        let top = range.end.cast::<usize>();
        // What stdreg_switch takes from the stack: registers, then body.
        let other = unsafe {
            if cfg!(target_arch = "x86_64") {
                let sp = top.sub(8);
                sp.add(6).write(body as extern "C" fn() -> ! as usize);
                sp
            } else {
                let sp = top.sub(20);
                sp.add(11).write(body as extern "C" fn() -> ! as usize);
                sp
            }
        };
        let bounds = [range.start.cast(), range.end.cast()];
        Box::new(Self { stack, bounds, other, count: 0, lower_seen: false })
    }
}

extern "C" fn deep(arg: *mut c_void) {
    fn sum(n: u64) -> u64 {
        let block = std::hint::black_box([n; 64]);
        if n == 0 { 0 } else { block[7] + sum(n - 1) }
    }
    unsafe { *arg.cast::<u64>() = sum(2000) };
}

fn spin_until(stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        std::hint::spin_loop();
    }
}

/// Returns the number of switches, or what went wrong.
pub fn run(say: impl Fn(&str)) -> Result<u64, String> {
    say("one coroutine");
    let mut c = Coroutine::new(256 << 10);
    let p: *mut Coroutine = &mut *c;
    CURRENT.set(p);
    for n in 1..=1000 {
        unsafe { switch(p) };
        if unsafe { (*p).count } != n {
            return Err(format!("one coroutine, switch {n}"));
        }
    }
    drop(c);
    say("call on another stack");
    let mut big = vec![0u128; 4 << 20 >> 4];
    let mut out = 0u64;
    unsafe { aros_rs_call_on_stack(big.as_mut_ptr().cast(), 4 << 20, deep, (&raw mut out).cast()) };
    if out != 2000 * 2001 / 2 {
        return Err(format!("call on another stack: {out}"));
    }
    static STOP: AtomicBool = AtomicBool::new(false);
    say("under load");
    // Tasks that want the processor all the time, so the scheduler switches
    // at every point of the coroutines.
    let busy: Vec<_> = (0..2).map(|_| thread::spawn(|| spin_until(&STOP))).collect();
    let workers: Vec<_> = (0..3)
        .map(|_| {
            thread::spawn(|| {
                let own = unsafe { aros_rs_stack_lower() };
                let mut c = Coroutine::new(256 << 10);
                let p: *mut Coroutine = &mut *c;
                CURRENT.set(p);
                let start = Instant::now();
                let mut n = 0u64;
                while start.elapsed() < Duration::from_secs(4) {
                    for _ in 0..100 {
                        unsafe { switch(p) };
                        n += 1;
                    }
                    let (count, seen) = unsafe { ((*p).count, (*p).lower_seen) };
                    if count != n || !seen || unsafe { aros_rs_stack_lower() } != own {
                        return Err(format!("switch {n}: count {count}, bounds in the coroutine {seen}"));
                    }
                }
                Ok(n * 2)
            })
        })
        .collect();
    let mut total = 0;
    let mut wrong = None;
    for w in workers {
        match w.join() {
            Ok(Ok(n)) => total += n,
            Ok(Err(e)) => wrong = Some(e),
            Err(_) => wrong = Some("panic".into()),
        }
    }
    STOP.store(true, Ordering::Relaxed);
    for b in busy {
        let _ = b.join();
    }
    wrong.map_or(Ok(total), Err)
}
