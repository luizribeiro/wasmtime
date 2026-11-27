// A WORD OF CAUTION
//
// This entire file basically needs to be kept in sync with itself. It's not
// really possible to modify just one bit of this file without understanding
// all the other bits. Documentation tries to reference various bits here and
// there but try to make sure to read over everything before tweaking things!
//
// This is the AArch64 counterpart of `x86_64.rs`. The 24-byte control context
// (see the layout picture at the top of `unix.rs`) is byte-identical on both
// architectures, so the two stubs differ only in the calling convention and
// the register names.

use core::arch::naked_asm;

#[inline(never)] // FIXME(rust-lang/rust#148307)
pub fn wasmtime_continuation_start_address() -> *const () {
    wasmtime_continuation_start as *const ()
}

// This is a pretty special function that has no real signature. Its use is to
// be the "base" function of all fibers. This entrypoint is used in
// `VMContinuationStack::initialize` to bootstrap the execution of a new
// continuation.
//
// We also use this function as a persistent frame on the stack for frame
// pointer walking: on entry, X29 is set to the address of the `fp` field of
// the control context (TOS - 0x10). The control context then has exactly the
// shape of a frame pointer link: `[X29]` is the parent's frame pointer and
// `[X29 + 8]` is the parent's PC, so walking the X29 chain from a frame on
// this continuation lands in the parent continuation.
//
// Note that this function is never called directly. It is only ever entered
// when a `stack_switch` instruction loads its address when switching to a
// stack prepared by `VMContinuationStack::initialize`.
//
// Entry state, re-derived from `VMContinuationStack::initialize`, which
// stores (relative to TOS): this function's address at -0x08, TOS-0x10 at
// -0x10, TOS-total_control_size at -0x18, and the launch record
// {return_value_count, args, caller_vmctx, func_ref} at -0x40-s .. -0x28-s
// where s is the 16-byte-aligned size of the args buffer:
//
// SP:  TOS - 0x40 - s. TOS is page-aligned and 0x40 + s is a multiple of 16,
//      so SP is 16-byte aligned as required by the AAPCS.
// X29: TOS - 0x10, i.e., the `fp` slot of the 24-byte control context
//      {sp: 0, fp: 8, ip: 16} located at TOS - 0x18.
//
// X29 is callee-saved, so it keeps pointing at the control context across
// the call to `fiber_start` below.
//
// (Pointer authentication: on cores without the PAC extension, `paciasp`
// and `bti` are HINT encodings, i.e. no-ops; on ARMv9 they do the job for
// +pauth/+bti builds without changing anything for the common case.)

// ASan and non-ASan builds have nearly identical assembly stubs on x86_64.
// On AArch64 only the non-ASan stub is implemented for now; an ASan variant
// must additionally call `fiber_exit` after `fiber_start` to abandon the
// stack, and can be added later using the same macro structure as
// `x86_64.rs`.
macro_rules! define_wasmtime_continuation_start {
    ($before_start:literal, $after_start:literal $(, $fiber_exit:path)?) => {
        #[unsafe(naked)]
        pub(crate) unsafe extern "C" fn wasmtime_continuation_start() {
            naked_asm!(
                concat!(
                    "
        // TODO(frank-emrich): Restore DWARF information for this function. In
        // the meantime, debugging is possible using frame pointer walking.

        // BTI landing pad for the `br` from the stack_switch lowering (a
        // HINT, i.e. a no-op, on cores without the BTI extension).
        bti c

        //
        // Note that the next 3 instructions amount to popping the launch
        // record into the AArch64 argument registers, i.e., to calling
        // fiber_start with the following arguments:
        // 1. x0: func_ref
        // 2. x1: caller_vmctx
        // 3. x2: args (of type *mut ArrayRef<ValRaw>)
        // 4. x3: return_value_count
        //
        // The record grows towards higher addresses, so the first word on the
        // stack is return_value_count and the last is func_ref.
        ldp x3, x2, [sp]          // x3 = return_value_count, x2 = args
        ldp x1, x0, [sp, #16]     // x1 = caller_vmctx, x0 = func_ref
        add sp, sp, #32           // consume the launch record
        ",
                    $before_start,
                    "
        // Note that X29 already contains the right frame pointer to build a
        // frame pointer chain including the parent continuation:
        // The current value of X29 is where we store the parent frame pointer
        // in the control context!
        //
        // SP is 16-byte aligned here, as the AAPCS requires at a call site.
        // Sign SP before calling the (unauthenticated) Rust function; on
        // cores without PAC this is a HINT, i.e. a no-op.
        paciasp
        bl  {fiber_start}
        ",
                    $after_start,
                    "
        // A failed array call means that the continuation trapped. Preserve
        // this information as the control effect sent to the parent stack.
        // fiber_start returns its bool result in W0; encode it in the
        // payload register X0, mirroring the x86_64 stub's use of RDI.
        cbz w0, 2f
        mov x0, #0                // success -> RETURN_DISCRIMINANT (0)
        b 3f
    2:
        mov x0, {trap_control_effect} // failure -> CONTROL_EFFECT_TRAP_ENCODING
    3:

        // Return to the parent continuation.
        // X29 is callee-saved (no matter if it is used as a frame pointer or
        // not), so its value is still TOS - 0x10.
        // Use that fact to obtain the saved parent PC, SP, and frame pointer
        // from the control context near TOS (sp at -8, fp at 0, ip at +8).
        ldr x9,  [x29, #8]        // parent PC, kept in a temp register
        ldr x8,  [x29, #-8]       // parent SP
        mov sp,  x8
        ldr x29, [x29, #0]        // parent frame pointer (restore last: X29
                                   // is the address base of the loads above)
        br  x9
        "
                ),
                fiber_start = sym super::fiber_start,
                $(fiber_exit = sym $fiber_exit,)?
                trap_control_effect = const (
                    crate::vm::CONTROL_EFFECT_TRAP_ENCODING
                ),
            );
        }
    };
}

#[cfg(asan)]
compile_error!(
    "the aarch64 continuation bootstrap does not have an ASan variant yet; \
     implement the fiber_exit handshake (see the ASan stub in x86_64.rs) and \
     instantiate it here"
);

#[cfg(not(asan))]
define_wasmtime_continuation_start!("", "");

#[test]
fn test_control_effect_payloads() {
    // These assumptions are baked into `wasmtime_continuation_start`.
    assert_eq!(wasmtime_environ::CONTROL_EFFECT_RETURN_DISCRIMINANT, 0);
    // The stub materializes the trap encoding with a single `mov x0, #...`
    // (a MOV wide), which only works because the encoding is a 12-bit
    // immediate shifted by a multiple of 16.
    assert_eq!(
        crate::vm::CONTROL_EFFECT_TRAP_ENCODING,
        (wasmtime_environ::CONTROL_EFFECT_TRAP_DISCRIMINANT as u64) << 32
    );
}
