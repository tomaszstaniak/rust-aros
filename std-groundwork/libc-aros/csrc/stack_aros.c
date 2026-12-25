/* Stacks of a program's own: growing the stack (the crate stacker) and
 * coroutines (wasmtime's fibers).
 *
 * exec keeps the bounds of a task's stack in tc_SPLower and tc_SPUpper, and
 * the scheduler suspends a task whose stack pointer is outside them when it
 * is switched (ABIv11 and mainline, x86_64 and AArch64). A program that moves
 * to another stack has to move the bounds with it.
 *
 * Interface and method: toolchain/sys/stack.c of Rust for PomAROS, Copyright
 * (C) 2026 John KNIPPER, MIT. The names are the same, so the crates patched
 * for it work here; weak, because the stacker patch brings its own copy. */
#include <exec/tasks.h>
#include <proto/exec.h>
#include <stddef.h>

__attribute__((weak)) void *aros_rs_stack_lower(void) {
    return FindTask(NULL)->tc_SPLower;
}

/* Run entry(arg) on the stack [lower, lower + size) and come back. */
__attribute__((weak)) void aros_rs_call_on_stack(void *lower, size_t size, void (*entry)(void *), void *arg) {
    struct StackSwapStruct stack;
    struct StackSwapArgs args = {{ (IPTR)arg }};
    stack.stk_Lower = lower;
    stack.stk_Upper = (UBYTE *)lower + size;
    stack.stk_Pointer = stack.stk_Upper;
    NewStackSwap(&stack, (APTR)entry, &args);
}

/* A switch that is not a call: a coroutine resuming or suspending.
 *
 *     begin(bounds); move the stack pointer; end();   (end on the new stack)
 *
 * bounds holds lower and upper of the stack that is not running, for both
 * sides of the coroutine. Between the two calls the task is not switched, so
 * the scheduler never sees the stack pointer and the bounds disagree. Do
 * nothing else there. */
__attribute__((weak)) void aros_rs_stack_switch_begin(void *bounds[2]) {
    struct Task *me = FindTask(NULL);
    Disable();
    void *lower = me->tc_SPLower, *upper = me->tc_SPUpper;
    me->tc_SPLower = bounds[0];
    me->tc_SPUpper = bounds[1];
    bounds[0] = lower;
    bounds[1] = upper;
}

__attribute__((weak)) void aros_rs_stack_switch_end(void) {
    Enable();
}
