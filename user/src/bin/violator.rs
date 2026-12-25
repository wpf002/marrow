//! Does one thing that a program may not do. First it logs how the CPU must answer, in the words that
//! the kernel uses for the end of a process.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::layout;
    use core::arch::{asm, naked_asm};
    use core::sync::atomic::{AtomicU64, Ordering};
    use user::system;
    use usertests::{Access, Fault, Kind, Violation};

    user::entry_point!(main);

    type Routine = unsafe extern "sysv64" fn(u64, u64);

    /// One violation in machine code.
    struct Attempt {
        routine: Routine,
        arguments: [u64; 2],
        /// Where the CPU stops, relative to the start of the routine.
        offset: u64,
    }

    macro_rules! routines {
    ($($name:ident: $($line:literal),+;)*) => {
        $(
            #[unsafe(naked)]
            unsafe extern "sysv64" fn $name(_first: u64, _second: u64) {
                naked_asm!($($line,)+ "ret")
            }
        )*
    };
}

    // The violating instruction comes first unless the attempt gives another offset.
    routines! {
        read: "mov rax, [rdi]";
        write: "mov [rdi], rsi";
        execute: "jmp rdi";
        overflow_stack: "2: push rax", "jmp 2b";
        push_with_stack: "mov rsp, rdi", "push rax";
        read_through_fs: "mov rax, fs:[0]";
        read_through_gs: "mov rax, gs:[0]";
        halt: "hlt";
        mask_interrupts: "cli";
        unmask_interrupts: "sti";
        read_port: "in al, 0x60";
        write_port: "out 0x80, al";
        read_control_register: "mov rax, cr3";
        switch_page_tables: "mov cr3, rdi";
        disable_protections: "mov cr4, rdi";
        write_debug_register: "mov dr7, rdi";
        read_model_register: "rdmsr";
        write_model_register: "wrmsr";
        read_performance_counter: "rdpmc";
        load_global_table: "lgdt [rsp]";
        load_interrupt_table: "lidt [rsp]";
        load_task_register: "ltr di";
        load_data_segment: "mov ds, edi";
        call_segment: "push rdi", "push rsi", "retfq";
        invalidate_page: "invlpg [rdi]";
        swap_gs: "swapgs";
        return_from_system_call: "sysretq";
        raise_80: "int 0x80";
        raise_timer: "int 0xe0";
        raise_reschedule: "int 0xe1";
        raise_page_fault: "int 14";
        raise_double_fault: "int 8";
        raise_nmi: "int 2";
        breakpoint: "int3";
        debug_trap: ".byte 0xf1";
        single_step: "push rdi", "popfq", "nop";
        undefined_instruction: "ud2";
        divide: "div rsi";
        sys_enter: "sysenter";
        use_avx: "vxorps ymm0, ymm0, ymm0";
        read_extended_control: "xgetbv";
        read_fs_base: "rdfsbase rax";
        wait_for_x87: "fwait";
        divide_vector: "divps xmm0, xmm1";
        store_global_table: "sgdt [rsp - 16]";
        store_machine_status: "smsw eax";
    }

    const RETURN_INSTRUCTION: u64 = 0xc3;
    static CONSTANT: u64 = 0x0123_4567_89ab_cdef;
    static DATA: AtomicU64 = AtomicU64::new(RETURN_INSTRUCTION);

    fn main(argument: u64) -> i32 {
        let violation = Violation::from_argument(argument).expect("the argument is a violation");
        let attempt = match violation {
            Violation::Memory(access, address) => access_memory(access, address),
            Violation::Kind(kind) => attempt(kind),
        };
        let fault = violation.fault(user::testing::is_amd_cpu());
        announce(&fault, &attempt);
        prepare_fpu(violation);
        let [first, second] = attempt.arguments;
        // SAFETY: the kernel ends the process here. If it doesn't, the routine has at worst destroyed
        // memory of this process, which only has a panic left to do.
        unsafe { (attempt.routine)(first, second) };
        panic!("survived {violation:?}")
    }

    /// Logs the end of the line with which the kernel must report the end of this process.
    fn announce(fault: &Fault, attempt: &Attempt) {
        let Fault { vector, error_code } = *fault;
        let name = fault.name();
        let routine = attempt.routine as usize as u64;
        let target = attempt.arguments[0];
        let is_fetch = attempt.routine as usize == execute as *const () as usize;
        if fault.has_address() {
            let rip = if is_fetch { target } else { routine + attempt.offset };
            user::log!(
                "exception {vector} ({name}), error code {error_code:#x}, address {target:#018x}, rip {rip:#018x}"
            );
        } else {
            let rip = routine + attempt.offset;
            user::log!("exception {vector} ({name}), error code {error_code:#x}, rip {rip:#018x}");
        }
    }

    /// Leaves an arithmetic error behind that the next instruction has to raise. No later than here,
    /// because logging may not disturb it.
    fn prepare_fpu(violation: Violation) {
        /// Everything masked but the division by zero.
        const X87_CONTROL: u16 = 0x037b;
        const SIMD_CONTROL: u32 = 0x1d80;
        match violation {
            // SAFETY: the compiler uses no FPU registers for this target.
            Violation::Kind(Kind::RaiseX87Error) => unsafe {
                asm!("fninit", "fldcw [{}]", "fld1", "fldz", "fdivp st(1), st",
                in(reg) &raw const X87_CONTROL_WORD, options(nostack));
            },
            // SAFETY: as above.
            Violation::Kind(Kind::RaiseSimdError) => unsafe {
                asm!("ldmxcsr [{}]", "xorps xmm1, xmm1", "pcmpeqd xmm0, xmm0", "psrld xmm0, 25",
                "pslld xmm0, 23", in(reg) &raw const SIMD_CONTROL_WORD, options(nostack));
            },
            _ => {}
        }
        static X87_CONTROL_WORD: u16 = X87_CONTROL;
        static SIMD_CONTROL_WORD: u32 = SIMD_CONTROL;
    }

    fn plain(routine: Routine) -> Attempt {
        Attempt { routine, arguments: [0; 2], offset: 0 }
    }

    fn access_memory(access: Access, address: u64) -> Attempt {
        let routine = match access {
            Access::Read => read as Routine,
            Access::Write => write,
            Access::Execute => execute,
        };
        Attempt { routine, arguments: [address, RETURN_INSTRUCTION], offset: 0 }
    }

    fn attempt(kind: Kind) -> Attempt {
        if let Some(attempt) = attempt_on_memory(kind) {
            return attempt;
        }
        let with = |routine, arguments, offset| Attempt { routine, arguments, offset };
        match kind {
            Kind::PushOutsideAddressSpace => with(push_with_stack, [(1 << 47) + 16, 0], 3),
            // Page 0, because the kernel leaves both bases at zero.
            Kind::ReadThroughFs => plain(read_through_fs),
            Kind::ReadThroughGs => plain(read_through_gs),
            Kind::Halt => plain(halt),
            Kind::MaskInterrupts => plain(mask_interrupts),
            Kind::UnmaskInterrupts => plain(unmask_interrupts),
            Kind::ReadPort => plain(read_port),
            Kind::WritePort => plain(write_port),
            Kind::ReadControlRegister => plain(read_control_register),
            Kind::SwitchPageTables => plain(switch_page_tables),
            Kind::DisableProtections => plain(disable_protections),
            Kind::WriteDebugRegister => plain(write_debug_register),
            Kind::ReadModelRegister => plain(read_model_register),
            Kind::WriteModelRegister => plain(write_model_register),
            Kind::ReadPerformanceCounter => plain(read_performance_counter),
            Kind::LoadGlobalTable => plain(load_global_table),
            Kind::LoadInterruptTable => plain(load_interrupt_table),
            Kind::LoadTaskRegister => with(load_task_register, [0x18, 0], 0),
            Kind::LoadKernelSelector => with(load_data_segment, [0x10, 0], 0),
            Kind::CallKernelSegment => with(call_segment, [0x08, layout::IMAGE_START], 2),
            Kind::InvalidatePage => plain(invalidate_page),
            Kind::SwapGs => plain(swap_gs),
            Kind::ReturnFromSystemCall => plain(return_from_system_call),
            Kind::RaiseInterrupt80 => plain(raise_80),
            Kind::RaiseTimerInterrupt => plain(raise_timer),
            Kind::RaiseReschedule => plain(raise_reschedule),
            Kind::RaisePageFault => plain(raise_page_fault),
            Kind::RaiseDoubleFault => plain(raise_double_fault),
            Kind::RaiseNmi => plain(raise_nmi),
            Kind::Breakpoint => plain(breakpoint),
            // The CPU reports these two after the instruction.
            Kind::DebugTrap => with(debug_trap, [0; 2], 1),
            // Trap flag, interrupt flag and the bit that is always set.
            Kind::SingleStep => with(single_step, [0x302, 0], 3),
            Kind::UndefinedInstruction => plain(undefined_instruction),
            Kind::DivideByZero => plain(divide),
            Kind::SysEnter => plain(sys_enter),
            Kind::UseAvx => plain(use_avx),
            Kind::ReadExtendedControl => plain(read_extended_control),
            Kind::ReadFsBase => plain(read_fs_base),
            Kind::RaiseX87Error => plain(wait_for_x87),
            Kind::RaiseSimdError => plain(divide_vector),
            Kind::StoreGlobalTable => plain(store_global_table),
            Kind::StoreMachineStatus => plain(store_machine_status),
            _ => unreachable!("{kind:?} concerns memory"),
        }
    }

    /// `None` if the kind has nothing to do with the program's own memory.
    fn attempt_on_memory(kind: Kind) -> Option<Attempt> {
        let attempt = match kind {
            Kind::WriteOwnCode => access_memory(Access::Write, write as *const () as u64),
            Kind::WriteOwnConstant => access_memory(Access::Write, &raw const CONSTANT as u64),
            Kind::ExecuteOwnStack => {
                // The kernel must stop the fetch, so the code is still there although this returns.
                let code = AtomicU64::new(RETURN_INSTRUCTION);
                access_memory(Access::Execute, code.as_ptr() as u64)
            }
            Kind::ExecuteOwnData => access_memory(Access::Execute, DATA.as_ptr() as u64),
            Kind::ExecuteMappedPage => access_memory(Access::Execute, map_code() as u64),
            Kind::UseAfterUnmap => {
                let page = map_code();
                // SAFETY: only the violation uses the page after this.
                unsafe { system::unmap(page.cast(), layout::PAGE_SIZE) }
                    .expect("the page is mapped");
                access_memory(Access::Read, page as u64)
            }
            Kind::OverflowStack => Attempt {
                routine: overflow_stack,
                arguments: [layout::STACK_BOTTOM - size_of::<u64>() as u64, 0],
                offset: 0,
            },
            Kind::ReadAboveStack => access_memory(Access::Read, layout::STACK_TOP),
            _ => return None,
        };
        Some(attempt)
    }

    /// Uses a new page, so the CPU has its translation at hand afterwards.
    fn map_code() -> *mut u64 {
        let page = system::map(layout::PAGE_SIZE).expect("one page is within the quota").cast();
        // SAFETY: the page is new, writable and big enough.
        let word = unsafe { AtomicU64::from_ptr(page) };
        word.store(RETURN_INSTRUCTION, Ordering::Relaxed);
        assert_eq!(word.load(Ordering::Relaxed), RETURN_INSTRUCTION);
        page
    }
}

user::host_main!();
