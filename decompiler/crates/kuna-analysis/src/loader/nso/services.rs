//! AArch64 leaf wrappers, not arbitrary inline SVC instructions. Shared ABI:
//! <https://github.com/switchbrew/libnx/blob/master/nx/source/kernel/svc.s> and
//! <https://github.com/ouncebrew/libounce/blob/main/nx/source/kernel/svc.s>
//! have identical sequences, as do their `nx/include/switch/kernel/svc.h` declarations.
//! IDs and register widths: <https://switchbrew.org/wiki/SVC>. Omit ambiguous IDs.

const RET: u32 = 0xd65f03c0;
const LIMIT: usize = 1024;

enum Shape {
    Direct,
    Out32,
    Out64,
    PageInfo,
    TwoHandles,
}

macro_rules! svc {
    ($shape:ident, $name:ident, $args:literal) => {
        svc!($shape, $name, $args, "unsigned int")
    };
    ($shape:ident, $name:ident, $args:literal, $ret:literal) => {
        (
            Shape::$shape,
            stringify!($name),
            concat!($ret, " ", stringify!($name), "(", $args, ")"),
            $args,
            $ret != "void",
        )
    };
}

#[rustfmt::skip]
fn service(id: u16, switch2: bool) -> Option<(Shape, &'static str, &'static str, &'static str, bool)> {
    Some(match id {
        0x01 => svc!(Out64, svcSetHeapSize, "void **out, unsigned long long size"),
        0x02 => svc!(Direct, svcSetMemoryPermission, "void *addr, unsigned long long size, unsigned int perm"),
        0x03 => svc!(Direct, svcSetMemoryAttribute, "void *addr, unsigned long long size, unsigned int mask, unsigned int attr"),
        0x04 => svc!(Direct, svcMapMemory, "void *dst, void *src, unsigned long long size"),
        0x05 => svc!(Direct, svcUnmapMemory, "void *dst, void *src, unsigned long long size"),
        0x06 => svc!(PageInfo, svcQueryMemory, "void *info, unsigned int *page, unsigned long long addr"),
        0x07 => svc!(Direct, svcExitProcess, "void", "void"),
        0x08 => svc!(Out32, svcCreateThread, "unsigned int *out, void *entry, void *arg, void *stack, int priority, int core"),
        0x09 => svc!(Direct, svcStartThread, "unsigned int thread"),
        0x0a => svc!(Direct, svcExitThread, "void", "void"),
        0x0b => svc!(Direct, svcSleepThread, "long long ns", "void"),
        0x0c => svc!(Out32, svcGetThreadPriority, "int *priority, unsigned int thread"),
        0x0d => svc!(Direct, svcSetThreadPriority, "unsigned int thread, int priority"),
        0x0f => svc!(Direct, svcSetThreadCoreMask, "unsigned int thread, int core, unsigned long long mask"),
        0x10 => svc!(Direct, svcGetCurrentProcessorNumber, "void"),
        0x11 => svc!(Direct, svcSignalEvent, "unsigned int event"),
        0x12 => svc!(Direct, svcClearEvent, "unsigned int event"),
        0x13 => svc!(Direct, svcMapSharedMemory, "unsigned int handle, void *addr, unsigned long long size, unsigned int perm"),
        0x14 => svc!(Direct, svcUnmapSharedMemory, "unsigned int handle, void *addr, unsigned long long size"),
        0x15 => svc!(Out32, svcCreateTransferMemory, "unsigned int *out, void *addr, unsigned long long size, unsigned int perm"),
        0x16 => svc!(Direct, svcCloseHandle, "unsigned int handle"),
        0x17 => svc!(Direct, svcResetSignal, "unsigned int handle"),
        0x18 => svc!(Out32, svcWaitSynchronization, "int *index, const unsigned int *handles, int count, long long timeout"),
        0x19 => svc!(Direct, svcCancelSynchronization, "unsigned int thread"),
        0x1a => svc!(Direct, svcArbitrateLock, "unsigned int owner, unsigned int *addr, unsigned int tag"),
        0x1b => svc!(Direct, svcArbitrateUnlock, "unsigned int *addr"),
        0x1c => svc!(Direct, svcWaitProcessWideKeyAtomic, "unsigned int *addr, unsigned int *key, unsigned int tag, long long timeout"),
        0x1d => svc!(Direct, svcSignalProcessWideKey, "unsigned int *key, int count", "void"),
        0x1e => svc!(Direct, svcGetSystemTick, "void", "unsigned long long"),
        0x1f => svc!(Out32, svcConnectToNamedPort, "unsigned int *session, const char *name"),
        0x20 => svc!(Direct, svcSendSyncRequestLight, "unsigned int session"),
        0x21 => svc!(Direct, svcSendSyncRequest, "unsigned int session"),
        0x22 => svc!(Direct, svcSendSyncRequestWithUserBuffer, "void *buffer, unsigned long long size, unsigned int session"),
        0x23 => svc!(Out32, svcSendAsyncRequestWithUserBuffer, "unsigned int *event, void *buffer, unsigned long long size, unsigned int session"),
        0x24 => svc!(Out64, svcGetProcessId, "unsigned long long *id, unsigned int process"),
        0x25 => svc!(Out64, svcGetThreadId, "unsigned long long *id, unsigned int thread"),
        0x27 => svc!(Direct, svcOutputDebugString, "const char *str, unsigned long long size"),
        0x28 => svc!(Direct, svcReturnFromException, "unsigned int result", "void"),
        0x29 => svc!(Out64, svcGetInfo, "unsigned long long *out, unsigned int type, unsigned int handle, unsigned long long subtype"),
        0x2a => svc!(Direct, svcFlushEntireDataCache, "void", "void"),
        0x2b => svc!(Direct, svcFlushDataCache, "void *addr, unsigned long long size"),
        0x2c => svc!(Direct, svcMapPhysicalMemory, "void *addr, unsigned long long size"),
        0x2d => svc!(Direct, svcUnmapPhysicalMemory, "void *addr, unsigned long long size"),
        0x30 => svc!(Out64, svcGetResourceLimitLimitValue, "long long *out, unsigned int limit, unsigned int resource"),
        0x31 => svc!(Out64, svcGetResourceLimitCurrentValue, "long long *out, unsigned int limit, unsigned int resource"),
        0x32 => svc!(Direct, svcSetThreadActivity, "unsigned int thread, unsigned int activity"),
        0x33 => svc!(Direct, svcGetThreadContext3, "void *context, unsigned int thread"),
        0x35 => svc!(Direct, svcSignalToAddress, "void *addr, unsigned int signal, int value, int count"),
        0x36 => svc!(Direct, svcSynchronizePreemptionState, "void", "void"),
        0x37 => svc!(Out64, svcGetResourceLimitPeakValue, "long long *out, unsigned int limit, unsigned int resource"),
        0x39 => svc!(Out32, svcCreateIoPool, "unsigned int *out, unsigned int pool_type"),
        0x3a => svc!(Out32, svcCreateIoRegion, "unsigned int *out, unsigned int pool, unsigned long long addr, unsigned long long size, unsigned int mapping, unsigned int perm"),
        0x3d => svc!(Direct, svcChangeKernelTraceState, "unsigned int state", "void"),
        0x40 => svc!(TwoHandles, svcCreateSession, "unsigned int *server, unsigned int *client, unsigned int light, unsigned long long name"),
        0x41 => svc!(Out32, svcAcceptSession, "unsigned int *session, unsigned int port"),
        0x42 => svc!(Direct, svcReplyAndReceiveLight, "unsigned int handle"),
        0x43 => svc!(Out32, svcReplyAndReceive, "int *index, const unsigned int *handles, int count, unsigned int target, long long timeout"),
        0x44 => svc!(Out32, svcReplyAndReceiveWithUserBuffer, "int *index, void *buffer, unsigned long long size, const unsigned int *handles, int count, unsigned int target, long long timeout"),
        0x45 => svc!(TwoHandles, svcCreateEvent, "unsigned int *server, unsigned int *client"),
        0x46 => svc!(Direct, svcMapIoRegion, "unsigned int region, void *addr, unsigned long long size, unsigned int perm"),
        0x47 => svc!(Direct, svcUnmapIoRegion, "unsigned int region, void *addr, unsigned long long size"),
        0x48 => svc!(Direct, svcMapPhysicalMemoryUnsafe, "void *addr, unsigned long long size"),
        0x49 => svc!(Direct, svcUnmapPhysicalMemoryUnsafe, "void *addr, unsigned long long size"),
        0x4a => svc!(Direct, svcSetUnsafeLimit, "unsigned long long size"),
        0x4b => svc!(Out32, svcCreateCodeMemory, "unsigned int *out, void *src, unsigned long long size"),
        0x4c => svc!(Direct, svcControlCodeMemory, "unsigned int handle, unsigned int op, void *dst, unsigned long long size, unsigned long long perm"),
        0x4d => svc!(Direct, svcSleepSystem, "void", "void"),
        0x4e => svc!(Out32, svcReadWriteRegister, "unsigned int *out, unsigned long long addr, unsigned int mask, unsigned int value"),
        0x4f => svc!(Direct, svcSetProcessActivity, "unsigned int process, unsigned int activity"),
        0x50 => svc!(Out32, svcCreateSharedMemory, "unsigned int *out, unsigned long long size, unsigned int local_perm, unsigned int other_perm"),
        0x51 => svc!(Direct, svcMapTransferMemory, "unsigned int handle, void *addr, unsigned long long size, unsigned int perm"),
        0x52 => svc!(Direct, svcUnmapTransferMemory, "unsigned int handle, void *addr, unsigned long long size"),
        0x53 => svc!(Out32, svcCreateInterruptEvent, "unsigned int *out, unsigned long long irq, unsigned int flag"),
        0x56 => svc!(Out32, svcCreateDeviceAddressSpace, "unsigned int *out, unsigned long long addr, unsigned long long size"),
        0x57 => svc!(Direct, svcAttachDeviceAddressSpace, "unsigned long long device, unsigned int handle"),
        0x58 => svc!(Direct, svcDetachDeviceAddressSpace, "unsigned long long device, unsigned int handle"),
        0x5d => svc!(Direct, svcInvalidateProcessDataCache, "unsigned int process, unsigned long long addr, unsigned long long size"),
        0x5e => svc!(Direct, svcStoreProcessDataCache, "unsigned int process, unsigned long long addr, unsigned long long size"),
        0x5f => svc!(Direct, svcFlushProcessDataCache, "unsigned int process, unsigned long long addr, unsigned long long size"),
        0x60 => svc!(Out32, svcDebugActiveProcess, "unsigned int *out, unsigned long long pid"),
        0x61 => svc!(Direct, svcBreakDebugProcess, "unsigned int debug"),
        0x62 => svc!(Direct, svcTerminateDebugProcess, "unsigned int debug"),
        0x63 => svc!(Direct, svcGetDebugEvent, "void *event, unsigned int debug"),
        0x65 => svc!(Out32, svcGetProcessList, "int *count, unsigned long long *ids, unsigned int max_ids"),
        0x66 => svc!(Out32, svcGetThreadList, "int *count, unsigned long long *ids, unsigned int max_ids, unsigned int debug"),
        0x67 => svc!(Direct, svcGetDebugThreadContext, "void *ctx, unsigned int debug, unsigned long long tid, unsigned int flags"),
        0x68 => svc!(Direct, svcSetDebugThreadContext, "unsigned int debug, unsigned long long tid, const void *ctx, unsigned int flags"),
        0x69 => svc!(PageInfo, svcQueryDebugProcessMemory, "void *info, unsigned int *page, unsigned int debug, unsigned long long addr"),
        0x6a => svc!(Direct, svcReadDebugProcessMemory, "void *buffer, unsigned int debug, unsigned long long addr, unsigned long long size"),
        0x6b => svc!(Direct, svcWriteDebugProcessMemory, "unsigned int debug, const void *buffer, unsigned long long addr, unsigned long long size"),
        0x6c => svc!(Direct, svcSetHardwareBreakPoint, "unsigned int which, unsigned long long flags, unsigned long long value"),
        0x6f => svc!(Out64, svcGetSystemInfo, "unsigned long long *out, unsigned long long type, unsigned int handle, unsigned long long subtype"),
        0x70 => svc!(TwoHandles, svcCreatePort, "unsigned int *server, unsigned int *client, int max_sessions, unsigned char light, const char *name"),
        0x71 => svc!(Out32, svcManageNamedPort, "unsigned int *server, const char *name, int max_sessions"),
        0x72 => svc!(Out32, svcConnectToPort, "unsigned int *session, unsigned int port"),
        0x73 => svc!(Direct, svcSetProcessMemoryPermission, "unsigned int process, unsigned long long addr, unsigned long long size, unsigned int perm"),
        0x74 => svc!(Direct, svcMapProcessMemory, "void *dst, unsigned int process, unsigned long long src, unsigned long long size"),
        0x75 => svc!(Direct, svcUnmapProcessMemory, "void *dst, unsigned int process, unsigned long long src, unsigned long long size"),
        0x76 => svc!(PageInfo, svcQueryProcessMemory, "void *info, unsigned int *page, unsigned int process, unsigned long long addr"),
        0x77 => svc!(Direct, svcMapProcessCodeMemory, "unsigned int process, unsigned long long dst, unsigned long long src, unsigned long long size"),
        0x78 => svc!(Direct, svcUnmapProcessCodeMemory, "unsigned int process, unsigned long long dst, unsigned long long src, unsigned long long size"),
        0x79 => svc!(Out32, svcCreateProcess, "unsigned int *out, const void *info, const unsigned int *caps, unsigned long long count"),
        0x7a => svc!(Direct, svcStartProcess, "unsigned int process, int priority, int core, unsigned long long stack_size"),
        0x7b => svc!(Direct, svcTerminateProcess, "unsigned int process"),
        0x7c => svc!(Out64, svcGetProcessInfo, "long long *out, unsigned int process, unsigned int which"),
        0x7d => svc!(Out32, svcCreateResourceLimit, "unsigned int *out"),
        0x7e => svc!(Direct, svcSetResourceLimitLimitValue, "unsigned int limit, unsigned int resource, unsigned long long value"),
        // SwitchBrew [S2]. 0x81 returns a PhysicalMemoryInfo, not a direct leaf.
        0x80 if switch2 => svc!(Direct, svcSetGpuMemoryAttribute, "void *addr, unsigned long long size, unsigned int mask, unsigned int attr"),
        0x82 if switch2 => svc!(Direct, svcUnlockGpuSharableMemory, "unsigned int process, void *addr, unsigned long long size"),
        0x84 if switch2 => svc!(Direct, svcMapRemoteMemory, "unsigned int process, void *addr, unsigned long long size"),
        0x85 if switch2 => svc!(Direct, svcUnmapRemoteMemory, "unsigned int process, void *addr, unsigned long long size"),
        0x90 => svc!(Direct, svcMapInsecurePhysicalMemory, "void *addr, unsigned long long size"),
        0x91 => svc!(Direct, svcUnmapInsecurePhysicalMemory, "void *addr, unsigned long long size"),
        _ => return None,
    })
}

/// Output pointers saved by the wrapper are not kernel arguments. Other
/// arguments stay in their original register slots, including after a hole.
pub(super) fn registers(id: u16, switch2: bool) -> Option<kuna_decomp::kuna_syscallregs::HorizonSvc> {
    use kuna_decomp::kuna_syscallregs::HorizonSvc;
    let (shape, _, _, args, result) = service(id, switch2)?;
    let mut inputs = [0; 8];
    if args != "void" {
        for (slot, arg) in args.split(", ").enumerate() {
            inputs[slot] = if arg.contains('*') || arg.contains("long long") { 8 } else { 4 };
        }
    }
    let extra = match shape {
        Shape::Direct => 0,
        Shape::Out32 | Shape::Out64 => {
            inputs[0] = 0;
            1
        }
        Shape::PageInfo => {
            inputs[1] = 0;
            1
        }
        Shape::TwoHandles => {
            inputs[..2].fill(0);
            2
        }
    };
    // The public wrapper takes a wider argument than the kernel for these slots.
    match id {
        0x4c => inputs[4] = 4,
        0x79 => inputs[3] = 4,
        _ => {}
    }
    Some(HorizonSvc { inputs, result, extra, noreturn: matches!(id, 0x07 | 0x0a | 0x28) })
}

fn entry(text: &[u8], at: usize, shape: Shape) -> Option<usize> {
    let word = |pos: usize| {
        text.get(pos..pos + 4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    };
    let start = match shape {
        Shape::Direct => {
            if word(at + 4)? != RET {
                return None;
            }
            at
        }
        Shape::TwoHandles => {
            let start = at.checked_sub(4)?;
            if word(start)? != 0xa9bf07e0 || word(at + 8)? != 0xb9000061 {
                return None;
            }
            let paired = word(at + 4)? == 0xa8c113e3
                && word(at + 12)? == 0xb9000082
                && word(at + 16)? == RET;
            if !paired
                && !(word(at + 4)? == 0xf94003e3
                    && word(at + 12)? == 0xf94007e3
                    && word(at + 16)? == 0xb9000062
                    && word(at + 20)? == 0x910043ff
                    && word(at + 24)? == RET)
            {
                return None;
            }
            start
        }
        Shape::Out32 | Shape::Out64 | Shape::PageInfo => {
            let start = at.checked_sub(4)?;
            let save = if matches!(shape, Shape::PageInfo) {
                0xf81f0fe1
            } else {
                0xf81f0fe0
            };
            let store = if matches!(shape, Shape::Out64) {
                0xf9000041
            } else {
                0xb9000041
            };
            if word(start)? != save || word(at + 8)? != store {
                return None;
            }
            match word(at + 4)? {
                0xf84107e2 if word(at + 12)? == RET => {}
                0xf94003e2 if word(at + 12)? == 0x910043ff && word(at + 16)? == RET => {}
                _ => return None,
            }
            start
        }
    };
    let mut boundary = start;
    while boundary >= 4 && word(boundary - 4)? == 0xd503201f {
        boundary -= 4;
    }
    let prev = boundary.checked_sub(4).and_then(word);
    if start == 0 || matches!(prev, Some(0 | RET | 0xd4200000))
        || prev.is_some_and(|insn| insn >> 26 == 0b000101)
    {
        Some(start)
    } else {
        None
    }
}

pub(super) fn wrappers(text: &[u8], switch2: bool) -> Vec<(usize, &'static str, &'static str)> {
    let mut found = Vec::new();
    for (i, bytes) in text.chunks_exact(4).enumerate() {
        let insn = u32::from_le_bytes(bytes.try_into().unwrap());
        if insn & 0xffe0001f != 0xd4000001 {
            continue;
        }
        let Some((shape, name, prototype, ..)) = service((insn >> 5) as u16, switch2) else {
            continue;
        };
        if let Some(start) = entry(text, i * 4, shape) {
            found.push((start, name, prototype));
            if found.len() == LIMIT {
                break;
            }
        }
    }
    drop_branch_arms(text, &mut found);
    found
}

/// Only calls and tail calls reach a wrapper. A conditional branch to the
/// sequence makes it one arm of a function that contains an inline SVC.
fn drop_branch_arms(text: &[u8], found: &mut Vec<(usize, &'static str, &'static str)>) {
    if found.is_empty() {
        return;
    }
    let mut arms = std::collections::HashSet::new();
    for (i, bytes) in text.chunks_exact(4).enumerate() {
        let insn = u32::from_le_bytes(bytes.try_into().unwrap());
        // Signed word offset of B.cond, CBZ/CBNZ and TBZ/TBNZ.
        let delta = if insn >> 24 == 0x54 || insn & 0x7e00_0000 == 0x3400_0000 {
            (insn << 8) as i32 >> 13
        } else if insn & 0x7e00_0000 == 0x3600_0000 {
            (insn << 13) as i32 >> 18
        } else {
            continue;
        };
        if let Some(target) = i.checked_add_signed(delta as isize) {
            if found.binary_search_by_key(&(target * 4), |f| f.0).is_ok() {
                arms.insert(target * 4);
            }
        }
    }
    found.retain(|f| !arms.contains(&f.0));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|word| word.to_le_bytes()).collect()
    }

    #[test]
    fn separate_stack_restore_requires_the_exact_frame_size() {
        let mut words = [
            0xf81f0fe0, 0xd4000021, 0xf94003e2, 0xf9000041, 0x910043ff, RET, 0xa9bf07e0,
            0xd40008a1, 0xf94003e3, 0xb9000061, 0xf94007e3, 0xb9000062, 0x910043ff, RET,
        ];
        let found = wrappers(&text(&words), false);
        assert_eq!(
            (found[0].1, found[1].1),
            ("svcSetHeapSize", "svcCreateEvent")
        );
        words[4] = 0x910083ff;
        words[12] = 0x910083ff;
        assert!(wrappers(&text(&words), false).is_empty());
    }

    #[test]
    fn identifies_entry_before_saved_output_pointer() {
        let image = text(&[
            0xd4000161, RET, 0xf81f0fe0, 0xd40003e1, 0xf84107e2, 0xb9000041, RET,
        ]);
        let result = wrappers(&image, false);
        assert_eq!(
            result[0],
            (0, "svcSleepThread", "void svcSleepThread(long long ns)")
        );
        assert_eq!((result[1].0, result[1].1), (8, "svcConnectToNamedPort"));
        assert_eq!(wrappers(&image[..image.len() - 1], false), &result[..1]);
    }

    #[test]
    fn nop_padding_alone_is_not_a_wrapper_boundary() {
        let mut words = [0x52800220, 0xd503201f, 0xd40002c1, RET];
        assert!(wrappers(&text(&words), false).is_empty());
        words[0] = RET;
        assert_eq!(wrappers(&text(&words), false)[0].0, 8);
    }

    #[test]
    fn a_conditional_branch_arm_is_not_a_wrapper() {
        // cbz w0, arm; ret; arm: svc CloseHandle; ret, then tbnz w0, #0, arm.
        for branch in [0x34000040, 0x54000040, 0x37000040] {
            let arm = text(&[RET, branch, RET, 0xd40002c1, RET]);
            assert!(wrappers(&arm, false).is_empty(), "{branch:x}");
        }
        // Behind the wrapper, a backward branch; a call keeps it.
        let back = text(&[RET, 0xd40002c1, RET, 0x35ffffc0, RET]);
        assert!(wrappers(&back, false).is_empty());
        let call = text(&[RET, 0xd40002c1, RET, 0x97fffffe, RET]);
        assert_eq!(wrappers(&call, false)[0].0, 4);
    }

    #[test]
    fn rejects_inline_unknown_ambiguous_and_wrong_abi() {
        let image = text(&[
            0xd2800020, 0xd4000161, RET, 0xd41fffe1, RET, 0xd4000781, RET, 0xd40003e1, RET,
            0xf81f0fe0, 0xd4000521, 0xf84107e2, 0xb9000041, RET,
        ]);
        assert!(wrappers(&image, true).is_empty());
    }

    #[test]
    fn switch2_extras_require_explicit_selection() {
        let image = text(&[0xd4001001, RET, 0xd40010e1, RET, 0xd40003c1, RET]);
        let common = wrappers(&image, false);
        assert_eq!(common.len(), 1);
        assert_eq!(common[0].1, "svcGetSystemTick");
        let native = wrappers(&image, true);
        assert_eq!(native[0].1, "svcSetGpuMemoryAttribute");
        assert_eq!(&native[1..], common);
    }

    #[test]
    fn kernel_widths_are_independent_of_public_parameter_widths() {
        assert_eq!(registers(0x4c, false).unwrap().inputs[4], 4);
        assert_eq!(registers(0x79, false).unwrap().inputs[3], 4);
        assert!(!registers(0x3d, false).unwrap().result);
    }

    #[test]
    fn repeated_sequences_are_bounded() {
        let image = text(&[0xd4000161, RET]).repeat(LIMIT + 1);
        assert_eq!(wrappers(&image, false).len(), LIMIT);
    }
}
