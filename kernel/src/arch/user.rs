//! Which user program the CPU is set up for.

/// What the CPU needs to run the program of a thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserContext {
    /// Physical address of the root page table.
    root: u64,
    /// Where the kernel's stack starts on every entry from ring 3. The saved FPU state lies
    /// directly above it.
    kernel_stack: u64,
}

#[cfg(test)]
impl UserContext {
    pub const fn from_raw(root: u64, kernel_stack: u64) -> Self {
        Self { root, kernel_stack }
    }
}

#[cfg(target_os = "none")]
pub use kernel_state::*;

#[cfg(target_os = "none")]
mod kernel_state {
    use super::super::entry::{SYSTEM_CALL_STACK, resume};
    use super::super::exception::ExceptionFrame;
    use super::super::{disable_interrupts, fpu, mmu, tables};
    use super::UserContext;
    use core::arch::asm;
    use core::sync::atomic::Ordering;

    /// Bytes at the top of a thread's stack that must stay free for its [`UserContext`].
    pub const CONTEXT_SIZE: u64 = fpu::STATE_SIZE;
    const _: () = assert!(CONTEXT_SIZE.is_multiple_of(fpu::STATE_ALIGNMENT));

    /// Interrupts on, and nothing else but the bit that is always set.
    const INITIAL_FLAGS: u64 = 0x202;

    impl UserContext {
        /// A context with the FPU state that a new program gets.
        ///
        /// # Safety
        /// `stack_top` must be the page-aligned end of the calling thread's stack, with
        /// [`CONTEXT_SIZE`] bytes below it that nothing uses. `root` must be the root of page
        /// tables that have the kernel's upper half. Both must stay valid while the context is in
        /// use.
        pub unsafe fn new(root: u64, stack_top: u64) -> Self {
            let kernel_stack = stack_top - CONTEXT_SIZE;
            // SAFETY: the caller keeps this part of its stack free, and it is aligned.
            unsafe { fpu::write_default_state(kernel_stack) };
            Self { root, kernel_stack }
        }
    }

    /// Makes the CPU leave the program `from` and get ready for the program `to`. `None` stands for
    /// a thread without one, which runs on the page tables at `kernel_root`.
    ///
    /// # Safety
    /// Interrupts must be masked. The CPU must be set up for `from`, unless its program is never
    /// resumed and `from` is `None` for that reason. Both contexts must be valid.
    pub unsafe fn switch_program(
        from: Option<UserContext>,
        to: Option<UserContext>,
        kernel_root: u64,
    ) {
        if let Some(from) = from {
            // SAFETY: the area belongs to this context, and the CPU still allows FPU use for it.
            unsafe { fpu::save(from.kernel_stack) };
        }
        match to {
            Some(to) => {
                SYSTEM_CALL_STACK.store(to.kernel_stack, Ordering::Relaxed);
                // SAFETY: the stack belongs to the thread that runs the program. Its tables have
                // the kernel's upper half. The FPU state comes from `new` or from an earlier
                // `save`, and null selectors are valid for all these registers.
                unsafe {
                    tables::set_kernel_stack(to.kernel_stack);
                    mmu::load_page_table_root(to.root);
                    asm!(
                        "mov ds, {null:x}",
                        "mov es, {null:x}",
                        "mov fs, {null:x}",
                        "mov gs, {null:x}",
                        null = in(reg) 0,
                        options(nostack, preserves_flags),
                    );
                    fpu::allow_use();
                    fpu::restore(to.kernel_stack);
                }
            }
            None => leave_programs(kernel_root),
        }
    }

    /// No code runs in ring 3 until the next switch to a program, so the entry stack is cleared.
    fn leave_programs(kernel_root: u64) {
        fpu::forbid_use();
        if mmu::page_table_root() != kernel_root {
            // SAFETY: the kernel's own tables map everything that it uses.
            unsafe { mmu::load_page_table_root(kernel_root) };
        }
        SYSTEM_CALL_STACK.store(0, Ordering::Relaxed);
        // SAFETY: as described above.
        unsafe { tables::set_kernel_stack(0) };
    }

    /// Starts ring 3 code with `arguments` in rdi and rsi, and zero in every other general register.
    ///
    /// # Safety
    /// The CPU must be set up for the program of the calling thread. The thread's stack is lost.
    pub unsafe fn enter_program(entry: u64, stack_pointer: u64, arguments: [u64; 2]) -> ! {
        disable_interrupts();
        let frame = ExceptionFrame {
            rdi: arguments[0],
            rsi: arguments[1],
            rip: entry,
            cs: tables::USER_CODE_SELECTOR.into(),
            rflags: INITIAL_FLAGS,
            rsp: stack_pointer,
            ss: tables::USER_DATA_SELECTOR.into(),
            ..ExceptionFrame::default()
        };
        // SAFETY: interrupts are masked, and the frame leads to ring 3.
        unsafe { resume(&frame) }
    }
}
