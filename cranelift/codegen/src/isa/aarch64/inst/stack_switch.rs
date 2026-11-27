use crate::{isa::aarch64::inst::regs, machinst::Reg};

/// The `stack_switch` instruction loads information about the stack to
/// switch to and stores information about the current stack by receiving
/// pointers to memory laid out as in the struct `ControlContext` below.
///
/// The instruction is only supported on aarch64 Linux and macOS at the
/// moment.
///
/// ```
/// #[repr(C)]
/// pub struct ControlContext {
///     pub stack_pointer: *mut u8,
///     pub frame_pointer: *mut u8,
///     pub instruction_pointer: *mut u8,
/// }
/// ```
///
/// Note that this layout is deliberately chosen to make frame pointer walking
/// possible, if desired: The layout enables stack layouts where a
/// `ControlContext` is part of a frame pointer chain, putting the frame
/// pointer next to the corresponding IP.
///
/// The fields correspond to the aarch64 registers `sp`, `x29` (frame
/// pointer) and `x30` (link register, holding the return address). The
/// emission exchanges `sp` and `x29` against the two control contexts;
/// `x30` is not touched, like on x64: the target IP only serves as the
/// branch target, and the true return address is restored by the function
/// epilogue from the frame record. Compile with `preserve_frame_pointers`
/// so that the FP chain is maintained across the switch, which keeps the
/// link register saved right next to it in every frame and makes the
/// switched stacks walkable by frame pointer; without it the switch still
/// works, `x29` merely round-tripping as a callee-saved value.
///
/// We never actually interact with values of that type in Cranelift, but are
/// only interested in its layout for the purposes of generating code.
pub struct ControlContextLayout {
    pub stack_pointer_offset: usize,
    pub frame_pointer_offset: usize,
    pub ip_offset: usize,
}

pub fn control_context_layout() -> ControlContextLayout {
    ControlContextLayout {
        stack_pointer_offset: 0,
        frame_pointer_offset: 8,
        ip_offset: 16,
    }
}

/// The register used for handing over the payload when switching stacks.
///
/// We must use a fixed register for sending and receiving the payload: When
/// switching from one stack to another using two matching `stack_switch`
/// instructions, they must agree on the register where the payload is,
/// similar to a calling convention. The same holds when `stack_switch`-ing
/// to a newly initialized stack, where the entry trampoline must know which
/// register the payload is in.
///
/// We use `x0`, the first SysV argument/return register, mirroring x64's
/// `rdi`.
pub fn payload_register() -> Reg {
    regs::xreg(0)
}
