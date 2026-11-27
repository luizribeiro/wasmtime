//! Raw stack switching support (experimental)
//!
//! Support for embedding hosts that drive native `stack_switch`-style
//! context switches between wasm stacks directly (for example, to
//! implement a guest kernel's task-switching import), instead of the
//! stack-switching proposal instructions in the wasm module.
//!
//! A "raw stack" here is a native fiber (an mmap with wasmtime's
//! continuation-stack layout: a 24-byte control context `{sp, fp, pc}` at
//! its top, then the launch record, then the usable stack) plus the
//! bookkeeping needed to switch between such stacks without the proposal
//! instructions:
//!
//! * [`capture`]/[`restore`] move the store-context fields that a stack
//!   switch must carry with it (the same set wasmtime's fiber machinery
//!   swaps on suspension: the entry/exit bookkeeping plus the stack
//!   limit).
//! * [`new_raw_stack`] allocates a new fiber whose first switch runs a
//!   wasm function (an exported one) with the given arguments, through
//!   the normal array-call entry.
//!
//! The actual context switch (a pure sp/fp/pc exchange) is the caller's
//! business: the 24-byte contexts this module exposes are laid out
//! exactly like wasmtime's own, so any implementation of the proposal's
//! `stack_switch` primitive composes with them.

use crate::prelude::*;
use crate::runtime::vm::{
    continuation_runtime_headroom, VMContinuationStack, VMPayloads, VMStackChain, VMStoreContext,
};
use crate::store::StoreOpaque;
use crate::{AsContextMut, Func};
use core::mem::size_of;
use core::ptr;

const _: () = {
    // The raw copies of the stack chain below rely on `VMStackChain`
    // being exactly two pointer-sized words (its `repr(usize, C)`
    // layout).
    assert!(size_of::<VMStackChain>() == 2 * size_of::<usize>());
};

/// The subset of the store context that must travel with a stack across
/// raw stack switches.
///
/// This mirrors the fields wasmtime itself saves/restores when a fiber
/// is suspended and resumed: the fiber machinery swaps the
/// `last_wasm_exit_*`/`last_wasm_entry_*` fields and the stack chain on
/// every suspension, and the fiber activation does the same for the
/// stack limit. Every compiled wasm function's prologue checks the stack
/// against `stack_limit`, and the trap/unwind path reads the
/// `last_wasm_entry_*` fields, so a host that switches between stacks
/// must move these fields with the stack.
#[derive(Clone, Copy, Debug, Default)]
pub struct StackSwitchContext {
    /// The `stack_limit` field of the store context.
    pub stack_limit: usize,
    /// The `last_wasm_exit_pc` field of the store context.
    pub last_wasm_exit_pc: usize,
    /// The `last_wasm_exit_trampoline_fp` field of the store context.
    pub last_wasm_exit_trampoline_fp: usize,
    /// The `last_wasm_entry_fp` field of the store context.
    pub last_wasm_entry_fp: usize,
    /// The `last_wasm_entry_sp` field of the store context.
    pub last_wasm_entry_sp: usize,
    /// The `last_wasm_entry_trap_handler` field of the store context.
    pub last_wasm_entry_trap_handler: usize,
    /// The `stack_chain` field of the store context, as two raw words
    /// (its discriminant and payload). All zero is the `Absent` chain.
    /// Values must be ones returned by [`capture`] (or all zero); they
    /// are not interpreted by this API.
    pub stack_chain: [usize; 2],
}

fn capture_from(vm_store_context: &VMStoreContext) -> StackSwitchContext {
    // Safety: plain reads of the store context's `UnsafeCell` fields;
    // the raw copy of the stack chain relies on the size check above.
    unsafe {
        StackSwitchContext {
            stack_limit: *vm_store_context.stack_limit.get(),
            last_wasm_exit_pc: *vm_store_context.last_wasm_exit_pc.get(),
            last_wasm_exit_trampoline_fp: *vm_store_context.last_wasm_exit_trampoline_fp.get(),
            last_wasm_entry_fp: *vm_store_context.last_wasm_entry_fp.get(),
            last_wasm_entry_sp: *vm_store_context.last_wasm_entry_sp.get(),
            last_wasm_entry_trap_handler: *vm_store_context.last_wasm_entry_trap_handler.get(),
            stack_chain: {
                let chain = vm_store_context.stack_chain.get() as *const usize;
                [
                    ptr::read_unaligned(chain),
                    ptr::read_unaligned(chain.add(1)),
                ]
            },
        }
    }
}

fn restore_to(vm_store_context: &VMStoreContext, ctx: &StackSwitchContext) {
    // Safety: as in `capture_from`; the raw write of the stack chain
    // relies on the size check above.
    unsafe {
        *vm_store_context.stack_limit.get() = ctx.stack_limit;
        *vm_store_context.last_wasm_exit_pc.get() = ctx.last_wasm_exit_pc;
        *vm_store_context.last_wasm_exit_trampoline_fp.get() = ctx.last_wasm_exit_trampoline_fp;
        *vm_store_context.last_wasm_entry_fp.get() = ctx.last_wasm_entry_fp;
        *vm_store_context.last_wasm_entry_sp.get() = ctx.last_wasm_entry_sp;
        *vm_store_context.last_wasm_entry_trap_handler.get() = ctx.last_wasm_entry_trap_handler;
        let chain = vm_store_context.stack_chain.get() as *mut usize;
        ptr::write_unaligned(chain, ctx.stack_chain[0]);
        ptr::write_unaligned(chain.add(1), ctx.stack_chain[1]);
    }
}

/// Captures the switch-traveling state of the store context of the store
/// backing `instance`.
///
/// Call this just before switching away from a stack, and [`restore`]
/// the captured value just before switching to (or resuming) that same
/// stack, so that the wasm running on the incoming stack sees its own
/// bookkeeping.
pub fn capture(mut store: impl AsContextMut, func: &Func) -> StackSwitchContext {
    let mut store = store.as_context_mut();
    let store: &mut StoreOpaque = &mut store.0;
    let func_ref = func.vm_func_ref(store);
    let _vmctx = unsafe { func_ref.as_ref().vmctx };
    capture_from(store.vm_store_context())
}

/// Restores a state previously obtained from [`capture`] into the store
/// context of the store backing `instance`.
pub fn restore(mut store: impl AsContextMut, func: &Func, ctx: &StackSwitchContext) {
    let mut store = store.as_context_mut();
    let store: &mut StoreOpaque = &mut store.0;
    let func_ref = func.vm_func_ref(store);
    let _vmctx = unsafe { func_ref.as_ref().vmctx };
    restore_to(store.vm_store_context(), ctx)
}

/// A new raw stack: a native fiber that, when a stack switch first
/// lands on its control context, starts running the wasm function it was
/// created for, with the arguments it was created with.
///
/// The stack is a wasmtime continuation stack: its top 24 bytes are the
/// bootstrap control context, and the launch record just below it makes
/// the first entry call the given wasm function through the normal
/// array-call entry (so the entry bookkeeping, trap handling, and stack
/// checks all behave as for a host call).
pub struct RawStack {
    stack: VMContinuationStack,
    /// The args buffer the launch record points at; must outlive every
    /// first entry of the stack (kept alive, never read).
    #[allow(dead_code)]
    args: Box<VMPayloads>,
    /// The wasm function running on this stack; kept alive so its
    /// `VMFuncRef` (and with it the launch record's target) stays valid.
    #[allow(dead_code)]
    func: Func,
}

/// Creates a new raw stack of at least `size` bytes (rounded up to the
/// host page size, plus a guard page) that will run `func` when first
/// switched to.
///
/// `func` must be a function of the instance backing `store` whose wasm
/// type takes exactly `args` many i64 parameters and returns nothing.
/// Each argument is written into the launch record as an i64.
///
/// The caller must keep the instance (and hence `func`'s code) alive at
/// least as long as the returned stack.
pub fn new_raw_stack(
    mut store: impl AsContextMut,
    func: &Func,
    args: &[u64],
    size: usize,
) -> Result<RawStack> {
    let mut store = store.as_context_mut();
    let store: &mut StoreOpaque = &mut store.0;

    let func_ref = func.vm_func_ref(store);
    let func_ref = unsafe { func_ref.as_ref() };
    // The entry's caller context is the function's own instance context;
    // the opaque context is the leading word of the `VMContext`.
    let caller_vmctx = func_ref.vmctx.as_ptr() as *mut crate::runtime::vm::VMContext;

    let parameter_count = u32::try_from(args.len())
        .map_err(|e| format_err!("too many arguments for a raw stack: {e}"))?;
    let headroom = continuation_runtime_headroom(parameter_count, 0)?;

    let stack = VMContinuationStack::new(size)?;
    let mut args_box = Box::new(VMPayloads::empty());

    stack.initialize(
        func_ref as *const _,
        caller_vmctx,
        &mut *args_box,
        parameter_count,
        0,
        false,
        headroom,
    )?;

    // Write the arguments: each `ValRaw` slot is 16 bytes with the i64
    // value in its low half (little-endian host) and the high half zero.
    let data = args_box
        .buffer
        .data
        .expect("initialize allocates the args buffer")
        .as_ptr();
    for (i, &arg) in args.iter().enumerate() {
        let slot = unsafe { data.add(16 * i).cast::<u64>() };
        unsafe {
            slot.add(0).write(arg);
            slot.add(1).write(0);
        }
    }

    Ok(RawStack {
        stack,
        args: args_box,
        func: func.clone(),
    })
}

impl RawStack {
    /// The top of stack of this fiber.
    pub fn top(&self) -> usize {
        self.stack.top().expect("a raw stack is always allocated") as usize
    }

    /// The `stack_limit` to install in the store context when running on
    /// this fiber: the first usable byte of it (above its guard page).
    /// Wasm stack checks compare against this value.
    pub fn stack_limit(&self) -> usize {
        let base = self
            .stack
            .range()
            .expect("a raw stack is always allocated")
            .start;
        // The mmap allocation has a guard page at its bottom.
        base + crate::runtime::vm::host_page_size()
    }

    /// The 24-byte control context at the top of this stack
    /// (`{sp: 0, fp: 8, pc: 16}`): the "parent" context the stack
    /// returns to when the function running on it traps or returns.
    /// `initialize` writes the bootstrap's own entry triple here; a
    /// raw switch should use [`bootstrap_entry`](Self::bootstrap_entry)
    /// to start the stack and may install the parent context here
    /// before the first switch.
    pub fn control_context(&self) -> [u64; 3] {
        let ctx = (self.top() - 24) as *const u64;
        [
            unsafe { ctx.add(0).read_unaligned() },
            unsafe { ctx.add(1).read_unaligned() },
            unsafe { ctx.add(2).read_unaligned() },
        ]
    }

    /// Overwrites the 24-byte control context at the top of this stack
    /// with the given `{sp, fp, pc}`. Used to install the "parent"
    /// context a stack returns to when the function running on it
    /// traps or returns (the continuation bootstrap switches back
    /// through that context).
    pub fn set_control_context(&mut self, sp: u64, fp: u64, pc: u64) {
        let ctx = (self.top() - 24) as *mut u64;
        unsafe {
            ctx.add(0).write_unaligned(sp);
            ctx.add(1).write_unaligned(fp);
            ctx.add(2).write_unaligned(pc);
        }
    }

    /// The entry triple to use when a raw switch first lands on this
    /// stack: `{sp, fp, pc}` with `pc` the continuation bootstrap
    /// (`initialize` writes it at TOS-0x08, `fp` at TOS-0x10 and the
    /// initial `sp` at TOS-0x18). A switch loads these values directly
    /// rather than the TOS-24 control context, so the control context
    /// can already hold the parent context the stack returns to.
    pub fn bootstrap_entry(&self) -> [u64; 3] {
        let top = self.top();
        let ctx = (top - 24) as *const u64;
        unsafe {
            [
                ctx.add(0).read_unaligned(),
                ctx.add(1).read_unaligned(),
                ctx.add(2).read_unaligned(),
            ]
        }
    }
}

// The contained `VMContinuationStack` releases its mapping in its own
// `Drop` implementation; `args` and `func` are plain heap values.
